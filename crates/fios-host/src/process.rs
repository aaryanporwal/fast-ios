//! The host's processes, read from the kernel: no `ps`, `pgrep` or `top`.

use std::collections::BTreeMap;

use fios_core::model::ProcessRef;

use crate::sys;
pub use crate::sys::ProcInfo;

/// pid, parent, name and start time; None when the process is gone.
pub fn read(pid: i32) -> Option<ProcInfo> {
    sys::proc_info(pid)
}

/// True when the process still runs and is the same process (same start
/// time, so a reused pid does not count).
pub fn is_alive(p: &ProcessRef) -> bool {
    read(p.pid).is_some_and(|i| (i.start_time - p.start_time).abs() < 1.0)
}

/// This process.
pub fn current() -> ProcessRef {
    let pid = sys::getpid();
    let info = read(pid);
    ProcessRef {
        pid,
        start_time: info.as_ref().map(|i| i.start_time).unwrap_or(0.0),
        name: info.map(|i| i.name).unwrap_or_else(|| "fast-ios".into()),
    }
}

/// A process by pid, or None when it is not running.
pub fn of(pid: i32) -> Option<ProcessRef> {
    read(pid).map(|i| ProcessRef { pid, start_time: i.start_time, name: i.name })
}

/// Wrappers that exit right after fast-ios does. An agent's tool call
/// usually runs `zsh -c 'fast-ios lease …'`; the shell exits at once, so the
/// owner is the first ancestor that is not one of these.
pub const TRANSIENT: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "tcsh",
    "csh",
    "-zsh",
    "-bash",
    "-fish",
    "env",
    "xcrun",
    "nohup",
    "timeout",
    "gtimeout",
    "script",
    "time",
    "caffeinate",
    "fast-ios",
];

/// The process whose exit should end a lease taken by this process.
pub fn owner_ancestor() -> Option<ProcessRef> {
    let mut pid = sys::getppid();
    for _ in 0..16 {
        let info = read(pid)?;
        if !TRANSIENT.contains(&info.name.as_str()) || info.ppid <= 1 {
            return Some(ProcessRef { pid, start_time: info.start_time, name: info.name });
        }
        pid = info.ppid;
    }
    of(sys::getppid())
}

/// One row of the process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub pid: i32,
    pub ppid: i32,
    pub name: String,
}

/// Every process: pid, parent pid, short name.
pub fn all() -> Vec<Entry> {
    sys::all_pids().into_iter().filter_map(|pid| read(pid).map(|i| Entry { pid, ppid: i.ppid, name: i.name })).collect()
}

/// The process's executable path, arguments and environment as one line.
pub fn arguments(pid: i32) -> Option<String> {
    sys::arguments(pid)
}

/// The process's executable, as a full path (proc_pidpath).
pub fn executable_path(pid: i32) -> Option<String> {
    sys::executable_path(pid)
}

/// phys_footprint in bytes.
pub fn footprint(pid: i32) -> Option<i64> {
    sys::footprint(pid)
}

/// launchd_sim pid of each booted simulator, keyed by upper-case UDID. Its
/// command line names `<device folder>/<UDID>/data/var/run/launchd_bootstrap.plist`.
pub fn simulator_roots(table: &[Entry]) -> BTreeMap<String, i32> {
    let mut roots = BTreeMap::new();
    for e in table.iter().filter(|e| e.name == "launchd_sim") {
        if let Some(udid) = arguments(e.pid).as_deref().and_then(udid_from_launchd_sim_args) {
            roots.insert(udid, e.pid);
        }
    }
    roots
}

/// The UDID in a launchd_sim command line, upper-cased.
pub fn udid_from_launchd_sim_args(args: &str) -> Option<String> {
    let at = args.find("/data/var/run/launchd_bootstrap")?;
    let before = &args[..at];
    let udid = &before[before.rfind('/')? + 1..];
    is_uuid(udid).then(|| udid.to_uppercase())
}

/// 8-4-4-4-12 hex digits.
pub fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Descendants of `root` (not including it), from a process table.
pub fn descendants(table: &[Entry], root: i32) -> Vec<i32> {
    let mut out = Vec::new();
    let mut frontier = vec![root];
    while let Some(p) = frontier.pop() {
        for e in table.iter().filter(|e| e.ppid == p) {
            out.push(e.pid);
            frontier.push(e.pid);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_alive() {
        let me = current();
        assert!(me.start_time > 0.0);
        assert!(is_alive(&me));
        let mut other = me.clone();
        other.start_time -= 100.0;
        assert!(!is_alive(&other));
    }

    #[test]
    fn table_lists_this_process() {
        let me = std::process::id() as i32;
        assert!(all().iter().any(|e| e.pid == me));
        assert!(footprint(me).unwrap_or(0) > 0);
        assert!(executable_path(me).is_some_and(|p| p.starts_with('/')));
    }

    #[test]
    fn udid_from_args() {
        let a = "/Library/launchd_sim /Users/u/Library/Developer/CoreSimulator/Devices/0a1b2c3d-1111-2222-3333-444455556666/data/var/run/launchd_bootstrap.plist";
        assert_eq!(udid_from_launchd_sim_args(a).unwrap(), "0A1B2C3D-1111-2222-3333-444455556666");
    }
}
