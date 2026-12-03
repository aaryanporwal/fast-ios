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
    let udids: Vec<String> = running.iter().map(|d| d.udid.clone()).collect();
    let ages = measure::boot_age(&udids).await;
    let state = state_store::load();
    let mut out = BTreeMap::new();
    for d in running {
        let live = if d.is_booted() { simctl::live_disabled(&d.udid).await } else { None };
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
