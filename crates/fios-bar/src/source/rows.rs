//! Engine and protocol data, turned into the view model. Shared by the
//! daemon source (which reads `status --json` and events) and the direct
//! source (which reads the engine crates itself).

use std::collections::BTreeSet;

use fios_core::model::FastIosState;
use fios_core::{Date, catalog};
use fios_proto::event::RepairOutcome;
use fios_proto::view::{LeaseView, SimulatorView};
use serde::Deserialize;
use serde_json::Value;

use crate::model::{
    BaselineSource, DeviceKind, LaneSaving, LeaseInfo, LightStatus, Memory, OffGroup, ProfileInfo, Repair, Savings,
    SimState, Simulator,
};

/// What fast-ios says for a simulator slimmed by another tool.
pub const SET_OUTSIDE: &str = "set outside fast-ios";

/// Disabled services grouped by feature (Swift's `OffGroup.groups(for:)`).
pub fn off_groups(disabled: &BTreeSet<String>) -> Vec<OffGroup> {
    let slimmable = catalog::slimmable();
    let mut groups: Vec<OffGroup> = catalog::categories()
        .iter()
        .filter_map(|c| {
            let labels: BTreeSet<&String> = c.labels.iter().filter(|l| slimmable.contains(*l)).collect();
            let off = labels.iter().filter(|l| disabled.contains(**l)).count() as u32;
            (off > 0).then(|| OffGroup {
                id: c.id.clone(),
                name: c.name.clone(),
                downside: c.downside.clone(),
                off,
                total: labels.len() as u32,
            })
        })
        .collect();
    OffGroup::sort(&mut groups);
    groups
}

/// The optional services that are not off, by feature ("Kept on: …").
/// Empty when nothing is known to be off: a full simulator keeps everything
/// and says nothing.
pub fn kept(disabled: &BTreeSet<String>) -> Vec<String> {
    if disabled.is_empty() {
        return Vec::new();
    }
    let mut names: Vec<String> = Vec::new();
    for label in catalog::slimmable().iter().filter(|l| !disabled.contains(*l)) {
        let name =
            catalog::categories_containing(label).first().map(|c| c.name.clone()).unwrap_or_else(|| label.clone());
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Light or full from what it runs with now and what it starts with next.
pub fn light_status(booted: bool, light_now: bool, light_next: bool) -> LightStatus {
    match (booted, light_now, light_next) {
        (false, _, true) => LightStatus::Light,
        (false, _, false) => LightStatus::Full,
        (true, true, true) => LightStatus::Light,
        (true, true, false) => LightStatus::LightUntilRestart,
        (true, false, true) => LightStatus::FullUntilRestart,
        (true, false, false) => LightStatus::Full,
    }
}

/// One row of `status --json` (`fios_core::output::SimulatorStatus`), read
/// leniently: unknown fields are ignored and missing ones default.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StatusRow {
    pub udid: String,
    pub name: String,
    pub runtime: String,
    pub runtime_identifier: String,
    pub device_type: Option<String>,
    pub state: String,
    pub slim: bool,
    pub disabled_count: u32,
    pub profile_name: Option<String>,
    pub processes: Option<u32>,
    pub memory_bytes: Option<i64>,
}

/// `status --json` (`fios_core::output::StatusOutput`).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StatusDoc {
    pub device_set: Option<String>,
    pub simulators: Vec<StatusRow>,
}

impl StatusDoc {
    pub fn parse(output: &Value) -> Result<Self, String> {
        serde_json::from_value(output.clone()).map_err(|e| format!("The daemon's status could not be read: {e}"))
    }
}

/// The saved figure from `savings --json`: its `summary` (light simulators
/// and lanes) joined with its `total` (the light simulators' sizes and how
/// their full size is known). An older daemon sends no summary: the total
/// alone, else the top level. None when nothing is saved.
pub fn savings_from_output(output: &Value) -> Option<Savings> {
    let o = output.get("total").filter(|t| t.is_object()).unwrap_or(output);
    let int = |v: &Value, k: &str| v.get(k).and_then(Value::as_i64);
    let lanes = output
        .pointer("/summary/lanes")
        .map(|l| LaneSaving {
            lanes: int(l, "count").unwrap_or(0).max(0) as u32,
            simulators_avoided: int(l, "simulatorsAvoided").unwrap_or(0).max(0) as u32,
            saved: int(l, "savedBytes").unwrap_or(0).max(0) as u64,
        })
        .unwrap_or_default();
    let count = int(o, "count").unwrap_or(0).max(0) as u32;
    if count == 0 && lanes.saved == 0 {
        return None;
    }
    let light_saved = if count == 0 { 0 } else { int(o, "savedBytes")?.max(0) as u64 };
    let current = int(o, "currentBytes").unwrap_or(0).max(0) as u64;
    let full = int(o, "fullBytes").unwrap_or((light_saved + current) as i64).max(0) as u64;
    let at = o.get("measuredAt").and_then(Value::as_str).and_then(fios_core::json::date::parse);
    // The daemon says `basis` ("measured", "measured on the same model",
    // "estimated"); older outputs said `source` ("sameModel").
    let kind = o.get("basis").or_else(|| o.get("source")).and_then(Value::as_str);
    let source = match (kind, at) {
        (Some("measured"), Some(at)) => BaselineSource::Measured(at),
        (Some("sameModel" | "measured on the same model"), Some(at)) => BaselineSource::SameModel(at),
        _ if count == 0 => BaselineSource::Measured(fios_host::clock::now()),
        _ => BaselineSource::Estimated,
    };
    let settling = o.get("settling").and_then(Value::as_bool).unwrap_or(false);
    Some(Savings { saved: light_saved + lanes.saved, current, full, count, settling, source, lanes })
}

/// From the engine's own summary (direct mode). None when nothing is saved.
pub fn savings_from_summary(s: &fios_core::savings::Summary) -> Option<Savings> {
    let lanes = LaneSaving {
        lanes: s.lanes as u32,
        simulators_avoided: s.simulators_avoided as u32,
        saved: s.lane_saved.max(0) as u64,
    };
    if s.light.is_none() && lanes.saved == 0 {
        return None;
    }
    let mut out = match &s.light {
        Some(t) => savings_from_total(t),
        // Lanes only: their figure is measured now.
        None => Savings {
            saved: 0,
            current: 0,
            full: 0,
            count: 0,
            settling: false,
            source: BaselineSource::Measured(fios_host::clock::now()),
            lanes: LaneSaving::default(),
        },
    };
    out.saved += lanes.saved;
    out.lanes = lanes;
    Some(out)
}

/// The light simulators' saving from the engine's own total.
pub fn savings_from_total(t: &fios_core::savings::Total) -> Savings {
    let source = match t.source {
        fios_core::savings::BaselineSource::Measured(d) => BaselineSource::Measured(d),
        fios_core::savings::BaselineSource::SameModel(d) => BaselineSource::SameModel(d),
        fios_core::savings::BaselineSource::Estimated => BaselineSource::Estimated,
    };
    Savings {
        saved: t.saved.max(0) as u64,
        current: t.current.max(0) as u64,
        full: t.full.max(0) as u64,
        count: t.count as u32,
        settling: t.settling,
        source,
        lanes: LaneSaving::default(),
    }
}

pub fn lease_from_view(l: &LeaseView) -> LeaseInfo {
    LeaseInfo { owner: l.lease.owner.clone(), since: l.lease.leased_at, expires_at: l.lease.expires_at }
}

/// A repair event, as the row's "switched on for MyApp" line. None for
/// outcomes the row does not show (ignored, cap reached).
pub fn repair(
    outcome: RepairOutcome,
    bundle_identifier: &str,
    label: Option<&str>,
    repair_ms: Option<u64>,
    at: Option<Date>,
    evidence: Option<&str>,
) -> Option<Repair> {
    let failed = match outcome {
        RepairOutcome::Repaired => false,
        RepairOutcome::RepairFailed => true,
        _ => return None,
    };
    Some(Repair {
        failed,
        label: label.map(String::from),
        feature: label.map(|l| catalog::categories_containing(l).first().map(|c| c.name.clone()).unwrap_or(l.into())),
        bundle_identifier: bundle_identifier.into(),
        repair_ms,
        at,
        evidence: evidence.map(String::from),
    })
}

/// The repair's service is still on: it failed, or its label is not off.
pub fn repair_still_on(repair: &Repair, disabled: &BTreeSet<String>) -> bool {
    match (&repair.label, repair.failed) {
        (_, true) | (None, _) => true,
        (Some(label), false) => !disabled.contains(label),
    }
}

/// The profile shown for a simulator: state.json's record, or the name
/// `status` gives. "set outside fast-ios" is no profile.
pub fn profile_info(udid: &str, name: Option<&str>, state: &FastIosState) -> Option<ProfileInfo> {
    if let Some(r) = state.devices.get(udid) {
        return Some(ProfileInfo { name: r.profile_name.clone(), app_path: r.app_path.clone() });
    }
    name.filter(|n| *n != SET_OUTSIDE).map(|n| ProfileInfo { name: n.into(), app_path: None })
}

/// The set Make Light uses (state.json's default profile).
pub fn default_profile(state: &FastIosState) -> Option<ProfileInfo> {
    state.default_profile.as_ref().map(|p| ProfileInfo { name: p.name.clone(), app_path: p.app_path.clone() })
}

/// Everything about one simulator that the daemon's `status` row and world
/// view say, plus what only this Mac's files say (the labels that are off).
pub struct DaemonRow<'a> {
    pub status: &'a StatusRow,
    pub view: Option<&'a SimulatorView>,
    pub lease: Option<LeaseInfo>,
    /// Slimmable labels in its overrides on disk (empty when unknown).
    pub labels: BTreeSet<String>,
    pub boot_age_secs: Option<u64>,
    pub last_repair: Option<Repair>,
    pub state: &'a FastIosState,
}

impl DaemonRow<'_> {
    pub fn build(self) -> Simulator {
        let s = self.status;
        let booted = s.state == "Booted";
        let light_next = s.slim || s.disabled_count > 0;
        let light_now = self.view.and_then(|v| v.light).unwrap_or(light_next);
        let memory = match (s.memory_bytes, self.view.and_then(|v| v.memory_mb)) {
            (Some(bytes), _) => Some(Memory { bytes: bytes.max(0) as u64, processes: s.processes.unwrap_or(0) }),
            (None, Some(mb)) => Some(Memory {
                bytes: (mb.max(0) as u64) * 1_048_576,
                processes: self.view.and_then(|v| v.processes).unwrap_or(0),
            }),
            _ => None,
        };
        let runtime = if s.runtime.is_empty() {
            fios_core::model::runtime_name(&s.runtime_identifier)
        } else {
            s.runtime.clone()
        };
        let repair_still_on = self.last_repair.as_ref().is_some_and(|r| repair_still_on(r, &self.labels));
        Simulator {
            udid: s.udid.clone(),
            name: s.name.clone(),
            model: s.device_type.as_deref().map(fios_sim::simctl::device_type_name),
            runtime,
            kind: DeviceKind::from_device_type(s.device_type.as_deref()),
            state: SimState::from_simctl(&s.state),
            light: light_status(booted, light_now, light_next),
            disabled_count: s.disabled_count,
            profile: profile_info(&s.udid, s.profile_name.as_deref(), self.state),
            memory: if booted { memory } else { None },
            boot_age_secs: if booted { self.boot_age_secs } else { None },
            from_pool: self.lease.is_some() || self.view.is_some_and(|v| v.from_pool),
            lease: self.lease,
            last_repair: self.last_repair,
            repair_still_on,
            off_groups: off_groups(&self.labels),
            kept: kept(&self.labels),
        }
    }
}

/// A status row for a simulator only the world view knows (it appeared
/// after the last `status`).
pub fn status_from_view(v: &SimulatorView) -> StatusRow {
    StatusRow {
        udid: v.udid.clone(),
        name: v.name.clone(),
        runtime: fios_core::model::runtime_name(&v.runtime_identifier),
        runtime_identifier: v.runtime_identifier.clone(),
        device_type: v.device_type_identifier.clone(),
        state: v.state.clone(),
        slim: v.light.unwrap_or(false),
        disabled_count: v.disabled_count.unwrap_or(0) as u32,
        profile_name: None,
        processes: v.processes,
        memory_bytes: v.memory_mb.map(|mb| mb * 1_048_576),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn light_states() {
        assert_eq!(light_status(false, false, true), LightStatus::Light);
        assert_eq!(light_status(false, true, false), LightStatus::Full);
        assert_eq!(light_status(true, true, false), LightStatus::LightUntilRestart);
        assert_eq!(light_status(true, false, true), LightStatus::FullUntilRestart);
    }

    #[test]
    fn status_reads_the_cli_shape() {
        let doc = StatusDoc::parse(&json!({
            "schemaVersion": 1, "deviceSet": null,
            "simulators": [{"udid": "U", "name": "iPhone 18 Pro", "runtime": "iOS 27.0",
                "runtimeIdentifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0", "deviceType": null,
                "state": "Booted", "slim": true, "disabledCount": 167, "profileName": "general",
                "processes": 85, "memoryBytes": 1073741824, "extra": 1}]
        }))
        .unwrap();
        assert_eq!(doc.simulators[0].disabled_count, 167);
        assert_eq!(doc.simulators[0].memory_bytes, Some(1 << 30));
    }

    #[test]
    fn savings_shapes() {
        assert_eq!(savings_from_output(&json!({"schemaVersion": 1, "count": 0})), None);
        let s = savings_from_output(&json!({"total": {"savedBytes": 3, "currentBytes": 1, "fullBytes": 4,
            "count": 2, "settling": true, "source": "measured", "measuredAt": "2026-12-01T10:00:00Z"}}))
        .unwrap();
        assert_eq!((s.saved, s.current, s.full, s.count, s.settling), (3, 1, 4, 2, true));
        assert!(matches!(s.source, BaselineSource::Measured(_)));
        let e = savings_from_output(&json!({"savedBytes": 3, "count": 1, "source": "estimated"})).unwrap();
        assert!(e.is_estimate());
    }

    #[test]
    fn groups_and_kept_follow_the_catalog() {
        let all: BTreeSet<String> = catalog::slimmable().clone();
        assert!(kept(&all).is_empty());
        assert!(kept(&BTreeSet::new()).is_empty());
        let groups = off_groups(&all);
        assert!(!groups.is_empty());
        assert!(groups.iter().all(|g| g.off == g.total));
        let mut some = all.clone();
        let first = some.iter().next().cloned().unwrap();
        some.remove(&first);
        assert!(!kept(&some).is_empty());
    }

    #[test]
    fn repairs() {
        assert!(repair(RepairOutcome::Ignored, "com.example.app", None, None, None, None).is_none());
        let r =
            repair(RepairOutcome::Repaired, "com.example.app", Some("com.apple.x"), Some(1600), None, None).unwrap();
        assert!(!r.failed);
        assert!(repair_still_on(&r, &BTreeSet::new()));
        assert!(!repair_still_on(&r, &["com.apple.x".to_string()].into()));
    }
}
