//! Applies a profile to a simulator, or restores stock.
//!
//! A running simulator that only needs services turned off is changed in
//! place ([`crate::live_slimmer`]), with no restart; one that needs a
//! service turned back on is shut down, changed and booted again. A
//! shut-down simulator boots slim the next time anything boots it.

use std::collections::BTreeSet;

use fios_core::model::{SimDevice, SlimProfile};
use fios_core::{FiosError, catalog, never_disable};

use crate::disabled_store::{self, Change};
use crate::{Log, live_slimmer, simctl, state_store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlimResult {
    pub change: Change,
    pub booted: bool,
    /// Labels the booted simulator still does not report as disabled. Empty
    /// when verified, None when the simulator was left shut down.
    pub not_honoured: Option<Vec<String>>,
    /// The running simulator was made light in place, without a restart.
    pub live: bool,
}

/// Applies `profile` and records it in state.json. `boot` starts a
/// shut-down simulator afterwards.
pub async fn slim(
    device: &SimDevice,
    profile: &SlimProfile,
    boot: bool,
    log: Log<'_>,
) -> Result<SlimResult, FiosError> {
    let result = apply(device, &profile.disable_set(), boot, log).await?;
    state_store::record(&device.udid, profile)?;
    Ok(result)
}

/// Restores stock: removes every override fast-ios manages.
pub async fn restore(device: &SimDevice, boot: bool, log: Log<'_>) -> Result<SlimResult, FiosError> {
    // Forget it first: the helper makes a recorded simulator that boots
    // full light again, and this one is about to boot full on purpose.
    state_store::forget(&device.udid)?;
    apply(device, &BTreeSet::new(), boot, log).await
}

async fn apply(
    device: &SimDevice,
    disable: &BTreeSet<String>,
    boot: bool,
    log: Log<'_>,
) -> Result<SlimResult, FiosError> {
    let was_booted = device.is_booted();
    let pending = disabled_store::pending_change(&device.udid, disable)?;
    if was_booted
        && pending
        && let Some(result) = apply_live(device, disable, log).await?
    {
        return Ok(result);
    }
    if was_booted && pending {
        log(&format!("Restarting {} so the change takes effect…", device.name));
        simctl::shutdown_and_wait(&device.udid).await?;
    }
    // A booted device with nothing to change is left running.
    let change = if was_booted && !pending { Change::default() } else { disabled_store::apply(&device.udid, disable)? };
    if !change.is_empty() {
        log(&format!(
            "Wrote {} disables and {} re-enables to {}",
            change.disabled.len(),
            change.reenabled.len(),
            disabled_store::path(&device.udid).display()
        ));
    }
    if !was_booted && !boot {
        return Ok(SlimResult { change, booted: false, not_honoured: None, live: false });
    }
    if pending || !was_booted {
        log(&format!("Starting {}…", device.name));
        simctl::boot_and_wait(&device.udid).await?;
    }
    let mut missing = not_honoured(&device.udid, disable).await?;
    if !missing.is_empty() {
        // The store is an undocumented CoreSimulator detail. If this runtime
        // ignored it, take the supported route: launchctl disable, reboot.
        log(&format!(
            "Restarting {} once more: {} services were still on after the first start, so fast-ios turns them off another way…",
            device.name,
            missing.len()
        ));
        for label in &missing {
            simctl::launchctl_disable(&device.udid, label).await?;
        }
        simctl::shutdown_and_wait(&device.udid).await?;
        simctl::boot_and_wait(&device.udid).await?;
        missing = not_honoured(&device.udid, disable).await?;
    }
    Ok(SlimResult { change, booted: true, not_honoured: Some(missing), live: false })
}

/// Turns services off in the running simulator when that is all the change
/// needs. None: a service must come back on, launchd did not answer, or a
/// service would not turn off, so the caller restarts it.
pub async fn apply_live(
    device: &SimDevice,
    disable: &BTreeSet<String>,
    log: Log<'_>,
) -> Result<Option<SlimResult>, FiosError> {
    let Some(running) = simctl::live_disabled(&device.udid).await else { return Ok(None) };
    let safe = fios_core::disabled_store::safe_disable(disable, catalog::managed());
    if !running.iter().filter(|l| catalog::is_managed(l)).all(|l| safe.contains(l)) {
        return Ok(None);
    }
    let off: BTreeSet<String> = safe.difference(&running).cloned().collect();
    log(&format!("Turning {} services off in {} now, without restarting it…", off.len(), device.name));
    let r = live_slimmer::turn_off(&device.udid, &off).await;
    if !r.failed.is_empty() {
        log(&format!(
            "{} services would not turn off while it runs, so fast-ios restarts {} instead…",
            r.failed.len(),
            device.name
        ));
        return Ok(None);
    }
    let missing = simctl::live_disabled(&device.udid)
        .await
        .map(|now| safe.difference(&now).cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut disabled: Vec<String> = r.stopped.iter().chain(r.not_running.iter()).cloned().collect();
    disabled.sort();
    Ok(Some(SlimResult {
        change: Change { disabled, reenabled: Vec::new() },
        booted: true,
        not_honoured: Some(missing),
        live: true,
    }))
}

/// Labels of `disable` (protected ones aside) the booted simulator's
/// launchd does not report as disabled, sorted.
pub async fn not_honoured(udid: &str, disable: &BTreeSet<String>) -> Result<Vec<String>, FiosError> {
    let live = simctl::print_disabled(udid).await?;
    Ok(disable.iter().filter(|l| !never_disable::is_protected(l) && !live.contains(*l)).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeMac, device, fake_udid, ready, state_lock};
    use std::sync::{Arc, Mutex};

    fn collect() -> (Arc<Mutex<Vec<String>>>, impl Fn(&str) + Send + Sync) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let l = lines.clone();
        (lines, move |s: &str| l.lock().unwrap().push(s.to_string()))
    }

    #[tokio::test]
    async fn shut_down_simulator_gets_the_store_written() {
        let _g = state_lock().await;
        ready();
        let udid = fake_udid();
        let fake = FakeMac::new(|_| (0, String::new()));
        let profile = fios_core::profile::full(&[]);
        let (lines, log) = collect();
        let r = fake.run(slim(&device(&udid, "Shutdown"), &profile, false, &log)).await.unwrap();
        assert!(!r.booted);
        assert_eq!(r.not_honoured, None);
        assert_eq!(r.change.disabled.len(), profile.disable.len());
        assert!(fake.calls().is_empty(), "nothing runs for a shut-down simulator");
        assert!(
            lines.lock().unwrap()[0]
                .starts_with(&format!("Wrote {} disables and 0 re-enables to ", profile.disable.len()))
        );
        assert_eq!(state_store::load().devices[&udid].profile_name, "full");

        // Restoring forgets it and lifts every override.
        let r = fake.run(restore(&device(&udid, "Shutdown"), false, &|_| {})).await.unwrap();
        assert_eq!(r.change.reenabled.len(), profile.disable.len());
        assert!(!state_store::load().devices.contains_key(&udid));
        assert!(disabled_store::disabled_labels(&udid).is_empty());
        disabled_store::remove(&udid);
    }

    #[tokio::test]
    async fn running_simulator_is_slimmed_live() {
        let _g = state_lock().await;
        ready();
        let udid = fake_udid();
        let want: BTreeSet<String> = ["com.apple.assetsd", "com.apple.contactsd"].map(String::from).into();
        let turned = Arc::new(Mutex::new(BTreeSet::<String>::new()));
        let t = turned.clone();
        let fake = FakeMac::new(move |args| {
            if args.contains(&"print-disabled".to_string()) {
                let body: String = t.lock().unwrap().iter().map(|l| format!("\"{l}\" => disabled\n")).collect();
                (0, body)
            } else if args.contains(&"disable".to_string()) {
                t.lock().unwrap().insert(args.last().unwrap().trim_start_matches("system/").to_string());
                (0, String::new())
            } else {
                (0, String::new())
            }
        });
        let (lines, log) = collect();
        let r = fake.run(apply(&device(&udid, "Booted"), &want, false, &log)).await.unwrap();
        assert!(r.live && r.booted);
        assert_eq!(r.change.disabled, ["com.apple.assetsd", "com.apple.contactsd"]);
        assert_eq!(r.not_honoured, Some(vec![]));
        assert_eq!(lines.lock().unwrap()[0], "Turning 2 services off in Test iPhone now, without restarting it…");
        assert!(!fake.calls().iter().any(|c| c.contains(&"shutdown".to_string())));
    }

    #[tokio::test]
    async fn re_enabling_a_running_simulator_restarts_it() {
        let _g = state_lock().await;
        ready();
        let udid = fake_udid();
        disabled_store::apply(&udid, &["com.apple.assetsd".to_string()].into()).unwrap();
        let udid2 = udid.clone();
        let fake = FakeMac::new(move |args| {
            if args.contains(&"list".to_string()) {
                (0, format!(r#"{{"devices":{{"rt":[{{"udid":"{udid2}","name":"n","state":"Shutdown"}}]}}}}"#))
            } else if args.contains(&"print-disabled".to_string()) {
                (0, "\"com.apple.assetsd\" => disabled\n".into())
            } else {
                (0, String::new())
            }
        });
        let (lines, log) = collect();
        let r = fake.run(apply(&device(&udid, "Booted"), &BTreeSet::new(), false, &log)).await.unwrap();
        assert!(!r.live && r.booted);
        assert_eq!(r.change.reenabled, ["com.apple.assetsd"]);
        let lines = lines.lock().unwrap();
        assert_eq!(lines[0], "Restarting Test iPhone so the change takes effect…");
        assert_eq!(lines.last().unwrap(), "Starting Test iPhone…");
        assert!(fake.calls().iter().any(|c| c.contains(&"bootstatus".to_string())));
        disabled_store::remove(&udid);
    }
}
