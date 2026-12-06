//! The two envelopes: what a client sends and what the daemon sends.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ErrorBody;
use crate::event::EventEnvelope;
use crate::handshake::{Hello, Welcome};
use crate::request::Request;
use crate::response::Response;

/// Client → daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
// Messages live for one send or receive; boxing the big variant buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum ClientMessage {
    /// Must be the first message.
    Hello(Hello),
    /// `id` is chosen by the client, unique per connection while the
    /// request runs. A subscription's id is its request's id.
    Request { id: u64, request: Request },
    /// Drop the request with this id (or end the subscription with this id).
    /// The daemon answers the request with error code `cancelled`.
    Cancel { id: u64 },
}

/// Daemon → client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum ServerMessage {
    /// The handshake succeeded.
    Welcome(Welcome),
    /// The handshake failed (protocol mismatch, no hello). The daemon
    /// closes the connection after this.
    Rejected { error: ErrorBody },
    /// The answer to request `id`. Exactly one per request.
    Response { id: u64, reply: Reply },
    /// A step of request `id` while it runs: a log line, a heal event, a
    /// build phase. Zero or more, all before the response.
    Progress { id: u64, progress: Progress },
    /// An event of subscription `subscription`.
    Event { subscription: u64, event: EventEnvelope },
}

/// A request's outcome: `{"ok": {...}}` or `{"error": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Reply {
    Ok(Response),
    Error(ErrorBody),
}

impl Reply {
    pub fn into_result(self) -> Result<Response, ErrorBody> {
        match self {
            Self::Ok(r) => Ok(r),
            Self::Error(e) => Err(e),
        }
    }
}

impl From<Result<Response, ErrorBody>> for Reply {
    fn from(r: Result<Response, ErrorBody>) -> Self {
        match r {
            Ok(r) => Self::Ok(r),
            Err(e) => Self::Error(e),
        }
    }
}

/// One step of a running request.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// A line for a person, as the CLI would print it to stderr.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// A structured step, such as one heal event (the NDJSON line `heal
    /// --json` prints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl Progress {
    pub fn message(m: impl Into<String>) -> Self {
        Self { message: Some(m.into()), data: None }
    }
    pub fn data(v: Value) -> Self {
        Self { message: None, data: Some(v) }
    }
}
