//! Errors on the wire: exactly the `error` object of `FiosError::to_json`,
//! so a client prints what direct mode would have printed, byte for byte.
//!
//! ```json
//! {"code": "memory_pressure", "message": "…", "nextStep": "…", "reason": "memory"}
//! ```

use fios_core::FiosError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Codes the protocol itself adds to the stable list in fios_core::error.
/// They only describe the connection, never the work.
pub mod codes {
    /// The other side speaks an incompatible protocol version.
    pub const PROTOCOL_MISMATCH: &str = "protocol_mismatch";
    /// A message could not be parsed, or came out of order.
    pub const BAD_MESSAGE: &str = "bad_message";
    /// The daemon does not know the request (a newer client).
    pub const UNKNOWN_METHOD: &str = "unknown_method";
    /// The daemon is shutting down and takes no new work.
    pub const SHUTTING_DOWN: &str = "shutting_down";
    /// The connection to the daemon ended before the reply came.
    pub const DISCONNECTED: &str = "disconnected";
}

/// `{"code", "message", …extra fields}`: the `error` object of the stable
/// JSON error shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorBody {
    /// A stable error code: usage, invalid_arguments, simulator, app,
    /// command_failed, memory_pressure, queue_timeout, cancelled, internal,
    /// or one of the protocol codes.
    pub code: String,
    pub message: String,
    /// Extra fields: `nextStep`, and for lease refusals `reason`,
    /// `waitedSeconds`, `memory`, `simulators`, `largestApps`.
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

impl ErrorBody {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), fields: Map::new() }
    }

    pub fn with_next_step(mut self, next: impl Into<String>) -> Self {
        let next = next.into();
        if !next.is_empty() {
            self.fields.insert("nextStep".into(), Value::String(next));
        }
        self
    }

    pub fn next_step(&self) -> Option<&str> {
        self.fields.get("nextStep").and_then(Value::as_str)
    }

    /// `{"schemaVersion": 1, "error": {...}}`, as `--json` prints it.
    pub fn to_json(&self) -> Value {
        self.clone().into_error().to_json()
    }

    /// Back into the one error type. `usage` and `cancelled` become their
    /// own variants (they change the exit status and the cancellation
    /// paths); everything else keeps its code and fields verbatim.
    pub fn into_error(self) -> FiosError {
        match self.code.as_str() {
            "usage" if self.fields.is_empty() => FiosError::Usage(self.message),
            "invalid_arguments" if self.fields.is_empty() => FiosError::InvalidArguments(self.message),
            "simulator" if self.fields.is_empty() => FiosError::Simulator(self.message),
            "app" if self.fields.is_empty() => FiosError::App(self.message),
            "internal" if self.fields.is_empty() => FiosError::Internal(self.message),
            "cancelled" if self.fields.is_empty() && self.message == "cancelled" => FiosError::Cancelled,
            _ => FiosError::Coded { code: self.code, message: self.message, fields: self.fields },
        }
    }

    pub fn protocol_mismatch(message: impl Into<String>) -> Self {
        Self::new(codes::PROTOCOL_MISMATCH, message)
    }

    pub fn bad_message(message: impl Into<String>) -> Self {
        Self::new(codes::BAD_MESSAGE, message)
    }

    pub fn unknown_method(method: &str) -> Self {
        Self::new(codes::UNKNOWN_METHOD, format!("The fast-ios daemon does not know the request \"{method}\"."))
            .with_next_step(
                "Restart the daemon so it runs the same version as this fast-ios: `fast-ios daemon restart`.",
            )
    }

    pub fn shutting_down() -> Self {
        Self::new(codes::SHUTTING_DOWN, "The fast-ios daemon is shutting down.")
            .with_next_step("Try again in a moment; launchd starts it again.")
    }

    pub fn disconnected() -> Self {
        Self::new(codes::DISCONNECTED, "The connection to the fast-ios daemon closed before it answered.")
            .with_next_step("Try again; if this repeats, run `fast-ios doctor`.")
    }

    pub fn cancelled() -> Self {
        Self::from(&FiosError::Cancelled)
    }
}

impl From<&FiosError> for ErrorBody {
    fn from(e: &FiosError) -> Self {
        let mut body = e.body();
        let code = match body.remove("code") {
            Some(Value::String(s)) => s,
            _ => e.code().to_string(),
        };
        let message = match body.remove("message") {
            Some(Value::String(s)) => s,
            _ => e.to_string(),
        };
        Self { code, message, fields: body }
    }
}

impl From<FiosError> for ErrorBody {
    fn from(e: FiosError) -> Self {
        Self::from(&e)
    }
}

impl From<ErrorBody> for FiosError {
    fn from(b: ErrorBody) -> Self {
        b.into_error()
    }
}

impl std::fmt::Display for ErrorBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_errors() -> Vec<FiosError> {
        vec![
            FiosError::usage("unknown flag --x"),
            FiosError::invalid("--ttl and --pid"),
            FiosError::simulator("No simulator is booted"),
            FiosError::app("no Info.plist"),
            FiosError::CommandFailed { command: "xcrun simctl boot X".into(), status: 149, stderr: "busy\n".into() },
            FiosError::Timeout { command: "xcrun simctl bootstatus".into(), seconds: 180 },
            FiosError::Cancelled,
            FiosError::with_next_step("memory_pressure", "No simulator was started", "Run fast-ios down"),
            FiosError::Io(std::io::Error::other("disk full")),
            FiosError::internal("bug"),
        ]
    }

    #[test]
    fn every_error_round_trips_to_the_same_json() {
        for e in all_errors() {
            let body = ErrorBody::from(&e);
            let wire = fios_core::json::to_string(&body).unwrap();
            let back: ErrorBody = serde_json::from_str(&wire).unwrap();
            let again = back.into_error();
            assert_eq!(again.to_json(), e.to_json(), "{e:?}");
            assert_eq!(again.code(), e.code());
            assert_eq!(again.exit_code(), e.exit_code());
        }
    }

    #[test]
    fn body_is_flat() {
        let e = FiosError::with_next_step("queue_timeout", "Waited 60 s", "Release a lease");
        let wire = fios_core::json::to_string(&ErrorBody::from(&e)).unwrap();
        assert_eq!(wire, r#"{"code":"queue_timeout","message":"Waited 60 s","nextStep":"Release a lease"}"#);
    }

    #[test]
    fn cancelled_stays_cancelled() {
        assert!(matches!(ErrorBody::cancelled().into_error(), FiosError::Cancelled));
    }
}
