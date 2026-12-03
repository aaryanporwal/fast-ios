//! What `heal` keeps beside state.json: `learned.json` (bundle id -> label
//! -> [`LearnedService`]) and `repairs.jsonl` (one [`HealEvent`] per line).
//!
//! Reads of learned.json go through [`fios_sim::learned`]. Writes take the
//! lease lock (`leases.lock`), as the Swift version did, so a Swift and a
//! Rust healer running at once never overwrite each other.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use fios_core::model::LearnedService;
use fios_core::{FiosError, SCHEMA_VERSION};
use serde::{Deserialize, Serialize};

pub use fios_sim::learned::{Learned, all as learned, for_bundle as learned_for};

/// One `heal` event, as printed with `--json` and kept in repairs.jsonl.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealEvent {
    #[serde(default = "schema_version")]
    pub schema_version: i64,
    /// "healing" (started), "repaired", "repair-failed", "ignored",
    /// "cap-reached", "stopped".
    pub event: String,
    pub time: String,
    pub udid: String,
    pub bundle_identifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mach_service: Option<String>,
    /// The process whose log line showed the failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// Why fast-ios acted or did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The log line, trimmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    /// From the log line's time to the service answering launchctl print.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_to_profile: Option<bool>,
}

fn schema_version() -> i64 {
    SCHEMA_VERSION
}

impl HealEvent {
    /// An event stamped now ([`fios_host::clock::now`]).
    pub fn new(event: &str, udid: &str, bundle_identifier: &str) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            event: event.into(),
            time: fios_core::json::date::format(&fios_host::clock::now()),
            udid: udid.into(),
            bundle_identifier: bundle_identifier.into(),
            label: None,
            mach_service: None,
            process: None,
            why: None,
            evidence: None,
            repair_ms: None,
            saved_to_profile: None,
        }
    }
}

/// `<state folder>/learned.json`
pub fn learned_path() -> PathBuf {
    fios_sim::learned::path()
}

/// `<state folder>/repairs.jsonl`
pub fn repairs_path() -> PathBuf {
    fios_host::paths::state_file("repairs.jsonl")
}

/// `<state folder>/leases.lock`, the lock learned.json writes share with
/// the lease table.
pub fn lock_path() -> PathBuf {
    fios_host::paths::state_file("leases.lock")
}

fn change_learned(change: impl FnOnce(&mut BTreeMap<String, Learned>)) -> Result<(), FiosError> {
    let _guard = fios_host::fsx::lock(&lock_path())?;
    let mut all = learned();
    change(&mut all);
    fios_host::fsx::write_json_pretty(&learned_path(), &all)
}

/// Adds a learned service under the lease lock, so parallel healers do not
/// overwrite each other.
pub fn learn(service: LearnedService, bundle_id: &str) -> Result<(), FiosError> {
    change_learned(|all| {
        all.entry(bundle_id.to_string()).or_default().insert(service.label.clone(), service);
    })
}

/// Forgets what heal learned for an app (all of it, or one label).
pub fn forget(bundle_id: &str, label: Option<&str>) -> Result<(), FiosError> {
    change_learned(|all| match label {
        Some(label) => {
            if let Some(services) = all.get_mut(bundle_id) {
                services.remove(label);
            }
        }
        None => {
            all.remove(bundle_id);
        }
    })
}

/// Appends one event line. O_APPEND keeps concurrent short writes whole.
/// Failures are ignored, like the Swift version.
pub fn record(event: &HealEvent) {
    let Ok(line) = fios_core::json::to_string(event) else { return };
    let path = repairs_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    let _ = file.write_all(format!("{line}\n").as_bytes());
}

/// The last `limit` "repaired" and "repair-failed" events, oldest first,
/// optionally for one simulator or one app. Unreadable lines are skipped.
pub fn repairs(udid: Option<&str>, bundle_id: Option<&str>, limit: usize) -> Vec<HealEvent> {
    let Ok(text) = std::fs::read(repairs_path()) else { return Vec::new() };
    let events: Vec<HealEvent> = text
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_slice::<HealEvent>(l).ok())
        .filter(|e| {
            (e.event == "repaired" || e.event == "repair-failed")
                && udid.is_none_or(|u| e.udid == u)
                && bundle_id.is_none_or(|b| e.bundle_identifier == b)
        })
        .collect();
    let skip = events.len().saturating_sub(limit);
    events.into_iter().skip(skip).collect()
}

/// bundle id -> the labels heal learned, sorted (`repairs` output).
pub fn learned_labels() -> BTreeMap<String, Vec<String>> {
    learned().into_iter().map(|(app, services)| (app, services.into_keys().collect())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{ready, state_lock_blocking};

    /// Heal events encode with a stable shape and are read back from repairs.jsonl.
    #[test]
    fn repairs_log() {
        let _g = state_lock_blocking();
        ready();
        let udid = format!("HEAL-{}", uuid::Uuid::new_v4());
        let mut e = HealEvent::new("repaired", &udid, "dev.fastios.heal");
        e.label = Some("com.apple.assetsd".into());
        e.repair_ms = Some(120);
        e.saved_to_profile = Some(true);
        record(&e);
        record(&HealEvent::new("ignored", &udid, "dev.fastios.heal"));
        let back = repairs(Some(&udid), None, 100);
        assert_eq!(back.len(), 1, "only repaired and repair-failed events are listed");
        assert_eq!(back[0].label.as_deref(), Some("com.apple.assetsd"));
        assert_eq!(back[0].repair_ms, Some(120));
        let line = fios_core::json::to_string(&back[0]).unwrap();
        assert!(line.starts_with(r#"{"bundleIdentifier":"dev.fastios.heal","event":"repaired","label":"#));
        assert!(!line.contains("machService"));
    }

    /// The Swift repairs.jsonl reads back event for event, and re-encodes byte for byte.
    #[test]
    fn reads_swift_repairs_log() {
        let text = std::fs::read_to_string(crate::testutil::repo_file(
            "tests/golden/swift/state/app-support/repairs.jsonl",
        ))
        .unwrap();
        for line in text.lines() {
            let e: HealEvent = serde_json::from_str(line).unwrap();
            assert_eq!(fios_core::json::to_string(&e).unwrap(), line);
        }
    }

    /// Learning and forgetting go through learned.json, which the readers see.
    #[test]
    fn learn_and_forget() {
        let _g = state_lock_blocking();
        ready();
        let app = format!("dev.fastios.learn-{}", uuid::Uuid::new_v4());
        let service = |label: &str| LearnedService {
            label: label.into(),
            mach_service: format!("{label}.xpc"),
            evidence: "line".into(),
            learned_at: fios_host::clock::now(),
            udid: "U".into(),
        };
        learn(service("com.apple.assetsd"), &app).unwrap();
        learn(service("com.apple.contactsd"), &app).unwrap();
        assert_eq!(learned_labels()[&app], ["com.apple.assetsd", "com.apple.contactsd"]);
        forget(&app, Some("com.apple.assetsd")).unwrap();
        assert_eq!(learned_for(&app).keys().collect::<Vec<_>>(), ["com.apple.contactsd"]);
        forget(&app, None).unwrap();
        assert!(!learned().contains_key(&app));
        assert!(lock_path().exists());
    }
}
