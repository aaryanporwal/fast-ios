//! Freeing memory before a request is refused: free pool simulators are
//! shut down ([`crate::manager::trim_idle_with`]), leases whose TTL passed
//! or whose holder exited end (the store's reap), and Metro bundlers and
//! xcodebuild runs left behind by an agent that exited are stopped.
//!
//! A process counts as left behind only when its parent is gone (it was
//! re-parented to launchd, pid 1) and it has run for at least
//! [`stale_after`]. A Metro or xcodebuild started from a terminal or by a
//! running agent has a live parent and is never touched.

use fios_core::Date;
use fios_core::model::{AdmissionPolicy, MemoryStatus};
use fios_host::{clock, paths, process, shell, sys};

use crate::trim::Reason;

/// What kind of leftover process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Metro,
    Xcodebuild,
}

impl Kind {
    pub fn noun(self) -> &'static str {
        match self {
            Self::Metro => "Metro bundler",
            Self::Xcodebuild => "xcodebuild",
        }
    }
}

/// One process, as [`stale`] needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub name: String,
    /// Seconds since 1970.
    pub start_time: f64,
    /// Executable and arguments, one line.
    pub args: String,
}

/// Metro (React Native or Expo) or xcodebuild, by name and command line.
pub fn classify(name: &str, args: &str) -> Option<Kind> {
    if name == "xcodebuild" {
        return Some(Kind::Xcodebuild);
    }
    if !matches!(name, "node" | "bun") {
        return None;
    }
    let a = args.to_lowercase();
    let metro = a.contains("metro")
        || a.contains("react-native start")
        || a.contains("react-native/cli.js start")
        || (a.contains("expo") && a.contains(" start"));
    metro.then_some(Kind::Metro)
}

/// `FASTIOS_STALE_AFTER` in minutes, else 10.
pub fn stale_after() -> f64 {
    std::env::var("FASTIOS_STALE_AFTER").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(10.0) * 60.0
}

/// Leftover Metro and xcodebuild processes: parent gone, running for at
/// least `min_age` seconds. Oldest first.
pub fn stale(procs: &[Proc], now: Date, min_age: f64) -> Vec<(Proc, Kind)> {
    let now_s = now.timestamp_millis() as f64 / 1000.0;
    let mut out: Vec<(Proc, Kind)> = procs
        .iter()
        .filter(|p| p.ppid == 1 && now_s - p.start_time >= min_age)
        .filter_map(|p| classify(&p.name, &p.args).map(|k| (p.clone(), k)))
        .collect();
    out.sort_by(|a, b| a.0.start_time.total_cmp(&b.0.start_time));
    out
}

/// True when this process may act on the real Mac: not inside a test's
/// fake Mac or private state folder.
pub fn on_real_host() -> bool {
    !shell::is_faked() && !paths::state_dir_overridden()
}

/// `FASTIOS_RECLAIM_PROCESSES=0` turns stopping leftover processes off.
fn processes_enabled() -> bool {
    !matches!(std::env::var("FASTIOS_RECLAIM_PROCESSES").as_deref(), Ok("0" | "false" | "no" | "off"))
}

/// The process table, with command lines only for the names that matter.
fn table() -> Vec<Proc> {
    process::all()
        .into_iter()
        .filter(|e| e.ppid == 1 && matches!(e.name.as_str(), "node" | "bun" | "xcodebuild"))
        .filter_map(|e| {
            let info = process::read(e.pid)?;
            Some(Proc {
                pid: e.pid,
                ppid: e.ppid,
                name: e.name,
                start_time: info.start_time,
                args: process::arguments(e.pid).unwrap_or_default(),
            })
        })
        .collect()
}

/// Stops leftover Metro and xcodebuild processes (SIGTERM). One sentence
/// per process stopped.
pub fn stop_stale_processes(log: crate::Log<'_>) -> Vec<String> {
    if !on_real_host() || !processes_enabled() {
        return Vec::new();
    }
    let mut actions = Vec::new();
    for (p, kind) in stale(&table(), clock::now(), stale_after()) {
        let mb = process::footprint(p.pid).map(|b| b / 1_048_576).unwrap_or(0);
        if sys::kill(p.pid, libc_sigterm()) {
            let size = if mb > 0 { format!(", {mb} MB") } else { String::new() };
            let line = format!("stopped a leftover {} (pid {}{size}) whose agent had exited", kind.noun(), p.pid);
            log(&format!("Freeing memory: {line}."));
            actions.push(line);
        }
    }
    actions
}

const fn libc_sigterm() -> i32 {
    15
}

/// One pass: shut down free pool simulators while memory is short, then
/// stop leftover processes. One sentence per thing done.
pub async fn run(policy: &AdmissionPolicy, memory: &MemoryStatus, log: crate::Log<'_>) -> Vec<String> {
    let mut actions = Vec::new();
    let stopped = crate::manager::trim_idle_with(policy, Some(memory.clone()), log).await;
    let names = crate::manager::names_of(stopped.iter().map(|d| d.udid.as_str())).await;
    for d in &stopped {
        let name = names.get(&d.udid).cloned().unwrap_or_else(|| d.udid.clone());
        let why = match d.reason {
            Reason::Memory => "free, and memory is short",
            Reason::Idle => "nobody had used it for a while",
            Reason::OverSize => "more were kept warm than the pool size",
        };
        actions.push(format!("shut down idle simulator {name} ({why})"));
    }
    actions.extend(stop_idle_templates(log).await);
    actions.extend(stop_stale_processes(log));
    actions
}

/// Shuts down light templates left running: nobody leases a template, so a
/// running one only holds memory (new simulators are cloned from it shut
/// down anyway). One still being built is left alone.
pub async fn stop_idle_templates(log: crate::Log<'_>) -> Vec<String> {
    let Ok(devices) = fios_sim::simctl::list_devices().await else { return Vec::new() };
    let building: Vec<String> = crate::templates::list()
        .into_iter()
        .filter(|t| !t.ready && t.builder.as_ref().is_some_and(process::is_alive))
        .map(|t| t.udid)
        .collect();
    let leased = crate::store::read_only();
    let mut actions = Vec::new();
    for d in devices.iter().filter(|d| {
        d.is_booted()
            && d.name.starts_with(crate::templates::PREFIX)
            && !building.contains(&d.udid)
            && !leased.contains_key(&d.udid)
    }) {
        log(&format!("Freeing memory: shutting down light template {}, which nobody uses while it runs.", d.name));
        let _ = fios_sim::simctl::shutdown_and_wait(&d.udid).await;
        actions.push(format!("shut down the running light template {}", d.name));
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: i32, ppid: i32, name: &str, age: f64, args: &str) -> Proc {
        let now = clock::now().timestamp_millis() as f64 / 1000.0;
        Proc { pid, ppid, name: name.into(), start_time: now - age, args: args.into() }
    }

    #[test]
    fn metro_and_xcodebuild_are_recognised_by_command_line() {
        assert_eq!(classify("xcodebuild", "/usr/bin/xcodebuild test"), Some(Kind::Xcodebuild));
        assert_eq!(classify("node", "node /app/node_modules/.bin/react-native start"), Some(Kind::Metro));
        assert_eq!(classify("node", "node /app/node_modules/expo/bin/cli start --port 8081"), Some(Kind::Metro));
        assert_eq!(classify("node", "node /app/node_modules/metro/src/cli.js serve"), Some(Kind::Metro));
        assert_eq!(classify("node", "node server.js"), None);
        assert_eq!(classify("zsh", "zsh -c metro"), None);
    }

    #[test]
    fn only_orphans_older_than_the_limit_are_stale() {
        let procs = vec![
            p(10, 1, "xcodebuild", 3600.0, "xcodebuild build"),
            p(11, 500, "xcodebuild", 3600.0, "xcodebuild build"),
            p(12, 1, "node", 60.0, "node react-native start"),
            p(13, 1, "node", 7200.0, "node react-native start"),
            p(14, 1, "node", 7200.0, "node server.js"),
        ];
        let got: Vec<i32> = stale(&procs, clock::now(), 600.0).into_iter().map(|(p, _)| p.pid).collect();
        assert_eq!(got, vec![13, 10], "oldest first; a live parent, a young one and plain node stay");
    }

    #[test]
    fn nothing_is_stopped_inside_a_test() {
        crate::tests::ready();
        assert!(!on_real_host());
        assert!(stop_stale_processes(&|_| {}).is_empty());
    }
}
