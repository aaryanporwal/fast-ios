//! What `lease`, `release` and `leases` return: the `--json` output and the
//! MCP `structuredContent` (Swift's `LeaseToolOutput`, `ReleaseToolOutput`
//! and `LeasesToolOutput`). Every `Option` serializes as null, as Swift's
//! `@EncodeNull` did.

use fios_core::json::date;
use fios_core::memory_advice::{AppMemory, RunningSimulator};
use fios_core::model::{AdmissionPolicy, MemoryStatus};
use fios_core::sim_health::Replacement;
use serde::Serialize;

use crate::manager::{LeaseListing, LeaseRefusal, LeaseResult};
use crate::trim::Decision;

/// `lease --json`: a granted lease, or a refusal (`status` "refused").
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseToolOutput {
    pub schema_version: i64,
    /// "leased" or "refused".
    pub status: String,
    pub udid: Option<String>,
    pub name: Option<String>,
    pub device_set: Option<String>,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    pub profile: Option<String>,
    /// The leased simulator runs light. None when refused.
    pub light: Option<bool>,
    /// "reused-booted", "booted-shut-down" or "created".
    pub source: Option<String>,
    pub owner: Option<String>,
    pub owner_pid: Option<i64>,
    pub expires_at: Option<String>,
    pub waited_seconds: f64,
    pub prepare_seconds: Option<f64>,
    /// True when the simulator was cloned from a slim template.
    pub cloned: bool,
    /// Simulators that failed to boot or answer and were retired first.
    pub replaced: Vec<Replacement>,
    /// Refusals: the outcome and why, in one sentence.
    pub message: Option<String>,
    /// Refusals: "memory" or "queue".
    pub reason: Option<String>,
    pub detail: Option<String>,
    pub queue_position: Option<i64>,
    pub memory: Option<MemoryStatus>,
    pub policy: Option<AdmissionPolicy>,
    /// Refusals: what uses the memory.
    pub usage: Option<Vec<String>>,
    /// Refusals: what to do next (exact commands).
    pub next_step: Option<String>,
    /// Memory refusals: the running simulators.
    pub simulators: Option<Vec<RunningSimulator>>,
    /// Memory refusals: the largest apps.
    pub largest_apps: Option<Vec<AppMemory>>,
    /// The app environment the simulator is recorded as signed in to.
    pub environment: Option<String>,
    /// True when it was already signed in to the requested environment;
    /// false: sign in, and later requests for it will reuse this one.
    pub environment_matched: bool,
    /// What fast-ios did to free memory while this request waited.
    pub reclaimed: Vec<String>,
}

impl LeaseToolOutput {
    fn empty(status: &str, waited_seconds: f64) -> Self {
        Self {
            schema_version: fios_core::SCHEMA_VERSION,
            status: status.into(),
            udid: None,
            name: None,
            device_set: None,
            runtime: None,
            device_type: None,
            profile: None,
            light: None,
            source: None,
            owner: None,
            owner_pid: None,
            expires_at: None,
            waited_seconds,
            prepare_seconds: None,
            cloned: false,
            replaced: Vec::new(),
            message: None,
            reason: None,
            detail: None,
            queue_position: None,
            memory: None,
            policy: None,
            usage: None,
            next_step: None,
            simulators: None,
            largest_apps: None,
            environment: None,
            environment_matched: false,
            reclaimed: Vec::new(),
        }
    }

    /// A granted lease.
    pub fn leased(r: &LeaseResult) -> Self {
        Self {
            udid: Some(r.udid.clone()),
            name: Some(r.name.clone()),
            device_set: r.device_set.clone(),
            runtime: Some(r.runtime.clone()),
            device_type: Some(r.device_type.clone()),
            profile: Some(r.profile.clone()),
            light: Some(r.light),
            source: Some(r.source.as_str().into()),
            owner: Some(r.owner.clone()),
            owner_pid: r.owner_pid.map(i64::from),
            expires_at: Some(date::format(&r.expires_at)),
            prepare_seconds: Some(r.prepare_seconds),
            cloned: r.cloned,
            replaced: r.replaced.clone(),
            environment: r.environment.clone(),
            environment_matched: r.environment_matched,
            reclaimed: r.reclaimed.clone(),
            ..Self::empty(&r.status, r.waited_seconds)
        }
    }

    /// A refusal; `device_set` is the set in effect.
    pub fn refused(r: &LeaseRefusal, device_set: Option<String>) -> Self {
        let memory = r.reason == "memory";
        Self {
            reason: Some(r.reason.clone()),
            detail: Some(r.detail.clone()),
            queue_position: r.queue_position,
            memory: Some(r.memory.clone()),
            policy: Some(r.policy.clone()),
            device_set,
            usage: Some(r.usage.clone()),
            next_step: Some(r.next_step.clone()),
            message: Some(r.headline()),
            simulators: memory.then(|| r.simulators.clone()),
            largest_apps: memory.then(|| r.largest_apps.clone()),
            reclaimed: r.reclaimed.clone(),
            ..Self::empty(&r.status, r.waited_seconds)
        }
    }
}

/// `release --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseToolOutput {
    /// Why it was not leased any more, when fast-ios ended the lease because
    /// the simulator had stayed off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub schema_version: i64,
    pub udid: String,
    /// "released" or "not-leased".
    pub status: String,
}

/// One lease in `leases --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseRow {
    pub udid: String,
    pub name: Option<String>,
    pub owner: String,
    pub owner_pid: Option<i64>,
    pub owner_alive: Option<bool>,
    /// "preparing" or "ready".
    pub status: String,
    pub profile: String,
    pub leased_at: String,
    pub expires_at: String,
    pub remaining_seconds: i64,
}

/// One pool simulator in `leases --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolRow {
    pub udid: String,
    pub name: String,
    /// null for the default set.
    pub device_set: Option<String>,
    pub runtime: String,
    pub device_type: String,
    pub created_at: String,
    pub adopted: bool,
    pub draining: bool,
}

/// One waiting request in `leases --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueRow {
    pub owner: String,
    pub pid: i64,
    pub enqueued_at: String,
}

/// `leases --json`.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeasesToolOutput {
    pub schema_version: i64,
    pub device_set: Option<String>,
    pub leases: Vec<LeaseRow>,
    pub pool: Vec<PoolRow>,
    pub queue: Vec<QueueRow>,
    /// Leases this call freed because their TTL passed or their owner exited.
    pub released: Vec<String>,
    /// Leases fast-ios ended in the last day because the simulator had
    /// stayed off: whose, why, and how to get another.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ended_while_off: Vec<String>,
    pub memory: MemoryStatus,
    /// Free pool simulators this call shut down: udid and reason (memory,
    /// idle, over-size).
    pub shut_down: Vec<Decision>,
    /// One line per pool simulator of this device set.
    pub pool_status: Vec<String>,
}

impl LeasesToolOutput {
    pub fn new(l: &LeaseListing, device_set: Option<String>) -> Self {
        Self {
            schema_version: fios_core::SCHEMA_VERSION,
            device_set,
            leases: l
                .leases
                .iter()
                .map(|r| LeaseRow {
                    udid: r.udid.clone(),
                    name: r.name.clone(),
                    owner: r.owner.clone(),
                    owner_pid: r.owner_pid.map(i64::from),
                    owner_alive: r.owner_alive,
                    status: r.status.clone(),
                    profile: r.profile.clone(),
                    leased_at: date::format(&r.leased_at),
                    expires_at: date::format(&r.expires_at),
                    remaining_seconds: r.remaining_seconds,
                })
                .collect(),
            pool: l
                .pool
                .iter()
                .map(|d| PoolRow {
                    udid: d.udid.clone(),
                    name: d.name.clone(),
                    device_set: if d.device_set.is_empty() { None } else { Some(d.device_set.clone()) },
                    runtime: d.runtime.clone(),
                    device_type: d.device_type.clone(),
                    created_at: date::format(&d.created_at),
                    adopted: d.adopted,
                    draining: d.draining,
                })
                .collect(),
            queue: l
                .queue
                .iter()
                .map(|t| QueueRow {
                    owner: t.owner.clone(),
                    pid: i64::from(t.process.pid),
                    enqueued_at: date::format(&t.enqueued_at),
                })
                .collect(),
            released: l.released.clone(),
            ended_while_off: l.ended_while_off.clone(),
            memory: l.memory.clone(),
            shut_down: l.shut_down.clone(),
            pool_status: l.pool_status.clone(),
        }
    }
}
