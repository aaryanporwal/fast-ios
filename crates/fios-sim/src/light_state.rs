//! Whether a simulator is light, from its real state: a running simulator
//! asks its own launchd which services are disabled (a tool may have
//! slimmed it live, without fast-ios writing anything); a stopped one reads
//! the overrides it will boot with. `fast-ios`, `status` and `on` use this.

use fios_core::model::SimDevice;
use fios_core::{catalog, savings};

use crate::{disabled_store, measure, simctl, state_store};

pub use crate::simctl::live_disabled;

/// True when the simulator runs (or will boot) with catalog services off.
///
/// `count_still_light`: also count a running simulator that `off` made full
/// on disk but that runs light until its next start.
pub async fn is_light(device: &SimDevice, count_still_light: bool) -> bool {
    let live = if device.is_booted() { simctl::live_disabled(&device.udid).await } else { None };
    let off = live.unwrap_or_else(|| disabled_store::disabled_labels(&device.udid));
    if off.iter().any(|l| catalog::is_slimmable(l)) {
        return true;
    }
    // `off` enabled its services, but they start only at its next start.
    let state = state_store::load();
    let made_full = state.full_after_restart.as_ref().is_some_and(|m| m.contains_key(&device.udid));
    if !count_still_light || !device.is_booted() || !made_full {
        return false;
    }
    let age = measure::boot_age(std::slice::from_ref(&device.udid)).await.get(&device.udid).copied();
    savings::Observation::new(device, Default::default(), None, None, age, &state)
        .started_before_made_full(fios_host::clock::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeMac, device, fake_udid, ready, state_lock};

    #[tokio::test]
    async fn running_asks_launchd_stopped_reads_the_store() {
        let _g = state_lock().await;
        ready();
        let udid = fake_udid();
        let fake = FakeMac::new(|args| {
            if args.contains(&"print-disabled".to_string()) {
                (0, "\"com.apple.assetsd\" => disabled\n".into())
            } else {
                (0, String::new())
            }
        });
        assert!(fake.run(is_light(&device(&udid, "Booted"), true)).await);
        assert!(!fake.run(is_light(&device(&udid, "Shutdown"), true)).await);
        disabled_store::apply(&udid, &["com.apple.assetsd".to_string()].into()).unwrap();
        assert!(fake.run(is_light(&device(&udid, "Shutdown"), true)).await);
        disabled_store::remove(&udid);

        // Made full while running, start time unknown: still light.
        let full = FakeMac::new(|_| (0, String::new()));
        state_store::update(|s| {
            s.full_after_restart.get_or_insert_with(Default::default).insert(udid.clone(), fios_host::clock::now());
        })
        .unwrap();
        assert!(full.run(is_light(&device(&udid, "Booted"), true)).await);
        assert!(!full.run(is_light(&device(&udid, "Booted"), false)).await);
        state_store::update(|s| {
            s.full_after_restart = None;
        })
        .unwrap();
    }
}
