//! The first message each way: who is talking, and which protocol to speak.

use fios_core::Date;
use fios_core::model::ProcessRef;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ErrorBody;

/// What kind of program a client is. The daemon logs it and the menu bar
/// shows it next to the leases a connection holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    /// `fast-ios <command>`.
    Cli,
    /// `fast-ios mcp`, the stdio MCP bridge.
    Mcp,
    /// The menu bar app.
    Bar,
    /// A test.
    Test,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    /// The program, such as "fast-ios".
    pub name: String,
    /// Its version, such as "1.0.0".
    pub version: String,
    #[serde(default)]
    pub kind: ClientKind,
    /// The client process, so a lease bound to the connection can fall back
    /// to that process's lifetime after a daemon restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessRef>,
    /// Free text shown by `leases` and the menu bar, such as the agent's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl ClientInfo {
    pub fn new(name: impl Into<String>, version: impl Into<String>, kind: ClientKind) -> Self {
        Self { name: name.into(), version: version.into(), kind, process: None, label: None }
    }
}

/// Client → daemon, first message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// The newest protocol the client speaks.
    pub protocol: u32,
    /// The oldest protocol the client still speaks.
    pub min_protocol: u32,
    pub client: ClientInfo,
}

impl Hello {
    pub fn new(client: ClientInfo) -> Self {
        Self { protocol: crate::PROTOCOL_VERSION, min_protocol: crate::MIN_PROTOCOL_VERSION, client }
    }
}

/// Daemon → client, first message when the client is accepted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    /// The protocol both sides speak from now on.
    pub protocol: u32,
    /// The fast-ios release the daemon runs.
    pub daemon_version: String,
    pub pid: i32,
    /// Changes every time the daemon starts. Event sequence numbers are only
    /// comparable within one instance.
    pub instance: String,
    #[serde(with = "fios_core::json::date::iso")]
    #[schemars(with = "String")]
    pub started_at: Date,
    /// This connection's number in the daemon's logs and lease listings.
    pub connection: u64,
    /// Optional features: "events", "leases.connection", "mcp.http", ….
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl Welcome {
    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// The daemon runs another fast-ios release than `client_version`
    /// (after an upgrade, until launchd restarts it). The protocol still
    /// matched, so everything works; the CLI may offer a restart.
    pub fn version_skew(&self, client_version: &str) -> Option<VersionSkew> {
        (self.daemon_version != client_version)
            .then(|| VersionSkew { daemon: self.daemon_version.clone(), client: client_version.to_string() })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VersionSkew {
    pub daemon: String,
    pub client: String,
}

/// Capabilities this build of the daemon announces.
pub mod capability {
    pub const EVENTS: &str = "events";
    pub const EVENT_REPLAY: &str = "events.replay";
    pub const LEASES_BY_CONNECTION: &str = "leases.connection";
    pub const CANCEL: &str = "cancel";
    pub const PROGRESS: &str = "progress";
    pub const MCP_HTTP: &str = "mcp.http";
}

/// The protocol both sides speak: the newest version both support.
///
/// `ours` is the daemon's (min, max). Refuses when the ranges do not
/// overlap, saying which side to upgrade.
pub fn negotiate(hello: &Hello, ours_min: u32, ours_max: u32) -> Result<u32, ErrorBody> {
    let chosen = hello.protocol.min(ours_max);
    if chosen < hello.min_protocol || chosen < ours_min {
        let (message, next) = if hello.protocol < ours_min {
            (
                format!(
                    "This fast-ios ({} {}) is older than the running daemon (protocol {} to {}, client {}).",
                    hello.client.name, hello.client.version, ours_min, ours_max, hello.protocol
                ),
                "Update fast-ios (`fast-ios update`), or run the command with FASTIOS_DAEMON=off.",
            )
        } else {
            (
                format!(
                    "The running fast-ios daemon is older than this fast-ios ({} {}): daemon protocol {} to {}, client {} to {}.",
                    hello.client.name, hello.client.version, ours_min, ours_max, hello.min_protocol, hello.protocol
                ),
                "Restart the daemon so it runs this version: `fast-ios daemon restart`.",
            )
        };
        return Err(ErrorBody::protocol_mismatch(message).with_next_step(next));
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(min: u32, max: u32) -> Hello {
        Hello { protocol: max, min_protocol: min, client: ClientInfo::new("fast-ios", "1.0.0", ClientKind::Cli) }
    }

    #[test]
    fn picks_the_newest_shared_version() {
        assert_eq!(negotiate(&hello(1, 1), 1, 1).unwrap(), 1);
        assert_eq!(negotiate(&hello(1, 3), 1, 2).unwrap(), 2);
        assert_eq!(negotiate(&hello(2, 2), 1, 3).unwrap(), 2);
    }

    #[test]
    fn refuses_disjoint_ranges_with_a_next_step() {
        let old_client = negotiate(&hello(1, 1), 2, 3).unwrap_err();
        assert_eq!(old_client.code, "protocol_mismatch");
        assert!(old_client.next_step().unwrap().contains("update"));
        let old_daemon = negotiate(&hello(3, 4), 1, 2).unwrap_err();
        assert!(old_daemon.next_step().unwrap().contains("daemon restart"));
    }

    #[test]
    fn unknown_client_kind_reads_as_other() {
        let k: ClientKind = serde_json::from_str("\"watch\"").unwrap();
        assert_eq!(k, ClientKind::Other);
    }
}
