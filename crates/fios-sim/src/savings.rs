//! The IO side of [`fios_core::savings`]: `stock-baselines.json` beside
//! state.json, and observations of running simulators. The rules (what is
//! really full, what a simulator saves) are re-exported from core.

pub use fios_core::savings::*;

use std::collections::BTreeMap;
use std::path::PathBuf;

use fios_core::FiosError;
use fios_core::model::{SimDevice, SimMeasurement};

use crate::{disabled_store, measure, simctl, state_store};

/// `<state folder>/stock-baselines.json`
pub fn path() -> PathBuf {
    fios_host::paths::state_file("stock-baselines.json")
}

/// The store; empty when the file is missing, unreadable or older than
/// version 2.
pub fn load() -> BaselineStore {
    std::fs::read(path()).map(|b| BaselineStore::from_json(&b)).unwrap_or_default()
}

/// Writes the store (pretty, sorted keys, atomic).
pub fn save(store: &BaselineStore) -> Result<(), FiosError> {
    fios_host::fsx::write_json_pretty(&path(), store)
}

/// An observation of each running simulator in `running`, by UDID: its
/// overrides on disk, what its launchd reports, `measured` (from
/// [`measure::many`]) and its boot age.
pub async fn observe(
    running: &[SimDevice],
    measured: &BTreeMap<String, SimMeasurement>,
) -> BTreeMap<String, Observation> {
    observe_with(running, measured, true).await
}

/// [`observe`]; `live: false` skips asking each simulator's launchd and
/// reads only its overrides on disk, so it runs no process.
pub async fn observe_with(
    running: &[SimDevice],
    measured: &BTreeMap<String, SimMeasurement>,
    live: bool,
) -> BTreeMap<String, Observation> {
    let udids: Vec<String> = running.iter().map(|d| d.udid.clone()).collect();
    let ages = measure::boot_age(&udids).await;
    let state = state_store::load();
    let mut out = BTreeMap::new();
    for d in running {
        let live = if live && d.is_booted() { simctl::live_disabled(&d.udid).await } else { None };
        let o = Observation::new(
            d,
            disabled_store::disabled_labels(&d.udid),
            live,
            measured.get(&d.udid).cloned(),
            ages.get(&d.udid).copied(),
            &state,
        );
        out.insert(d.udid.clone(), o);
    }
    out
}

/// Records every really-full observation in the store on disk and saves it
/// when something changed. Returns the store, for [`saving_for`].
pub fn record<'a>(observations: impl IntoIterator<Item = &'a Observation>) -> BaselineStore {
    let mut store = load();
    let list: Vec<Observation> = observations.into_iter().cloned().collect();
    if store.record(&list, fios_host::clock::now())
        && let Err(e) = save(&store)
    {
        tracing::warn!("could not save {}: {e}", path().display());
    }
    store
}

/// What every running simulator in the current device set uses now and
/// what fast-ios saves: light simulators against full ones, and the
/// simulators that `lanes` (each running lane's simulator UDID and app pid)
/// spare. Records really-full simulators on the way, as [`record`] does.
/// `live: false` reads light state from disk only (no process), for output
/// that adds the figure to another command's result.
pub async fn summary(lanes: &[(String, i32)], live: bool) -> Result<Summary, FiosError> {
    let running: Vec<SimDevice> =
        simctl::list_devices().await?.into_iter().filter(|d| d.is_available && d.is_booted()).collect();
    let udids: Vec<String> = running.iter().map(|d| d.udid.clone()).collect();
    let measured = measure::many(&udids).await;
    let observations = observe_with(&running, &measured, live).await;
    let store = record(observations.values());
    let now = fios_host::clock::now();
    let each: Vec<Saving> = observations.values().filter_map(|o| saving_for(o, &store, now)).collect();
    Ok(summarize_measured(&udids, &measured, total(&each), lanes))
}

/// [`summarize`] from measurements: `udids` are the running simulators.
pub fn summarize_measured(
    udids: &[String],
    measured: &BTreeMap<String, SimMeasurement>,
    light: Option<Total>,
    lanes: &[(String, i32)],
) -> Summary {
    let mut hosts: BTreeMap<String, LaneHost> = BTreeMap::new();
    for (udid, pid) in lanes.iter().filter(|(u, _)| udids.contains(u)) {
        let h = hosts.entry(udid.clone()).or_insert_with(|| LaneHost {
            udid: udid.clone(),
            lanes: 0,
            lane_bytes: 0,
            simulator_bytes: measured.get(udid).map(|m| m.bytes),
        });
        h.lanes += 1;
        h.lane_bytes += fios_host::process::footprint(*pid).unwrap_or(0);
    }
    let bytes: Vec<Option<i64>> = udids.iter().map(|u| measured.get(u).map(|m| m.bytes)).collect();
    let hosts: Vec<LaneHost> = hosts.into_values().collect();
    summarize(&bytes, light, &hosts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{ready, state_lock_blocking};

    #[test]
    fn save_and_load() {
        let _g = state_lock_blocking();
        ready();
        let _ = std::fs::remove_file(path());
        assert_eq!(load(), BaselineStore::default());
        let mut store = BaselineStore::default();
        store.entries.insert(
            "U".into(),
            BaselineEntry {
                bytes: 5,
                processes: 2,
                runtime: "rt".into(),
                device_type: None,
                measured_at: fios_host::clock::now(),
            },
        );
        save(&store).unwrap();
        let text = std::fs::read_to_string(path()).unwrap();
        assert!(text.contains("\"version\" : 2"), "{text}");
        assert_eq!(load().entries["U"].bytes, 5);
        // An older file (no version) reads as empty.
        std::fs::write(path(), r#"{"entries":{}}"#).unwrap();
        assert!(load().entries.is_empty());
        let _ = std::fs::remove_file(path());
    }
}
