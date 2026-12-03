//! The IO side of [`fios_core::memory_advice`]: reads the simulators, their
//! memory, the apps running in them and the largest apps on the Mac, then
//! builds the advice. The pure parts are re-exported from core.

pub use fios_core::memory_advice::*;

use std::collections::{BTreeMap, BTreeSet};

use fios_core::model::{AdmissionPolicy, LeaseState, MemoryStatus};
use fios_host::process;
use tokio::task::JoinSet;

use crate::{measure, simctl, spawn_scoped};

/// The advice now. `leases` is the lease table as read by the caller (the
/// lease store lives above this crate); a lease whose owner exited is
/// dropped before it counts.
pub async fn current(
    policy: &AdmissionPolicy,
    pending_boots: i64,
    memory: &MemoryStatus,
    with_apps: bool,
    mut leases: LeaseState,
) -> MemoryAdvice {
    let devices: Vec<_> =
        simctl::list_devices().await.unwrap_or_default().into_iter().filter(|d| d.is_available).collect();
    let booted: Vec<String> = devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
    let measured = measure::many(&booted).await;
    let apps = if with_apps { running_apps(&booted).await } else { BTreeMap::new() };
    let known: BTreeSet<String> = devices.iter().map(|d| d.udid.to_uppercase()).collect();
    let other_simulators = other_simulators(&known).await;
    leases.reap(fios_host::clock::now(), process::is_alive);
    let inputs = Inputs {
        pending_boots,
        devices,
        measured,
        leased_by: leases.leases.iter().map(|(k, l)| (k.clone(), l.owner.clone())).collect(),
        pool: leases.pool.values().filter(|d| !d.adopted).map(|d| d.udid.clone()).collect(),
        apps,
        other_simulators,
        largest_apps: largest_apps(3),
        device_set: simctl::device_set(),
    };
    build(memory, policy, &inputs)
}

/// UDID -> the non-Apple apps running in it (`launchctl list` inside each).
pub async fn running_apps(udids: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut set = JoinSet::new();
    for udid in udids {
        let udid = udid.clone();
        spawn_scoped(&mut set, async move {
            let text = simctl::simctl_unchecked(["spawn", udid.as_str(), "launchctl", "list"])
                .await
                .map(|r| r.text())
                .unwrap_or_default();
            (udid, app_ids_from_launchctl_list(&text))
        });
    }
    let mut out = BTreeMap::new();
    while let Some(done) = set.join_next().await {
        let (udid, ids) = crate::joined(done);
        out.insert(udid, ids);
    }
    out
}

/// The `limit` largest apps outside the simulators, by summed footprint of
/// their processes: (name, MB), largest first, 200 MB or more only.
pub fn largest_apps(limit: usize) -> Vec<(String, i64)> {
    let table = process::all();
    let roots: BTreeSet<i32> = process::simulator_roots(&table).into_values().collect();
    let parent: BTreeMap<i32, i32> = table.iter().map(|e| (e.pid, e.ppid)).collect();
    // Every descendant of a launchd_sim belongs to a simulator.
    let in_simulator = |pid: i32| {
        let mut p = pid;
        for _ in 0..32 {
            if roots.contains(&p) {
                return true;
            }
            match parent.get(&p) {
                Some(&next) if next > 1 && next != p => p = next,
                _ => return false,
            }
        }
        false
    };
    let mut by_name: BTreeMap<String, i64> = BTreeMap::new();
    for e in table.iter().filter(|e| e.pid > 1 && !in_simulator(e.pid) && e.name != "launchd_sim") {
        let Some(bytes) = process::footprint(e.pid) else { continue };
        let name =
            process::executable_path(e.pid).map(|p| name_from_executable_path(&p)).unwrap_or_else(|| e.name.clone());
        *by_name.entry(name).or_default() += bytes;
    }
    let mut sorted: Vec<(String, i64)> = by_name.into_iter().collect();
    sorted.sort_by_key(|(_, b)| std::cmp::Reverse(*b));
    sorted.into_iter().take(limit).map(|(n, b)| (n, b / 1_048_576)).filter(|(_, mb)| *mb >= 200).collect()
}

/// Simulators running outside the current device set (`known` holds the
/// set's UDIDs, uppercased): count and MB.
pub async fn other_simulators(known: &BTreeSet<String>) -> (usize, i64) {
    let roots: Vec<String> =
        process::simulator_roots(&process::all()).into_keys().filter(|u| !known.contains(&u.to_uppercase())).collect();
    if roots.is_empty() {
        return (0, 0);
    }
    let m = measure::many(&roots).await;
    (roots.len(), m.values().map(|v| v.bytes).sum::<i64>() / 1_048_576)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::FakeMac;

    #[tokio::test]
    async fn running_apps_reads_each_simulator() {
        let fake = FakeMac::new(|args| {
            if args.contains(&"list".to_string()) && args.contains(&"launchctl".to_string()) {
                (0, "PID\tStatus\tLabel\n12\t0\tUIKitApplication:com.example.app[1a2b][rb-legacy]\n".into())
            } else {
                (0, String::new())
            }
        });
        let apps = fake.run(running_apps(&["A".into(), "B".into()])).await;
        assert_eq!(apps.len(), 2);
        assert_eq!(apps["A"], apps["B"]);
    }

    #[tokio::test]
    async fn nothing_else_running() {
        // On a machine with no simulators, nothing is outside the set.
        let known = BTreeSet::new();
        let (count, _) = other_simulators(&known).await;
        assert_eq!(count, process::simulator_roots(&process::all()).len());
    }
}
