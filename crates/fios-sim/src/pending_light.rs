//! Simulators that were running when `fast-ios on` ran. Their overrides can
//! only be written while they are stopped (a running launchd_sim keeps its
//! own copy), so the helper makes each one light as soon as it stops, before
//! it can start again. Kept in `pending-light.json` beside state.json.

use std::collections::BTreeSet;
use std::path::PathBuf;

use fios_core::FiosError;
use fios_core::model::{SimDevice, SlimProfile};

use crate::{disabled_store, state_store};

/// `<state folder>/pending-light.json`
pub fn path() -> PathBuf {
    fios_host::paths::state_file("pending-light.json")
}

/// The pending UDIDs; empty when there is no file.
pub fn load() -> BTreeSet<String> {
    fios_host::fsx::read_json::<Vec<String>>(&path()).map(|v| v.into_iter().collect()).unwrap_or_default()
}

fn save(set: &BTreeSet<String>) -> Result<(), FiosError> {
    if set.is_empty() {
        let _ = std::fs::remove_file(path());
        return Ok(());
    }
    let list: Vec<&String> = set.iter().collect();
    fios_host::fsx::write_atomic(&path(), fios_core::json::to_string(&list)?.as_bytes())
}

/// Adds UDIDs to the list.
pub fn add(udids: &[String]) -> Result<(), FiosError> {
    if udids.is_empty() {
        return Ok(());
    }
    let mut set = load();
    set.extend(udids.iter().cloned());
    save(&set)
}

/// Empties the list.
pub fn clear() {
    let _ = save(&BTreeSet::new());
}

/// One pass: every pending simulator that is stopped now gets `profile`;
/// one that no longer exists is forgotten. Returns the UDIDs made light.
pub fn apply_stopped(devices: &[SimDevice], profile: &SlimProfile, log: &dyn Fn(&str)) -> Vec<String> {
    let pending = load();
    if pending.is_empty() {
        return Vec::new();
    }
    let mut remaining = pending.clone();
    let mut made = Vec::new();
    for udid in &pending {
        let Some(d) = devices.iter().find(|d| &d.udid == udid) else {
            remaining.remove(udid);
            continue;
        };
        if d.state != "Shutdown" {
            continue;
        }
        let result = disabled_store::apply(udid, &profile.disable_set())
            .and_then(|change| state_store::record(udid, profile).map(|_| change));
        match result {
            Ok(change) => {
                remaining.remove(udid);
                made.push(udid.clone());
                log(&format!(
                    "{udid}: stopped, made light before its next start ({} services off)",
                    change.disabled.len()
                ));
            }
            Err(e) => log(&format!("{udid}: could not make it light: {e}")),
        }
    }
    let _ = save(&remaining);
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{device, ready, state_lock_blocking};

    /// A pending simulator becomes light once stopped; running ones wait; gone ones are forgotten.
    #[test]
    fn applies_when_stopped() {
        let _g = state_lock_blocking();
        ready();
        clear();
        let stopped = uuid::Uuid::new_v4().to_string().to_uppercase();
        let running = uuid::Uuid::new_v4().to_string().to_uppercase();
        let gone = uuid::Uuid::new_v4().to_string().to_uppercase();
        add(&[stopped.clone(), running.clone(), gone]).unwrap();
        let lines = std::sync::Mutex::new(Vec::new());
        let made = apply_stopped(
            &[device(&stopped, "Shutdown"), device(&running, "Booted")],
            &fios_core::profile::full(&[]),
            &|l| lines.lock().unwrap().push(l.to_string()),
        );
        assert_eq!(made, std::slice::from_ref(&stopped));
        assert_eq!(load(), [running].into());
        assert!(disabled_store::disabled_labels(&stopped).iter().any(|l| fios_core::catalog::is_slimmable(l)));
        assert!(state_store::load().devices.contains_key(&stopped));
        let expected = format!("{stopped}: stopped, made light before its next start (");
        assert!(lines.lock().unwrap()[0].starts_with(&expected));
        disabled_store::remove(&stopped);
        clear();
    }

    /// Clearing empties the list.
    #[test]
    fn clears() {
        let _g = state_lock_blocking();
        ready();
        add(&["A".into()]).unwrap();
        clear();
        assert!(load().is_empty());
        assert!(!path().exists());
    }
}
