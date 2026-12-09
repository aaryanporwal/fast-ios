//! The JSON that `--json` prints and that the MCP tools return as
//! `structuredContent`, for `status`, `profile`, `slim`, `off`, `measure`,
//! `catalog` and `watch`. Field names are part of the public interface: add
//! fields freely, never rename or remove one without bumping
//! `schemaVersion`.
//!
//! Optionals the Swift version always wrote (as `null` when unknown) are
//! plain `Option<T>`; encode through [`crate::json`].
//!
//! Other commands keep their output types next to their code (leases in
//! fios-lease, `run` in fios-ops, and so on).

use serde::Serialize;

use crate::capability_map::CapabilityRule;
use crate::catalog;
use crate::json::SCHEMA_VERSION;
use crate::model::{SimDevice, SlimProfile};
use crate::never_disable;
use crate::profile::AppFacts;

pub use crate::memory_advice::{AppMemory, RunningSimulator};
pub use crate::sim_health::Replacement;

/// A simulator, as commands that act on one report it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorRef {
    pub udid: String,
    pub name: String,
    /// "iOS 27.0"
    pub runtime: String,
    pub runtime_identifier: String,
    pub device_type: Option<String>,
    /// simctl's state before the command ran: "Booted", "Shutdown", …
    pub state: String,
}

impl From<&SimDevice> for SimulatorRef {
    fn from(d: &SimDevice) -> Self {
        Self {
            udid: d.udid.clone(),
            name: d.name.clone(),
            runtime: d.runtime_name(),
            runtime_identifier: d.runtime_identifier.clone(),
            device_type: d.device_type_identifier.clone(),
            state: d.state.clone(),
        }
    }
}

/// One row of `status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorStatus {
    pub udid: String,
    pub name: String,
    pub runtime: String,
    pub runtime_identifier: String,
    pub device_type: Option<String>,
    pub state: String,
    /// True when at least one catalog service is disabled.
    pub slim: bool,
    /// Catalog services disabled in the simulator's launchd store.
    pub disabled_count: usize,
    /// The fast-ios profile applied, "set outside fast-ios", or null for stock.
    pub profile_name: Option<String>,
    /// Booted simulators only: processes under its launchd_sim.
    pub processes: Option<usize>,
    /// Booted simulators only: summed phys_footprint (top's MEM column), bytes.
    pub memory_bytes: Option<i64>,
    /// Who holds it from the fast-ios pool, or null when nobody does.
    pub lease: Option<SimulatorLease>,
    /// The app environment it is recorded as signed in to ("staging").
    pub environment: Option<String>,
    /// Pool simulators nobody holds: seconds since the last lease ended.
    pub idle_seconds: Option<i64>,
}

/// A lease, as `status` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorLease {
    /// The session or process that holds it ("Claude · Fix login").
    pub owner: String,
    pub owner_pid: Option<i64>,
    /// "preparing" or "ready".
    pub status: String,
    /// ISO 8601.
    pub leased_at: String,
    /// Seconds since it was leased.
    pub held_seconds: i64,
    /// ISO 8601: when it is released unless renewed or released earlier.
    pub expires_at: String,
    pub remaining_seconds: i64,
}

/// A request waiting for a simulator, as `status` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRequest {
    /// 1 for the first in line.
    pub position: i64,
    pub owner: String,
    pub waiting_seconds: i64,
    /// "memory", "queue" or "held"; null while it is still deciding.
    pub waiting_for: Option<String>,
    /// Why it waits, in words.
    pub detail: Option<String>,
    /// A specific simulator asked for.
    pub udid: Option<String>,
    /// The signed-in environment asked for.
    pub environment: Option<String>,
}

/// What fast-ios is doing about low memory, while requests wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusNotice {
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusOutput {
    pub schema_version: i64,
    /// The custom device set, or null for the default set.
    pub device_set: Option<String>,
    pub simulators: Vec<SimulatorStatus>,
    /// The Mac's memory now.
    pub memory: Option<crate::model::MemoryStatus>,
    /// Requests waiting for a simulator, first in line first.
    pub queue: Vec<QueuedRequest>,
    /// Set while requests wait: why, and what fast-ios is doing about it.
    pub notice: Option<StatusNotice>,
}

impl StatusOutput {
    pub fn new(device_set: Option<String>, simulators: Vec<SimulatorStatus>) -> Self {
        Self { schema_version: SCHEMA_VERSION, device_set, simulators, memory: None, queue: Vec::new(), notice: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MatchedRule {
    pub trigger: String,
    pub reason: String,
    pub keep: Vec<String>,
}

impl From<&CapabilityRule> for MatchedRule {
    fn from(r: &CapabilityRule) -> Self {
        Self { trigger: r.trigger.to_string(), reason: r.reason.clone(), keep: r.keep.clone() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileOutput {
    pub schema_version: i64,
    /// The .app that was read.
    pub app: String,
    pub bundle_identifier: Option<String>,
    pub profile: SlimProfile,
    pub matched_rules: Vec<MatchedRule>,
    /// Size of the slimmable catalog: keep + disable counts add up to it.
    pub catalog_count: usize,
    pub never_disabled: Vec<String>,
}

impl ProfileOutput {
    pub fn new(facts: &AppFacts, profile: SlimProfile, matches: &[&CapabilityRule]) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            app: facts.app_path.clone(),
            bundle_identifier: facts.bundle_identifier.clone(),
            profile,
            matched_rules: matches.iter().map(|r| MatchedRule::from(*r)).collect(),
            catalog_count: catalog::slimmable().len(),
            never_disabled: never_disable::labels().keys().cloned().collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    pub name: String,
    pub app_path: Option<String>,
    pub keep_count: usize,
    pub disable_count: usize,
}

impl From<&SlimProfile> for ProfileSummary {
    fn from(p: &SlimProfile) -> Self {
        Self {
            name: p.name.clone(),
            app_path: p.app_path.clone(),
            keep_count: p.keep.len(),
            disable_count: p.disable.len(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SlimOutput {
    pub schema_version: i64,
    pub simulator: SimulatorRef,
    pub profile: ProfileSummary,
    /// Labels newly disabled by this run.
    pub disabled: Vec<String>,
    /// Labels re-enabled by this run (the new profile keeps them).
    pub reenabled: Vec<String>,
    /// True when the simulator is booted after the run.
    pub booted: bool,
    /// True when booted and launchd reports every override. False when left shut down.
    pub verified: bool,
    /// Overrides launchd does not report after boot. Empty when verified or shut down.
    pub not_honoured: Vec<String>,
    /// Progress lines, in order.
    pub log: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OffOutput {
    pub schema_version: i64,
    pub simulator: SimulatorRef,
    pub reenabled: Vec<String>,
    /// True when nothing had to change.
    pub already_stock: bool,
    pub booted: bool,
    pub log: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeasuredProcess {
    pub pid: i32,
    pub name: String,
    /// phys_footprint, bytes.
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeasureOutput {
    pub schema_version: i64,
    pub simulator: SimulatorRef,
    pub process_count: usize,
    /// Summed footprint of every process, bytes.
    pub total_bytes: i64,
    /// Every process, largest first.
    pub processes: Vec<MeasuredProcess>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogService {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogCategory {
    pub id: String,
    pub name: String,
    pub description: String,
    /// What stops working while this category is off.
    pub downside: String,
    #[serde(rename = "approxMemoryMB")]
    pub approx_memory_mb: i64,
    pub services: Vec<CatalogService>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProtectedService {
    pub label: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogOutput {
    pub schema_version: i64,
    pub slimmable_count: usize,
    pub categories: Vec<CatalogCategory>,
    pub never_disabled: Vec<ProtectedService>,
}

/// `fast-ios catalog`: the whole catalog and the never-disable list.
pub fn catalog() -> CatalogOutput {
    CatalogOutput {
        schema_version: SCHEMA_VERSION,
        slimmable_count: catalog::slimmable().len(),
        categories: catalog::categories()
            .iter()
            .map(|c| CatalogCategory {
                id: c.id.clone(),
                name: c.name.clone(),
                description: c.description.clone(),
                downside: c.downside.clone(),
                approx_memory_mb: c.approx_memory_mb,
                services: c
                    .labels
                    .iter()
                    .map(|l| CatalogService { label: l.clone(), description: catalog::description(l).to_string() })
                    .collect(),
            })
            .collect(),
        never_disabled: never_disable::labels()
            .iter()
            .map(|(label, reason)| ProtectedService { label: label.clone(), reason: reason.clone() })
            .collect(),
    }
}

/// `watch --json` prints one of these per line (NDJSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WatchEvent {
    pub schema_version: i64,
    /// "watching", "slimmed", "skipped" or "error".
    pub event: String,
    pub udid: Option<String>,
    pub message: Option<String>,
    pub disabled_count: Option<usize>,
    pub set_folders: Option<Vec<String>>,
    pub profile: Option<ProfileSummary>,
}

impl WatchEvent {
    /// An event with every optional field null.
    pub fn new(event: impl Into<String>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            event: event.into(),
            udid: None,
            message: None,
            disabled_count: None,
            set_folders: None,
            profile: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    fn device() -> SimDevice {
        SimDevice {
            udid: "00000000-0000-0000-0000-000000000001".into(),
            name: "Test iPhone".into(),
            state: "Booted".into(),
            is_available: true,
            runtime_identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
            device_type_identifier: None,
        }
    }

    #[test]
    fn simulator_ref_writes_null_device_type() {
        let r = SimulatorRef::from(&device());
        assert_eq!(
            json::to_string(&r).unwrap(),
            r#"{"deviceType":null,"name":"Test iPhone","runtime":"iOS 27.0","runtimeIdentifier":"com.apple.CoreSimulator.SimRuntime.iOS-27-0","state":"Booted","udid":"00000000-0000-0000-0000-000000000001"}"#
        );
    }

    #[test]
    fn catalog_output_shape() {
        let c = catalog();
        assert_eq!(c.categories.len(), 16);
        assert_eq!(c.never_disabled.len(), 22);
        assert_eq!(c.never_disabled[0].label, "com.apple.CoreSimulator.bridge");
        let text = json::to_string(&c).unwrap();
        assert!(
            text.starts_with(r#"{"categories":[{"approxMemoryMB":675,"description":"Home and lock screen posters"#)
        );
        assert!(text.contains(r#""schemaVersion":1"#));
    }

    #[test]
    fn watch_event_writes_nulls() {
        let e = WatchEvent::new("watching");
        assert_eq!(
            json::to_string(&e).unwrap(),
            r#"{"disabledCount":null,"event":"watching","message":null,"profile":null,"schemaVersion":1,"setFolders":null,"udid":null}"#
        );
    }

    #[test]
    fn profile_summary_counts() {
        let p = crate::profile::full(&[]);
        let s = ProfileSummary::from(&p);
        assert_eq!(s.disable_count, catalog::slimmable().len());
        assert!(json::to_string(&s).unwrap().contains(r#""appPath":null"#));
    }
}
