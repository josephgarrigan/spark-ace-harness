//! What a SparkACEHarness agent is, as a Diverge program.
//!
//! The program answers the container contract — `POST /register`, `POST /run`, `POST /enqueue` — and
//! puts a turn together out of two things it does not try to reimplement: the harness (which owns the
//! loop, the skills, the settings) and the Diverge proxy (which owns the run's stream and the
//! civilization). Each turn is one `scripts/diverge-turn.mjs` child, whose stdout is NDJSON.
//!
//! Why a child per *seam* and not one long-lived process: the contract says a run's stream stays open
//! while the caller keeps talking, and that what is queued at a seam is answered as ONE user turn.
//! A seam is exactly a child's lifetime — so continuity lives in the conversation id the child
//! reports, and the queue is this supervisor's. Nothing about the harness has to know a run exists.
//!
//! What this program does NOT do, and says so rather than pretending: structured decisions and
//! autonomous runs. The template asks for `chat`; a request for the others is a fatal notification,
//! because an answer invented for a decision nobody offered is worse than a run that ends.
mod args;

use std::{
    collections::VecDeque,
    convert::Infallible,
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use axum::{
    extract::State,
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::post,
    Json, Router,
};
use diverge_sdk::{
    container_proxy::inside::{
        agent::{enqueue::request::Request as EnqueueRequest, run::request::Request as RunRequest},
        port,
        register::response::Response as RegisterResponse,
    },
    provider::endpoints::containers::agents::run::server::response::{
        AgenticLoopChunk, AssistantTextContentChunk, AssistantTextContentChunkType,
        NotificationChunk, NotificationChunkType, UserTextContentChunk, UserTextContentChunkType,
    },
    shared::containers::enqueue::request::{Item, Message},
};
use rmcp::model::{ContentBlock, TextContent};
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc,
};
use tokio_stream::wrappers::ReceiverStream;

use crate::args::Args;

/// One run's worth of state: what the template asked for, where the conversation has got to, what
/// was queued while a child was answering, and whether the stream is still open to new messages.
struct Agent {
    args: Mutex<Option<Args>>,
    conversation: Mutex<Option<String>>,
    queue: Mutex<VecDeque<Vec<Message>>>,
    open: AtomicBool,
}

impl Agent {
    fn new() -> Self {
        Self {
            args: Mutex::new(None),
            conversation: Mutex::new(None),
            queue: Mutex::new(VecDeque::new()),
            open: AtomicBool::new(false),
        }
    }
}

fn text_of(content: &[ContentBlock]) -> String {
    let parts: Vec<&str> = content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    parts.join("\n")
}

fn user_chunk(key: &str, text: String) -> AgenticLoopChunk {
    AgenticLoopChunk::UserTextContent(UserTextContentChunk {
        r#type: UserTextContentChunkType::UserTextContent,
        key: Some(key.to_owned()),
        inner: TextContent::new(text),
    })
}

fn assistant_chunk(text: String) -> AgenticLoopChunk {
    AgenticLoopChunk::AssistantTextContent(AssistantTextContentChunk {
        r#type: AssistantTextContentChunkType::AssistantTextContent,
        parent_tool_call_id: None,
        logprobs: None,
        inner: TextContent::new(text),
    })
}

fn notification(message: serde_json::Value, fatal: bool) -> AgenticLoopChunk {
    AgenticLoopChunk::Notification(NotificationChunk {
        r#type: NotificationChunkType::Notification,
        is_fatal: fatal,
        message,
        meta: None,
    })
}

fn event(chunk: AgenticLoopChunk) -> Result<Event, Infallible> {
    // The SDK owns the wire format, so the only thing that can go wrong here is a type that does not
    // serialise — which the SDK's own derives make impossible for these variants.
    Ok(Event::default().data(serde_json::to_string(&chunk).unwrap_or_default()))
}

/// What a failed child sounds like to the caller. Fatal: the run is over and this is why.
fn failed(reason: impl std::fmt::Display) -> AgenticLoopChunk {
    notification(json!({ "kind": "error", "message": reason.to_string() }), true)
}

/// The part of a registration this program reads. `template`, `which`, `image` and `kind` describe
/// the container to the proxy that made it; an argument describes what to run, and that is the only
/// thing the program's behaviour depends on.
#[derive(serde::Deserialize)]
struct Registration {
    arguments: serde_json::Value,
}

async fn register(State(agent): State<Arc<Agent>>, Json(request): Json<Registration>) -> Response {
    // The arguments ARE the configuration: a model endpoint, which model, how much context. Nothing
    // is read from disk at registration, so what a template says and what runs cannot drift apart.
    let args: Args = match serde_json::from_value(request.arguments) {
        Ok(args) => args,
        Err(error) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("this agent's arguments are not usable: {error}"),
            )
                .into_response()
        }
    };
    if let Err(error) = args.validate() {
        return (StatusCode::UNPROCESSABLE_ENTITY, error).into_response();
    }

    *agent.args.lock().expect("args") = Some(args);
    // Nothing is declared: the harness brings its own tools and skills into its own container. A
    // dependency here would be a tool this program itself calls, and it calls none.
    (
        StatusCode::OK,
        Json(RegisterResponse {
            dependencies: Vec::new(),
            permissions: Vec::new(),
        }),
    )
        .into_response()
}

async fn run(State(agent): State<Arc<Agent>>, Json(request): Json<RunRequest>) -> Response {
    let messages = match request {
        RunRequest::Chat { messages } => messages,
        RunRequest::StructuredDecisions(_) => {
            let (sender, receiver) = mpsc::channel(1);
            let _ = sender
                .send(event(failed(
                    "this agent answers chat; the run asked for structured decisions",
                )))
                .await;
            return Sse::new(ReceiverStream::new(receiver)).into_response();
        }
        RunRequest::Autonomous => {
            let (sender, receiver) = mpsc::channel(1);
            let _ = sender
                .send(event(failed("this agent answers chat; the run was autonomous")))
                .await;
            return Sse::new(ReceiverStream::new(receiver)).into_response();
        }
    };

    let args = agent.args.lock().expect("args").clone();
    let Some(args) = args else {
        let (sender, receiver) = mpsc::channel(1);
        let _ = sender
            .send(event(failed("registered without arguments the proxy could use")))
            .await;
        return Sse::new(ReceiverStream::new(receiver)).into_response();
    };

    agent.open.store(true, Ordering::SeqCst);
    eprintln!("[run] open: {} message(s)", messages.len());
    let (sender, receiver) = mpsc::channel::<Result<Event, Infallible>>(64);

    // The run is handed messages; the stream starts by saying which ones and whose they are, so the
    // caller's view of the conversation is built from the same parts the answer is built from. The
    // same is done for every message that joins at a seam — an answer to a message the caller never
    // saw is worse than no answer at all.
    let state = agent.clone();
    tokio::spawn(async move {
        let mut next: Option<Vec<Message>> = Some(messages);

        loop {
            let Some(messages) = next.take() else { break };

            for message in &messages {
                for block in &message.content {
                    if let ContentBlock::Text(text) = block {
                        if sender
                            .send(event(user_chunk(&message.key, text.text.clone())))
                            .await
                            .is_err()
                        {
                            state.open.store(false, Ordering::SeqCst);
                            return;
                        }
                    }
                }
            }

            let prompt = messages
                .iter()
                .map(|message| text_of(&message.content))
                .filter(|text| !text.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");

            if prompt.trim().is_empty() {
                // Nothing to answer — a message of images only, which this pass does not carry.
                let _ = sender
                    .send(event(notification(
                        json!({ "kind": "warning", "message": "a message carried no text; nothing to answer" }),
                        false,
                    )))
                    .await;
            } else if let Err(reason) = turn(&state, &sender, &args, &prompt).await {
                let _ = sender.send(event(failed(reason))).await;
                break;
            }

            // The seam: whatever arrived while that child was answering is the next turn, as one.
            next = state.queue.lock().expect("queue").pop_front();
        }

        state.open.store(false, Ordering::SeqCst);
        eprintln!("[run] closed");
    });

    Sse::new(ReceiverStream::new(receiver))
        .keep_alive(KeepAlive::default())
        .into_response()
}

async fn enqueue(State(agent): State<Arc<Agent>>, Json(request): Json<EnqueueRequest>) -> Response {
    match request {
        Item::Chat { messages } => {
            if !agent.open.load(Ordering::SeqCst) {
                // The one refusal the contract names: the run this would join is over.
                return (StatusCode::CONFLICT, Json(json!({ "kind": "closed" }))).into_response();
            }
            agent.queue.lock().expect("queue").push_back(messages);
            StatusCode::NO_CONTENT.into_response()
        }
        Item::StructuredDecisions(_) => (
            StatusCode::BAD_REQUEST,
            "this agent answers chat; it cannot take a structured decision",
        )
            .into_response(),
    }
}

/// One seam: a child that answers `prompt`, its NDJSON events turned into chunks as they arrive.
async fn turn(
    state: &Arc<Agent>,
    sender: &mpsc::Sender<Result<Event, Infallible>>,
    args: &Args,
    prompt: &str,
) -> Result<(), String> {
    let root = std::env::var("SPARK_AGENT_ROOT").unwrap_or_else(|_| "/opt/spark".to_owned());
    let data = std::env::var("SPARK_AGENT_DATA").unwrap_or_else(|_| "/root/.sparkaceharness".to_owned());
    let script = PathBuf::from(&root).join("scripts").join("diverge-turn.mjs");

    let mut child = Command::new("node")
        .arg(&script)
        .env("SPARKACEHARNESS_DATA", &data)
        .env("SPARKACEHARNESS_WORKSPACE", &data)
        .env("SPARKACEHARNESS_ENDPOINT", &args.endpoint)
        .env("SPARKACEHARNESS_MODEL", args.model.as_deref().unwrap_or("local-model"))
        .env("SPARKACEHARNESS_CONTEXT", args.context_window.to_string())
        .env("SPARKACEHARNESS_OUTPUT", args.output_token_limit.to_string())
        .env("SPARKACEHARNESS_TOOL_MODE", &args.tool_mode)
        .env("SPARKACEHARNESS_TIMEOUT", args.timeout_seconds.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("could not start the harness: {error}"))?;

    let conversation = state.conversation.lock().expect("conversation").clone();
    let input = json!({ "prompt": prompt, "conversationId": conversation });
    if let Some(mut stdin) = child.stdin.take() {
        // The child reads one line and starts; closing stdin here is what tells it there is no more.
        stdin
            .write_all(format!("{input}\n").as_bytes())
            .await
            .map_err(|error| format!("could not hand the turn to the harness: {error}"))?;
        drop(stdin);
    }

    let Some(stdout) = child.stdout.take() else {
        return Err("the harness started without a channel to answer on".to_owned());
    };
    let mut lines = BufReader::new(stdout).lines();
    let mut answered = false;

    loop {
        let line = tokio::time::timeout(Duration::from_secs(args.timeout_seconds + 30), lines.next_line())
            .await
            .map_err(|_| format!("the harness stopped answering within {}s", args.timeout_seconds + 30))?
            .map_err(|error| format!("could not read the harness's answer: {error}"))?;

        let Some(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            // A line that is not an event is the harness talking to a person. It belongs in the log,
            // not in the run's stream.
            eprintln!("[spark] {line}");
            continue;
        };

        match value.get("type").and_then(|t| t.as_str()) {
            Some("conversation") => {
                if let Some(id) = value.get("id").and_then(|id| id.as_str()) {
                    *state.conversation.lock().expect("conversation") = Some(id.to_owned());
                }
            }
            Some("text") => {
                if let Some(text) = value.get("text").and_then(|t| t.as_str()) {
                    answered = true;
                    if sender.send(event(assistant_chunk(text.to_owned()))).await.is_err() {
                        // The caller is gone: the run is over for us too, and the child with it.
                        let _ = child.kill().await;
                        return Ok(());
                    }
                }
            }
            Some("end") => {
                let status = value.get("status").and_then(|s| s.as_str()).unwrap_or("failed");
                if status != "answered" {
                    let reason = value
                        .get("reason")
                        .and_then(|r| r.as_str())
                        .unwrap_or("the harness ended the turn without an answer");
                    let _ = child.wait().await;
                    return Err(reason.to_owned());
                }
                answered = true;
            }
            _ => {}
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|error| format!("could not wait for the harness: {error}"))?;
    if !answered {
        return Err(format!("the harness ended without answering ({status})"));
    }
    Ok(())
}

/// `--schema` prints what a template must ask for, generated from the same type that reads it, so the
/// document and the program cannot disagree.
fn print_schema() {
    let schema = schemars::schema_for!(Args);
    println!("{}", serde_json::to_string_pretty(&schema).expect("schema"));
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    if std::env::args().any(|argument| argument == "--schema") {
        print_schema();
        return;
    }

    let agent = Arc::new(Agent::new());
    let app = Router::new()
        .route("/register", post(register))
        .route("/run", post(run))
        .route("/enqueue", post(enqueue))
        .with_state(agent);

    let address = format!("127.0.0.1:{}", port());
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .unwrap_or_else(|error| panic!("could not listen on {address}: {error}"));
    eprintln!("[spark] listening on {address}");
    axum::serve(listener, app).await.expect("serve");
}
