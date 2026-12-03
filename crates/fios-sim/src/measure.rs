//! Memory of booted simulators: every process under each one's launchd_sim.
//!
//! Read from the kernel through `fios_host::process` (the process table,
//! each process's phys_footprint, its start time): no `ps`, `pgrep`, `top`
//! or `footprint` subprocess, so it is cheap enough to poll.

use std::collections::{BTreeMap, BTreeSet};

use fios_core::FiosError;
use fios_core::model::SimMeasurement;
use fios_host::process::{self, Entry};

/// One process of a simulator.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SimProcess {
    pub pid: i32,
    pub name: String,
    /// phys_footprint, bytes.
    pub bytes: i64,
}

/// `root` and everything under it, from a process table.
pub fn tree(table: &[Entry], root: i32) -> BTreeSet<i32> {
    let mut all: BTreeSet<i32> = process::descendants(table, root).into_iter().collect();
    all.insert(root);
    all
}

/// The launchd_sim pid of a booted simulator.
pub fn launchd_pid(udid: &str) -> Option<i32> {
    process::simulator_roots(&process::all()).get(&udid.to_uppercase()).copied()
}

/// Each booted simulator's process count and summed phys_footprint, keyed
/// by the UDID as given. Simulators that are not running are left out.
pub async fn many(udids: &[String]) -> BTreeMap<String, SimMeasurement> {
    if udids.is_empty() {
        return BTreeMap::new();
    }
    let table = process::all();
    let roots = process::simulator_roots(&table);
    udids
        .iter()
        .filter_map(|udid| {
            let root = *roots.get(&udid.to_uppercase())?;
            let pids = tree(&table, root);
            let bytes = pids.iter().map(|p| process::footprint(*p).unwrap_or(0)).sum();
            Some((udid.clone(), SimMeasurement { processes: pids.len(), bytes }))
        })
        .collect()
}

/// Every process of a booted simulator with its phys_footprint, largest first.
pub async fn detailed(udid: &str) -> Result<Vec<SimProcess>, FiosError> {
    let table = process::all();
    let Some(root) = process::simulator_roots(&table).get(&udid.to_uppercase()).copied() else {
        return Err(FiosError::simulator(format!(
            "Simulator {udid} is not booted. Boot it with `xcrun simctl boot {udid}` (only one you created), then measure."
        )));
    };
    let names: BTreeMap<i32, &str> = table.iter().map(|e| (e.pid, e.name.as_str())).collect();
    let mut out: Vec<SimProcess> = tree(&table, root)
        .into_iter()
        .map(|pid| {
            // The table's name is cut at 16 characters; the executable path is not.
            let name = process::executable_path(pid)
                .and_then(|p| p.rsplit('/').next().map(String::from))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| names.get(&pid).copied().unwrap_or("?").to_string());
            SimProcess { pid, name, bytes: process::footprint(pid).unwrap_or(0) }
        })
        .collect();
    out.sort_by_key(|p| std::cmp::Reverse(p.bytes));
    Ok(out)
}

/// Seconds since each booted simulator's launchd_sim started. Memory keeps
/// rising for a few minutes after boot, so callers use this to say when a
/// figure has not settled yet.
pub async fn boot_age(udids: &[String]) -> BTreeMap<String, f64> {
    if udids.is_empty() {
        return BTreeMap::new();
    }
    let roots = process::simulator_roots(&process::all());
    let now = fios_host::clock::now().timestamp_millis() as f64 / 1000.0;
    udids
        .iter()
        .filter_map(|udid| {
            let pid = *roots.get(&udid.to_uppercase())?;
            let started = process::read(pid)?.start_time;
            Some((udid.clone(), (now - started).max(0.0)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(pid: i32, ppid: i32) -> Entry {
        Entry { pid, ppid, name: format!("p{pid}") }
    }

    #[test]
    fn tree_includes_the_root() {
        let table = vec![e(1, 0), e(10, 1), e(11, 10), e(12, 11), e(20, 1)];
        assert_eq!(tree(&table, 10), [10, 11, 12].into());
    }

    #[tokio::test]
    async fn nothing_booted_measures_nothing() {
        let udid = "FASTIOS-TEST-NOT-BOOTED".to_string();
        assert!(many(std::slice::from_ref(&udid)).await.is_empty());
        assert!(boot_age(std::slice::from_ref(&udid)).await.is_empty());
        let e = detailed(&udid).await.unwrap_err();
        assert_eq!(e.code(), "simulator");
        assert!(e.to_string().ends_with("(only one you created), then measure."));
    }
}
