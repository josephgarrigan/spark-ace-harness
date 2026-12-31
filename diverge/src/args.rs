//! What a template asks for, and what the program therefore is.
//!
//! These are the only knobs, and every one of them is something only the operator knows: which model
//! server, which model, how much of it may be used. None of it is read from disk, so there is nothing
//! to drift between the document, the registration and the run.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const fn default_context_window() -> u32 {
    8192
}

const fn default_output_token_limit() -> u32 {
    1024
}

fn default_tool_mode() -> String {
    "auto".to_owned()
}

const fn default_timeout_seconds() -> u64 {
    600
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Args {
    /// An OpenAI-compatible base URL, ending in `/v1` — llama.cpp's server, ollama's compatibility
    /// endpoint, or anything that speaks the same shape. Inside a container `127.0.0.1` is the
    /// container, so this is usually the host's LAN address or a served tool.
    pub endpoint: String,

    /// The model id the server itself reports. A llama.cpp server answers its own `.gguf` path;
    /// ollama answers `gpt-oss:20b` and the like. Absent, the server's default is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,

    /// How much of the model's window a turn may use.
    #[serde(default = "default_context_window")]
    pub context_window: u32,

    /// How long an answer may be, in tokens.
    #[serde(default = "default_output_token_limit")]
    pub output_token_limit: u32,

    /// `auto` lets the harness run the tools the turn needs; `manual` asks first. A container has
    /// nobody at the console, so `manual` turns every tool into a refused question — which is why
    /// `auto` is the default rather than the cautious choice.
    #[serde(default = "default_tool_mode")]
    pub tool_mode: String,

    /// How long one turn may take before it is stopped and reported as stopped.
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
}

impl Args {
    /// Refuse what would fail later, at registration, where the reason reaches the person who asked
    /// for the agent — and never silently accept an argument nothing reads.
    pub fn validate(&self) -> Result<(), String> {
        if !(self.endpoint.starts_with("http://") || self.endpoint.starts_with("https://")) {
            return Err(format!(
                "endpoint must be an http(s) URL, got {:?}",
                self.endpoint
            ));
        }
        if self.context_window < 512 {
            return Err("contextWindow must be at least 512".to_owned());
        }
        if self.output_token_limit < 64 || self.output_token_limit > self.context_window {
            return Err(
                "outputTokenLimit must be at least 64 and no more than contextWindow".to_owned(),
            );
        }
        if !matches!(self.tool_mode.as_str(), "auto" | "manual") {
            return Err(format!(
                "toolMode must be \"auto\" or \"manual\", got {:?}",
                self.tool_mode
            ));
        }
        if self.timeout_seconds < 30 {
            return Err("timeoutSeconds must be at least 30".to_owned());
        }
        Ok(())
    }
}
