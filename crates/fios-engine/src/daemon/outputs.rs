//! The `--json` objects of the daemon requests that have no MCP tool of
//! their own (shutdown, savings, measuring every booted simulator, healing
//! every user app), and `status` answered from the world model.

use std::collections::BTreeMap;

use fios_core::json::date;
use fios_core::model::{FastIosState, SimMeasurement, runtime_name};
use fios_core::output::{SimulatorRef, SimulatorStatus, StatusOutput};
use fios_core::savings::{BaselineSource, Saving, Total};
use fios_ops::heal_store::HealEvent;
use fios_proto::view::SimulatorView;
use serde::Serialize;

/// `shutdown --json` and `boot --json`: the simulator as it was before
/// (`simulator.state`) and its state now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerOutput {
    pub schema_version: i64,
    pub simulator: SimulatorRef,
    /// False when it already was in the state asked for.
    pub changed: bool,
    /// "Booted" or "Shutdown".
    pub state: String,
}

/// One simulator in `measure --json` without a simulator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasuredSimulator {
    pub udid: String,
    pub name: String,
    pub runtime: String,
    pub process_count: usize,
    /// Summed footprint of every process, bytes.
    pub total_bytes: i64,
}

/// `measure --json` without a simulator: every booted one.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeasureAllOutput {
    pub schema_version: i64,
    pub device_set: Option<String>,
    pub simulators: Vec<MeasuredSimulator>,
    /// With `detailed`: each simulator's `measure --json` object.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detailed: Vec<serde_json::Value>,
}

/// One running light simulator's saving.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorSaving {
    pub udid: String,
    pub name: String,
    /// What it uses now, bytes.
    pub current_bytes: i64,
    /// What it would use full, bytes.
    pub full_bytes: i64,
    pub saved_bytes: i64,
    /// "measured", "measured on the same model" or "estimated".
    pub basis: String,
    /// Memory still climbs after its start: the saving will shrink a little.
    pub settling: bool,
}

/// The total over every running light simulator (`Savings.Total`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavingsTotal {
    pub saved_bytes: i64,
    pub current_bytes: i64,
    pub full_bytes: i64,
    pub count: usize,
    pub settling: bool,
    /// The weakest basis among them.
    pub basis: String,
    /// When the newest measured full size was taken; null for the estimate.
    pub measured_at: Option<String>,
    /// What the estimate is, when the basis is the estimate.
    pub estimate: Option<String>,
}

/// `savings --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavingsOutput {
    pub schema_version: i64,
    pub device_set: Option<String>,
    pub simulators: Vec<SimulatorSaving>,
    /// Null when no light simulator runs.
    pub total: Option<SavingsTotal>,
    /// Every running simulator's memory and everything fast-ios saves,
    /// lanes included.
    pub summary: fios_core::savings::SummaryReport,
}

/// `heal --json` without an app: every event of the run, for every user app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealAllOutput {
    pub schema_version: i64,
    pub udid: String,
    /// Null: every app the user installed.
    pub bundle_identifier: Option<String>,
    pub events: Vec<HealEvent>,
    pub repaired: usize,
}

fn basis(source: BaselineSource) -> &'static str {
    match source {
        BaselineSource::Measured(_) => "measured",
        BaselineSource::SameModel(_) => "measured on the same model",
        BaselineSource::Estimated => "estimated",
    }
}

pub fn saving(udid: &str, name: &str, s: &Saving) -> SimulatorSaving {
    SimulatorSaving {
        udid: udid.into(),
        name: name.into(),
        current_bytes: s.current,
        full_bytes: s.baseline.bytes,
        saved_bytes: s.saved(),
        basis: s.baseline.label().into(),
        settling: s.settling,
    }
}

pub fn total(t: &Total) -> SavingsTotal {
    let measured_at = match t.source {
        BaselineSource::Measured(d) | BaselineSource::SameModel(d) => Some(date::format(&d)),
        BaselineSource::Estimated => None,
    };
    SavingsTotal {
        saved_bytes: t.saved,
        current_bytes: t.current,
        full_bytes: t.full,
        count: t.count,
        settling: t.settling,
        basis: basis(t.source).into(),
        measured_at,
        estimate: matches!(t.source, BaselineSource::Estimated)
            .then(|| fios_core::savings::ESTIMATE_DESCRIPTION.to_string()),
    }
}

/// `status --json` from the world model: the same rows `fios_sim::commands::status`
/// builds, with memory from the last sample instead of a new measurement.
pub fn status_from_world(
    device_set: Option<String>,
    simulators: &[SimulatorView],
    state: &FastIosState,
    measured: &BTreeMap<String, SimMeasurement>,
) -> StatusOutput {
    let rows = simulators
        .iter()
        .filter(|s| s.is_available)
        .map(|s| {
            let off = s.disabled_count.unwrap_or(0);
            let m = if s.is_booted() { measured.get(&s.udid) } else { None };
            SimulatorStatus {
                udid: s.udid.clone(),
                name: s.name.clone(),
                runtime: runtime_name(&s.runtime_identifier),
                runtime_identifier: s.runtime_identifier.clone(),
                device_type: s.device_type_identifier.clone(),
                state: s.state.clone(),
                slim: off > 0,
                disabled_count: off,
                profile_name: state
                    .devices
                    .get(&s.udid)
                    .map(|r| r.profile_name.clone())
                    .or_else(|| (off > 0).then(|| "set outside fast-ios".to_string())),
                processes: m.map(|m| m.processes),
                memory_bytes: m.map(|m| m.bytes),
                lease: None,
                environment: None,
                idle_seconds: None,
            }
        })
        .collect();
    StatusOutput::new(device_set, rows)
}
