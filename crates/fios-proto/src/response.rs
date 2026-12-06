//! What the daemon answers. On the wire: `{"method": "status", "result": {...}}`.
//!
//! Engine commands (status, slim, off, run, shot, heal, repairs, savings,
//! measure) answer with an [`Output`]: the exact JSON object the command
//! prints with `--json` in direct mode, `schemaVersion` included. The CLI
//! prints it as it is and the MCP server returns it as `structuredContent`,
//! so daemon mode and direct mode print the same bytes. Those shapes are
//! defined by the engine (fios_core::output), not here.
//!
//! What only the daemon decides (leases bound to connections, the pool's
//! settings, subscriptions) is typed, and still carries the command's
//! `--json` object in `output` where there is one.

use fios_core::Date;
use fios_core::model::{Lease, LeaseTicket, MemoryStatus, PoolDevice};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::mirror::{LeaseSchema, LeaseTicketSchema, PoolDeviceSchema};
use crate::view::{BoundTo, LeaseView, PoolConfig, WorldSnapshot};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(remote = "Self", tag = "method", content = "result", rename_all = "snake_case")]
pub enum Response {
    Pong(Pong),
    Status(Output),
    Leases(LeaseList),
    LeaseAcquired(LeaseGrant),
    LeaseReleased(LeaseReleaseOutcome),
    LeaseRenewed(LeaseRenewOutcome),
    Pool(PoolReport),
    Slim(Output),
    Off(Output),
    Shutdown(Output),
    Boot(Output),
    Run(Output),
    Shot(Output),
    Heal(Output),
    Repairs(Output),
    Savings(Output),
    Measure(Output),
    Subscribed(Subscribed),
    Unsubscribed(Unsubscribed),
    ShuttingDown(ShuttingDown),
    /// A response this build does not know (a newer daemon).
    Unknown,
}

const KNOWN_METHODS: &[&str] = &[
    "pong",
    "status",
    "leases",
    "lease_acquired",
    "lease_released",
    "lease_renewed",
    "pool",
    "slim",
    "off",
    "shutdown",
    "boot",
    "run",
    "shot",
    "heal",
    "repairs",
    "savings",
    "measure",
    "subscribed",
    "unsubscribed",
    "shutting_down",
];

impl Serialize for Response {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Response::serialize(self, s)
    }
}

/// A method this build does not know decodes as [`Response::Unknown`]; a
/// known method with a malformed result is still an error.
impl<'de> Deserialize<'de> for Response {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let known = v.get("method").and_then(Value::as_str).is_some_and(|m| KNOWN_METHODS.contains(&m));
        if !known {
            return Ok(Response::Unknown);
        }
        Response::deserialize(v).map_err(serde::de::Error::custom)
    }
}

impl Response {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Pong(_) => "pong",
            Self::Status(_) => "status",
            Self::Leases(_) => "leases",
            Self::LeaseAcquired(_) => "lease_acquired",
            Self::LeaseReleased(_) => "lease_released",
            Self::LeaseRenewed(_) => "lease_renewed",
            Self::Pool(_) => "pool",
            Self::Slim(_) => "slim",
            Self::Off(_) => "off",
            Self::Shutdown(_) => "shutdown",
            Self::Boot(_) => "boot",
            Self::Run(_) => "run",
            Self::Shot(_) => "shot",
            Self::Heal(_) => "heal",
            Self::Repairs(_) => "repairs",
            Self::Savings(_) => "savings",
            Self::Measure(_) => "measure",
            Self::Subscribed(_) => "subscribed",
            Self::Unsubscribed(_) => "unsubscribed",
            Self::ShuttingDown(_) => "shutting_down",
            Self::Unknown => "unknown",
        }
    }

    /// The `--json` object the CLI prints for this response, when there is one.
    pub fn output(&self) -> Option<&Output> {
        match self {
            Self::Status(o)
            | Self::Slim(o)
            | Self::Off(o)
            | Self::Shutdown(o)
            | Self::Boot(o)
            | Self::Run(o)
            | Self::Shot(o)
            | Self::Heal(o)
            | Self::Repairs(o)
            | Self::Savings(o)
            | Self::Measure(o) => Some(o),
            Self::LeaseAcquired(g) => Some(&g.output),
            Self::LeaseReleased(r) => Some(&r.output),
            Self::Pool(p) => p.output.as_ref(),
            Self::Leases(l) => l.output.as_ref(),
            _ => None,
        }
    }
}

/// A command's `--json` object, verbatim.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Output(pub Value);

impl Output {
    pub fn new(v: Value) -> Self {
        Self(v)
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
    pub fn into_value(self) -> Value {
        self.0
    }
}

impl From<Value> for Output {
    fn from(v: Value) -> Self {
        Self(v)
    }
}

impl JsonSchema for Output {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Output".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "object",
            "description": "The JSON object the command prints with --json in direct mode, schemaVersion included.",
            "properties": {"schemaVersion": {"type": "integer"}},
            "additionalProperties": true
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Pong {
    pub daemon_version: String,
    pub uptime_seconds: u64,
    /// Requests running now, on every connection.
    pub in_flight: u32,
    pub connections: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseList {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    pub leases: Vec<LeaseView>,
    #[schemars(with = "Vec<PoolDeviceSchema>")]
    pub pool: Vec<PoolDevice>,
    #[schemars(with = "Vec<LeaseTicketSchema>")]
    pub queue: Vec<LeaseTicket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryStatus>,
    /// The `leases --json` object, when the engine builds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Output>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GrantStatus {
    Leased,
    /// Not enough memory, or the queue wait ran out. `output` says why and
    /// what to do; the CLI exits 2.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseGrant {
    pub status: GrantStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<LeaseSchema>")]
    pub lease: Option<Lease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_to: Option<BoundTo>,
    /// The `lease --json` object.
    pub output: Output,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseReleaseOutcome {
    pub udid: String,
    /// False when it was not leased.
    pub released: bool,
    /// The `release --json` object.
    pub output: Output,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseRenewOutcome {
    pub udid: String,
    #[serde(with = "fios_core::json::date::iso")]
    #[schemars(with = "String")]
    pub expires_at: Date,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolReport {
    pub config: PoolConfig,
    /// Free booted pool simulators.
    pub free: Vec<String>,
    /// Simulators this call booted.
    #[serde(default)]
    pub booted: Vec<String>,
    /// Why the pool is short of its size; None when it is full.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_because: Option<String>,
    /// The `pool --json` object, when the call changed the pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Output>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Subscribed {
    /// The id events of this subscription carry. Equal to the request id.
    pub subscription: u64,
    pub instance: String,
    /// The newest sequence number so far.
    pub last_seq: u64,
    /// Events replayed after `sinceSeq`, sent right after this reply.
    #[serde(default)]
    pub replayed: u64,
    /// Events after `sinceSeq` that are no longer buffered (or from another
    /// instance): the client should resynchronise from `snapshot` or `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<WorldSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Unsubscribed {
    pub subscription: u64,
    pub existed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShuttingDown {
    pub pid: i32,
    /// Requests still running; they get a grace period, then are cancelled.
    pub in_flight: u32,
    pub restart: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_response_decodes() {
        let r: Response = serde_json::from_str(r#"{"method":"teleport","result":{"x":1}}"#).unwrap();
        assert_eq!(r, Response::Unknown);
    }

    #[test]
    fn output_is_transparent() {
        let r = Response::Status(Output(serde_json::json!({"schemaVersion": 1, "simulators": []})));
        assert_eq!(
            fios_core::json::to_string(&r).unwrap(),
            r#"{"method":"status","result":{"schemaVersion":1,"simulators":[]}}"#
        );
    }
}
