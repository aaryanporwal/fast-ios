//! `state.json`: what fast-ios applied to each simulator, so the menu bar app
//! can show the profile, and the profile the helper applies to new
//! simulators. In the state folder (`FASTIOS_STATE_DIR` moves it).
//!
//! Written as sorted, pretty JSON; updates hold `state.lock` so parallel
//! fast-ios processes do not lose each other's records.

use std::path::PathBuf;

use fios_core::FiosError;
use fios_core::model::{DeviceRecord, FastIosState, SlimProfile};
use fios_host::{fsx, paths};

/// `<state folder>/state.json`
pub fn path() -> PathBuf {
    paths::state_file("state.json")
}

fn lock_path() -> PathBuf {
    paths::state_file("state.lock")
}

/// The state; empty when the file is missing or unreadable.
pub fn load() -> FastIosState {
    fsx::read_json(&path()).unwrap_or_default()
}

/// Changes the state under the lock and writes it back.
pub fn update<T>(change: impl FnOnce(&mut FastIosState) -> T) -> Result<T, FiosError> {
    fsx::with_lock(&lock_path(), || {
        let mut state = load();
        let out = change(&mut state);
        fsx::write_json_pretty(&path(), &state)?;
        Ok(out)
    })
}

/// Records that `profile` was applied to a simulator.
pub fn record(udid: &str, profile: &SlimProfile) -> Result<(), FiosError> {
    let rec = DeviceRecord {
        profile_name: profile.name.clone(),
        app_path: profile.app_path.clone(),
        disabled_count: profile.disable.len(),
        updated_at: fios_host::clock::now(),
        disabled: Some(profile.disable.clone()),
    };
    update(|s| {
        s.devices.insert(udid.to_string(), rec);
    })
}

/// Forgets a simulator.
pub fn forget(udid: &str) -> Result<(), FiosError> {
    update(|s| {
        s.devices.remove(udid);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{ready, state_lock_blocking};
    use fios_core::profile::{self, AppFacts};
    use std::collections::BTreeMap;

    /// record then load returns the profile applied to each simulator.
    #[test]
    fn record_round_trip() {
        let _g = state_lock_blocking();
        ready();
        let udid = uuid::Uuid::new_v4().to_string();
        let p = profile::full(&["com.apple.healthd".into()]);
        record(&udid, &p).unwrap();
        let rec = load().devices[&udid].clone();
        assert_eq!(rec.profile_name, "full");
        assert_eq!(rec.disabled_count, p.disable.len());
        assert_eq!(rec.disabled.as_ref(), Some(&p.disable));
        assert!((fios_host::clock::now() - rec.updated_at).num_seconds().abs() < 60);
    }

    /// The default profile survives a save and load unchanged.
    #[test]
    fn default_profile_round_trip() {
        let _g = state_lock_blocking();
        ready();
        let facts = AppFacts {
            app_path: "/tmp/P.app".into(),
            bundle_identifier: Some("dev.fastios.p".into()),
            info_plist_keys: ["NSPhotoLibraryUsageDescription".to_string()].into(),
            background_modes: ["remote-notification".to_string()].into(),
            ..Default::default()
        };
        let p = profile::derive(&facts, &[], false, &BTreeMap::new()).0;
        update(|s| s.default_profile = Some(p.clone())).unwrap();
        assert_eq!(load().default_profile, Some(p));
    }

    /// update keeps records it did not change.
    #[test]
    fn update_preserves_others() {
        let _g = state_lock_blocking();
        ready();
        let a = uuid::Uuid::new_v4().to_string();
        let b = uuid::Uuid::new_v4().to_string();
        record(&a, &profile::full(&[])).unwrap();
        record(&b, &profile::full(&[])).unwrap();
        forget(&a).unwrap();
        let s = load();
        assert!(!s.devices.contains_key(&a));
        assert!(s.devices.contains_key(&b));
    }

    /// A corrupt state file loads as empty state instead of crashing.
    #[test]
    fn corrupt_file() {
        let _g = state_lock_blocking();
        ready();
        let saved = std::fs::read(path()).ok();
        std::fs::create_dir_all(path().parent().unwrap()).unwrap();
        std::fs::write(path(), b"{not json").unwrap();
        let s = load();
        assert!(s.devices.is_empty());
        assert!(s.default_profile.is_none());
        if let Some(saved) = saved {
            std::fs::write(path(), saved).unwrap();
        }
    }

    #[test]
    fn written_pretty_and_sorted() {
        let _g = state_lock_blocking();
        ready();
        let udid = format!("0000-{}", uuid::Uuid::new_v4());
        record(&udid, &profile::full(&[])).unwrap();
        let text = std::fs::read_to_string(path()).unwrap();
        assert!(text.starts_with("{\n  \"de"));
        assert!(text.contains("\"disabledCount\" : "));
    }
}
