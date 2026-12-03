//! Makes a running simulator light without restarting it.
//!
//! For each service: `launchctl disable` (launchd_sim writes it to
//! disabled.plist itself, so the next start is light too), then `launchctl
//! bootout`, which stops the job now; a disabled job does not come back.
//! Apps and the home screen keep running. Measured on iPhone 18 Pro / iOS
//! 27.0 with the general set: full 9,919 MB and 221 processes, 2,974 MB and
//! 85 processes 60 s after turning 167 services off live, 2,665 MB and 78
//! processes after a light restart.

use std::collections::{BTreeMap, BTreeSet};

use fios_core::model::{SimDevice, SlimProfile};
use fios_core::{FiosError, catalog, never_disable};
use tokio::task::JoinSet;

use crate::{simctl, spawn_scoped, state_store};

/// How many services are turned off at once (one `simctl spawn` each).
pub const CONCURRENCY: usize = 8;

/// `launchctl bootout` exit status for a job that is not loaded ("No such process").
pub const NOT_LOADED: i32 = 3;

/// What [`turn_off`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveResult {
    /// Services that were running and are stopped now.
    pub stopped: Vec<String>,
    /// Disabled, but they were not running anyway.
    pub not_running: Vec<String>,
    /// Label -> what launchctl said, for services it could not turn off.
    pub failed: BTreeMap<String, String>,
}

impl LiveResult {
    pub fn turned_off(&self) -> usize {
        self.stopped.len() + self.not_running.len()
    }
}

/// Runs `launchctl <args>` inside a simulator: (status, stderr or else
/// stdout). (-1, …) when simctl could not be started.
pub async fn launchctl(udid: &str, args: &[String]) -> (i32, String) {
    let mut all = vec!["spawn".to_string(), udid.to_string(), "launchctl".to_string()];
    all.extend(args.iter().cloned());
    match simctl::simctl_unchecked(all).await {
        Ok(r) => (r.status, if r.stderr.is_empty() { r.text() } else { r.stderr }),
        Err(_) => (-1, "simctl could not be started".into()),
    }
}

enum Outcome {
    Stopped(String),
    NotRunning(String),
    Failed(String, String),
}

async fn turn_off_one(udid: String, label: String) -> Outcome {
    let target = format!("system/{label}");
    let (status, output) = launchctl(&udid, &["disable".into(), target.clone()]).await;
    if status != 0 {
        let why = if output.is_empty() { format!("exit {status}") } else { output };
        return Outcome::Failed(label, format!("launchctl disable: {why}"));
    }
    let (status, output) = launchctl(&udid, &["bootout".into(), target]).await;
    match status {
        0 => Outcome::Stopped(label),
        NOT_LOADED => Outcome::NotRunning(label),
        _ => {
            let why = if output.is_empty() { format!("exit {status}") } else { output };
            Outcome::Failed(label, format!("launchctl bootout: {why}"))
        }
    }
}

/// Turns `labels` off in the running simulator `udid`, [`CONCURRENCY`] at a
/// time (one `simctl spawn` per command: a shell inside the simulator cannot
/// start launchctl). Never-disable labels are skipped.
pub async fn turn_off(udid: &str, labels: &BTreeSet<String>) -> LiveResult {
    let mut set: JoinSet<Outcome> = JoinSet::new();
    let mut outcomes = Vec::new();
    for label in labels.iter().filter(|l| !never_disable::is_protected(l)) {
        if set.len() >= CONCURRENCY
            && let Some(done) = set.join_next().await
        {
            outcomes.push(crate::joined(done));
        }
        spawn_scoped(&mut set, turn_off_one(udid.to_string(), label.clone()));
    }
    while let Some(done) = set.join_next().await {
        outcomes.push(crate::joined(done));
    }
    let mut result = LiveResult::default();
    for o in outcomes {
        match o {
            Outcome::Stopped(l) => result.stopped.push(l),
            Outcome::NotRunning(l) => result.not_running.push(l),
            Outcome::Failed(l, why) => {
                result.failed.insert(l, why.trim().to_string());
            }
        }
    }
    result.stopped.sort();
    result.not_running.sort();
    result
}

/// Makes a running simulator light with `profile` now, and records it so
/// the helper heals it. Fails (and records nothing) when a service would not
/// turn off.
pub async fn make_light(device: &SimDevice, profile: &SlimProfile) -> Result<LiveResult, FiosError> {
    let already = simctl::live_disabled(&device.udid).await.unwrap_or_default();
    let wanted: BTreeSet<String> = profile.disable.iter().filter(|l| catalog::is_managed(l)).cloned().collect();
    let todo: BTreeSet<String> = wanted.difference(&already).cloned().collect();
    let result = turn_off(&device.udid, &todo).await;
    if let Some((label, why)) = result.failed.iter().next() {
        return Err(FiosError::simulator(format!(
            "{} of {} services could not be turned off in {} (first: {label}: {why}). Quit it and start it again: the helper makes it light when it stops.",
            result.failed.len(),
            wanted.len(),
            device.name
        )));
    }
    state_store::record(&device.udid, profile)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeMac, device, fake_udid, ready, state_lock};

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// The labels a fake saw for one launchctl verb.
    fn labels(fake: &FakeMac, verb: &str) -> BTreeSet<String> {
        fake.calls()
            .iter()
            .filter_map(|c| {
                let at = c.iter().position(|a| a == "launchctl")?;
                (c.get(at + 1)? == verb).then(|| c[at + 2].trim_start_matches("system/").to_string())
            })
            .collect()
    }

    fn launchctl_args(args: &[String]) -> Vec<String> {
        let at = args.iter().position(|a| a == "launchctl").map(|i| i + 1).unwrap_or(args.len());
        args[at..].to_vec()
    }

    /// Each service is disabled, then booted out; one that was not running still counts as off.
    #[tokio::test]
    async fn disables_then_boots_out() {
        let fake = FakeMac::new(|args| {
            let l = launchctl_args(args);
            if l == ["bootout", "system/com.apple.b"] { (3, String::new()) } else { (0, String::new()) }
        });
        let r = fake.run(turn_off("U", &set(&["com.apple.a", "com.apple.b"]))).await;
        assert_eq!(r.stopped, ["com.apple.a"]);
        assert_eq!(r.not_running, ["com.apple.b"]);
        assert!(r.failed.is_empty());
        assert_eq!(r.turned_off(), 2);
        assert_eq!(labels(&fake, "disable"), set(&["com.apple.a", "com.apple.b"]));
        assert_eq!(labels(&fake, "bootout"), set(&["com.apple.a", "com.apple.b"]));
    }

    /// A service whose disable fails is reported and never booted out.
    #[tokio::test]
    async fn disable_failure() {
        let fake = FakeMac::new(|args| {
            let l = launchctl_args(args);
            if l == ["disable", "system/com.apple.bad"] { (1, "denied\n".into()) } else { (0, String::new()) }
        });
        let r = fake.run(turn_off("U", &set(&["com.apple.bad", "com.apple.ok"]))).await;
        assert_eq!(r.failed.keys().cloned().collect::<Vec<_>>(), ["com.apple.bad"]);
        assert_eq!(r.failed["com.apple.bad"], "launchctl disable: denied");
        assert!(!labels(&fake, "bootout").contains("com.apple.bad"));
        assert_eq!(r.stopped, ["com.apple.ok"]);
    }

    /// Never-disable services are skipped even when asked for.
    #[tokio::test]
    async fn skips_protected() {
        let fake = FakeMac::new(|_| (0, String::new()));
        let r = fake.run(turn_off("U", &set(&["com.apple.SpringBoard", "com.apple.a"]))).await;
        assert_eq!(r.stopped, ["com.apple.a"]);
        assert!(!labels(&fake, "disable").contains("com.apple.SpringBoard"));
    }

    /// Many services run eight at a time and keep the task's device set.
    #[tokio::test]
    async fn fan_out_keeps_the_device_set() {
        let fake = FakeMac::new(|_| (0, String::new()));
        let many: BTreeSet<String> = (0..30).map(|i| format!("com.apple.l{i:02}")).collect();
        let r = fake.run(simctl::with_device_set(Some("/tmp/s".into()), turn_off("U", &many))).await;
        assert_eq!(r.stopped.len(), 30);
        assert!(fake.calls().iter().all(|c| c[1..3] == ["--set".to_string(), "/tmp/s".to_string()]));
    }

    /// makeLight turns off only what is not off yet, and records the simulator.
    #[tokio::test]
    async fn make_light_records() {
        let _g = state_lock().await;
        ready();
        let udid = fake_udid();
        let profile = fios_core::profile::full(&[]);
        let already_off = profile.disable[0].clone();
        let off = already_off.clone();
        let fake = FakeMac::new(move |args| {
            if args.contains(&"print-disabled".to_string()) {
                (0, format!("disabled services = {{\n\t\"{off}\" => disabled\n}}\n"))
            } else {
                (0, String::new())
            }
        });
        let r = fake.run(make_light(&device(&udid, "Booted"), &profile)).await.unwrap();
        assert_eq!(r.turned_off(), profile.disable.len() - 1);
        assert!(!labels(&fake, "disable").contains(&already_off));
        let rec = state_store::load().devices[&udid].clone();
        assert_eq!(rec.disabled, Some(profile.disable.clone()));
        state_store::forget(&udid).unwrap();
    }

    /// makeLight fails, and records nothing, when a service will not turn off.
    #[tokio::test]
    async fn make_light_failure() {
        let _g = state_lock().await;
        ready();
        let udid = fake_udid();
        let fake = FakeMac::new(|args| {
            if launchctl_args(args).first().map(String::as_str) == Some("disable") {
                (1, String::new())
            } else {
                (0, String::new())
            }
        });
        let e = fake.run(make_light(&device(&udid, "Booted"), &fios_core::profile::full(&[]))).await.unwrap_err();
        assert_eq!(e.code(), "simulator");
        assert!(e.to_string().contains("services could not be turned off in Test iPhone (first: "));
        assert!(e.to_string().contains(": launchctl disable: exit 1)"));
        assert!(!state_store::load().devices.contains_key(&udid));
    }
}
