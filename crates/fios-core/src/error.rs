//! One error type for every crate, mapped to the stable JSON error shape:
//!
//! ```json
//! {"schemaVersion": 1, "error": {"code": "simulator", "message": "...", "nextStep": "..."}}
//! ```
//!
//! Codes are part of the public interface: `usage`, `invalid_arguments`,
//! `simulator`, `app`, `command_failed`, `memory_pressure`, `queue_timeout`,
//! `internal`. Every error should say what to do next where it can: an
//! opaque error is a regression in agent UX.

use serde_json::{Map, Value};

use crate::json::SCHEMA_VERSION;

pub type Result<T, E = FiosError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum FiosError {
    /// Wrong command line: unknown flag, missing value. Code `usage`.
    #[error("{0}")]
    Usage(String),

    /// Arguments parsed but make no sense together. Code `invalid_arguments`.
    #[error("{0}")]
    InvalidArguments(String),

    /// simctl or the simulator refused. Code `simulator`.
    #[error("{0}")]
    Simulator(String),

    /// The .app could not be read or used. Code `app`.
    #[error("{0}")]
    App(String),

    /// A host tool exited non-zero. Code `command_failed`.
    #[error("{command} exited {status}: {}", stderr.trim())]
    CommandFailed { command: String, status: i32, stderr: String },

    /// A host tool ran past its timeout and was killed. Code `command_failed`.
    #[error("{command} did not finish within {seconds} s")]
    Timeout { command: String, seconds: u64 },

    /// A simulator did not boot or answer (`sim_health::BootFailure`).
    /// Code `internal`, like the Swift version; the lease pool matches on
    /// it to retire the simulator and try another.
    #[error("{0}")]
    Boot(crate::sim_health::BootFailure),

    /// The work was cancelled (Ctrl-C, MCP `notifications/cancelled`).
    /// Code `cancelled`.
    #[error("cancelled")]
    Cancelled,

    /// An error with its own code and extra fields merged into the `error`
    /// object: lease refusals (`memory_pressure`, `queue_timeout`, with
    /// `reason`, `waitedSeconds`, `memory`, `simulators`, `largestApps`,
    /// `nextStep`), or any error that carries a `nextStep`.
    #[error("{message}")]
    Coded { code: String, message: String, fields: Map<String, Value> },

    #[error("{0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Json(#[from] serde_json::Error),

    /// Anything else. Code `internal`.
    #[error("{0}")]
    Internal(String),
}

impl FiosError {
    pub fn usage(m: impl Into<String>) -> Self {
        Self::Usage(m.into())
    }
    pub fn invalid(m: impl Into<String>) -> Self {
        Self::InvalidArguments(m.into())
    }
    pub fn simulator(m: impl Into<String>) -> Self {
        Self::Simulator(m.into())
    }
    pub fn app(m: impl Into<String>) -> Self {
        Self::App(m.into())
    }
    pub fn internal(m: impl Into<String>) -> Self {
        Self::Internal(m.into())
    }

    /// An error with a custom code and a `nextStep`.
    pub fn with_next_step(code: &str, message: impl Into<String>, next_step: impl Into<String>) -> Self {
        let mut fields = Map::new();
        let next = next_step.into();
        if !next.is_empty() {
            fields.insert("nextStep".into(), Value::String(next));
        }
        Self::Coded { code: code.into(), message: message.into(), fields }
    }

    /// The boot failure inside, if this is one.
    pub fn boot_failure(&self) -> Option<&crate::sim_health::BootFailure> {
        match self {
            Self::Boot(f) => Some(f),
            _ => None,
        }
    }

    /// The stable error code.
    pub fn code(&self) -> &str {
        match self {
            Self::Usage(_) => "usage",
            Self::InvalidArguments(_) => "invalid_arguments",
            Self::Simulator(_) => "simulator",
            Self::App(_) => "app",
            Self::CommandFailed { .. } | Self::Timeout { .. } => "command_failed",
            Self::Cancelled => "cancelled",
            Self::Coded { code, .. } => code,
            Self::Boot(_) | Self::Io(_) | Self::Json(_) | Self::Internal(_) => "internal",
        }
    }

    /// `{"code": …, "message": …, …extra fields}`
    pub fn body(&self) -> Map<String, Value> {
        let mut body = Map::new();
        body.insert("code".into(), Value::String(self.code().to_string()));
        body.insert("message".into(), Value::String(self.to_string()));
        if let Self::Coded { fields, .. } = self {
            for (k, v) in fields {
                body.insert(k.clone(), v.clone());
            }
        }
        body
    }

    /// `{"schemaVersion": 1, "error": {...}}`, what `--json` prints and
    /// what an MCP tool returns as its text content with `isError`.
    pub fn to_json(&self) -> Value {
        let mut top = Map::new();
        top.insert("schemaVersion".into(), Value::from(SCHEMA_VERSION));
        top.insert("error".into(), Value::Object(self.body()));
        Value::Object(top)
    }

    /// Process exit status for the CLI, as the Swift fast-ios used them:
    /// 64 (EX_USAGE) for bad arguments (`usage`, `invalid_arguments`), 2 when
    /// no simulator was started (`memory_pressure`, `queue_timeout`), 1 for
    /// every other failure.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) | Self::InvalidArguments(_) => 64,
            Self::Coded { code, .. } if code == "usage" || code == "invalid_arguments" => 64,
            Self::Coded { code, .. } if code == "memory_pressure" || code == "queue_timeout" => 2,
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coded_error_carries_fields() {
        let e = FiosError::with_next_step("memory_pressure", "No simulator was started", "Run fast-ios down");
        let j = e.to_json();
        assert_eq!(j["schemaVersion"], 1);
        assert_eq!(j["error"]["code"], "memory_pressure");
        assert_eq!(j["error"]["nextStep"], "Run fast-ios down");
    }

    #[test]
    fn exit_codes_match_the_swift_cli() {
        assert_eq!(FiosError::usage("x").exit_code(), 64);
        assert_eq!(FiosError::invalid("x").exit_code(), 64);
        assert_eq!(FiosError::with_next_step("memory_pressure", "m", "n").exit_code(), 2);
        assert_eq!(FiosError::with_next_step("queue_timeout", "m", "n").exit_code(), 2);
        assert_eq!(FiosError::simulator("x").exit_code(), 1);
        assert_eq!(FiosError::internal("x").exit_code(), 1);
    }
}
