---
{
  "type": "agent",
  "name": "SparkACEHarness",
  "description": "A SparkACEHarness agent: its own loop, skills and tools inside its container, answering chat against an OpenAI-compatible model server given in its arguments.",
  "schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Agent",
    "type": "object",
    "properties": {
      "endpoint": {
        "description": "An OpenAI-compatible base URL, ending in `/v1` — llama.cpp's server, ollama's compatibility endpoint, or anything that speaks the same shape. Inside a container `127.0.0.1` is the container, so this is usually the host's LAN address or a served tool.",
        "type": "string"
      },
      "model": {
        "description": "The model id the server itself reports. A llama.cpp server answers its own `.gguf` path; ollama answers `gpt-oss:20b` and the like. Absent, the server's default is used.",
        "type": ["string", "null"]
      },
      "contextWindow": {
        "description": "How much of the model's window a turn may use.",
        "type": "integer",
        "format": "uint32",
        "minimum": 0,
        "default": 8192
      },
      "outputTokenLimit": {
        "description": "How long an answer may be, in tokens.",
        "type": "integer",
        "format": "uint32",
        "minimum": 0,
        "default": 1024
      },
      "toolMode": {
        "description": "`auto` lets the harness run the tools the turn needs; `manual` asks first. A container has nobody at the console, so `manual` turns every tool into a refused question — which is why `auto` is the default rather than the cautious choice.",
        "type": "string",
        "default": "auto"
      },
      "timeoutSeconds": {
        "description": "How long one turn may take before it is stopped and reported as stopped.",
        "type": "integer",
        "format": "uint64",
        "minimum": 0,
        "default": 600
      }
    },
    "additionalProperties": false,
    "required": ["endpoint"]
  },
  "memory": 1073741824,
  "disk": 4294967296,
  "mode": "lazy",
  "chat": {
    "prompt_modalities": {
      "image": false,
      "audio": false,
      "file": false
    }
  }
}
---
# SparkACEHarness

An agent container that runs [SparkACEHarness](https://github.com/josephgarrigan/spark-ace-harness)
as its own program: the harness owns the loop, the skills and the tools, and this image gives them to
Diverge as an agent rather than to a person at a terminal.

It answers **chat**. It does not take structured decisions and is not run autonomously — an agent
that invented an answer to a decision nobody offered would be worse than one that ends the run and
says why, and that is what it does.

## Arguments

Every argument is something only the operator knows, and none of it is read from disk, so what a
template says and what runs cannot drift apart. The schema above is generated from the same type that
reads the values (`spark-ace-agent --schema`), so the document cannot drift from the program either.

A model server must be reachable **from inside the container**: `127.0.0.1` there is the container,
not the host. A server on the host is named by its LAN address (for example
`http://192.168.1.80:11434/v1`).

## Credentials

None are stored. The model server is named by its URL; a server that also demands a credential is not
yet supported — the fleet's keyring tool is the intended route, and it is not wired into this pass.

## Modalities

Text only, and the template declares exactly that: a message carrying an image or a file is not
forwarded to the model, and saying so here is better than accepting pixels and dropping them.

## Source

[github.com/josephgarrigan/spark-ace-harness](https://github.com/josephgarrigan/spark-ace-harness),
`diverge/` — the program, its `Containerfile`, and this document.
