//! Why a new simulator cannot start right now, what is using the memory, and
//! what to do about it, in plain words. One source for the lease refusal,
//! `run`'s error and `doctor`, so they always agree.
//!
//! [`build`] is pure; `fios_sim::memory_advice::current` reads the devices,
//! their memory and the largest apps, then calls it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::model::{AdmissionPolicy, MemoryStatus, SimDevice, SimMeasurement};

/// One running simulator, as a memory refusal lists it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunningSimulator {
    pub udid: String,
    pub name: String,
    /// Memory of every process in the simulator, added up.
    #[serde(rename = "memoryMB")]
    pub memory_mb: i64,
    /// The lease owner when an agent holds it, else null.
    pub leased_by: Option<String>,
    /// True when fast-ios created it for the pool (`run`, `lease`).
    pub from_pool: bool,
    /// Bundle IDs of the non-Apple apps running on it. fast-ios sees which
    /// apps run, not which one is in front.
    pub apps_running: Vec<String>,
}

impl RunningSimulator {
    /// "- iPhone 17 Pro (UDID): 2104 MB, leased by runner[123], apps running: com.x."
    pub fn line(&self) -> String {
        let holder = match &self.leased_by {
            Some(owner) => format!("leased by {owner}"),
            None if self.from_pool => "free in the fast-ios pool".into(),
            None => "not from the fast-ios pool".into(),
        };
        let apps = if self.apps_running.is_empty() {
            String::new()
        } else {
            format!(", apps running: {}", self.apps_running.join(", "))
        };
        format!("- {} ({}): {} MB, {holder}{apps}.", self.name, self.udid, self.memory_mb)
    }
}

/// One app on the Mac, outside the simulators.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppMemory {
    pub name: String,
    #[serde(rename = "memoryMB")]
    pub memory_mb: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryAdvice {
    /// True when a new simulator may start now under the policy.
    pub can_start_new: bool,
    /// One sentence: why not (empty when it can start).
    pub why: String,
    /// What uses the most memory: running simulators first, then the largest apps.
    pub usage: Vec<String>,
    /// Running simulators in this device set, largest first.
    pub simulators: Vec<RunningSimulator>,
    /// The largest apps outside the simulators, largest first.
    pub largest_apps: Vec<AppMemory>,
    /// The next step, as one or two sentences with exact commands.
    pub next_step: String,
}

/// The rule `lease`, `run` and `doctor` share: (can start, why not).
pub fn judge(memory: &MemoryStatus, policy: &AdmissionPolicy, pending_boots: i64) -> (bool, String) {
    if policy.admits(memory, pending_boots) {
        return (true, String::new());
    }
    (false, sentence(memory, policy, pending_boots))
}

/// The reason in plain words.
pub fn sentence(m: &MemoryStatus, policy: &AdmissionPolicy, pending_boots: i64) -> String {
    if m.pressure == "critical" {
        return format!(
            "macOS reports memory pressure as critical ({} MB free), and fast-ios never starts a simulator then.",
            m.available_mb
        );
    }
    if !policy.pressure_ok(m) {
        return format!(
            "macOS reports memory pressure as {} ({} MB free), and fast-ios starts a new simulator only at normal pressure.",
            m.pressure, m.available_mb
        );
    }
    let need = policy.need_mb * (pending_boots + 1) + policy.reserve_mb;
    let pending = if pending_boots > 0 {
        format!(" for {} simulators starting at once", pending_boots + 1)
    } else {
        String::new()
    };
    format!(
        "Only {} MB is free; a new simulator needs {need} MB{pending} ({} MB for it, {} MB left for the rest of the Mac).",
        m.available_mb, policy.need_mb, policy.reserve_mb
    )
}

/// What [`build`] reads.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub pending_boots: i64,
    /// The simulators of the current device set.
    pub devices: Vec<SimDevice>,
    /// Their memory, by UDID.
    pub measured: BTreeMap<String, SimMeasurement>,
    /// Leased UDID -> owner.
    pub leased_by: BTreeMap<String, String>,
    /// UDIDs fast-ios created for the pool.
    pub pool: BTreeSet<String>,
    /// UDID -> non-Apple apps running on it.
    pub apps: BTreeMap<String, Vec<String>>,
    /// Simulators outside this device set: (count, MB).
    pub other_simulators: (usize, i64),
    /// The largest apps outside the simulators: (name, MB), largest first.
    pub largest_apps: Vec<(String, i64)>,
    /// The custom device set (`--set`), None for the default set.
    pub device_set: Option<String>,
}

/// Builds the advice from what was read.
pub fn build(memory: &MemoryStatus, policy: &AdmissionPolicy, input: &Inputs) -> MemoryAdvice {
    let (can, why) = judge(memory, policy, input.pending_boots);
    let mut running: Vec<RunningSimulator> = input
        .devices
        .iter()
        .filter(|d| d.is_booted())
        .map(|d| RunningSimulator {
            udid: d.udid.clone(),
            name: d.name.clone(),
            memory_mb: input.measured.get(&d.udid).map(|m| m.bytes).unwrap_or(0) / 1_048_576,
            leased_by: input.leased_by.get(&d.udid).cloned(),
            from_pool: input.pool.contains(&d.udid),
            apps_running: input.apps.get(&d.udid).cloned().unwrap_or_default(),
        })
        .collect();
    running.sort_by_key(|r| std::cmp::Reverse(r.memory_mb));

    let mut usage = Vec::new();
    if !running.is_empty() {
        let sees_apps = running.iter().any(|r| !r.apps_running.is_empty());
        usage.push(format!(
            "Running simulators, largest first{}:",
            if sees_apps { " (fast-ios sees which apps run, not which one is in front)" } else { "" }
        ));
        usage.extend(running.iter().take(4).map(RunningSimulator::line));
        if running.len() > 4 {
            usage.push(format!("- and {} more (`fast-ios status` lists them).", running.len() - 4));
        }
    }
    let (n, mb) = input.other_simulators;
    if n > 0 {
        let scope = if input.device_set.is_none() { "in other device sets" } else { "outside this device set (--set)" };
        usage.push(format!(
            "{n} more simulator{} {scope} use{} {}.",
            if n == 1 { "" } else { "s" },
            if n == 1 { "s" } else { "" },
            format_mb(mb)
        ));
    }
    let apps: Vec<AppMemory> =
        input.largest_apps.iter().take(3).map(|(name, mb)| AppMemory { name: name.clone(), memory_mb: *mb }).collect();
    if !apps.is_empty() {
        let list: Vec<String> = apps.iter().map(|a| format!("{} {}", a.name, format_mb(a.memory_mb))).collect();
        usage.push(format!("Largest apps: {}.", list.join(", ")));
    }

    // The choices, cheapest first: reuse, start anyway, free memory.
    let mut steps: Vec<String> = Vec::new();
    let free: Vec<&RunningSimulator> = running.iter().filter(|r| r.leased_by.is_none()).collect();
    if let Some(reuse) = free.first() {
        steps.push(format!(
            "Reuse a running simulator no agent leases with `--simulator <udid>` (check its apps first), such as {}: `fast-ios run --simulator {}`.",
            reuse.name, reuse.udid
        ));
    } else if !running.is_empty() {
        steps.push(
            "Every running simulator is leased by an agent; reuse one with `--simulator <udid>` only if that lease is yours."
                .into(),
        );
    }
    if memory.pressure == "warning" && policy.max_pressure != "warning" {
        steps.push(format!(
            "{} a new one anyway with `--max-pressure warning` (the Mac may slow down while it pages).",
            if steps.is_empty() { "Start" } else { "Or start" }
        ));
    }
    let set = input.device_set.as_deref().map(|s| format!(" --set '{s}'")).unwrap_or_default();
    if let Some(stop) = free.first() {
        steps.push(format!(
            "{} down a simulator you are not using, such as {}: `xcrun simctl{set} shutdown {}`.",
            if steps.is_empty() { "Shut" } else { "Or shut" },
            stop.name,
            stop.udid
        ));
    } else {
        steps.push(format!("{} a large app you are not using.", if steps.is_empty() { "Quit" } else { "Or quit" }));
    }
    MemoryAdvice { can_start_new: can, why, usage, simulators: running, largest_apps: apps, next_step: steps.join(" ") }
}

/// Bundle IDs from `launchctl list` inside a simulator
/// (`UIKitApplication:<bundle id>[…]`), Apple's left out, first seen first.
pub fn app_ids_from_launchctl_list(text: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some(at) = line.find("UIKitApplication:") else { continue };
        let rest = &line[at + "UIKitApplication:".len()..];
        let id: String = rest.chars().take_while(|c| *c != '[' && !c.is_whitespace()).collect();
        if id.is_empty() || id.starts_with("com.apple.") || seen.contains(&id) {
            continue;
        }
        seen.push(id);
    }
    seen
}

/// The app a process belongs to, by its executable path: the outermost
/// "X.app" folder ("Google Chrome" for its helpers), else the file name.
pub fn name_from_executable_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if let Some(app) = parts.iter().find(|p| p.ends_with(".app")) {
        return app[..app.len() - 4].to_string();
    }
    parts.last().map(|s| s.to_string()).unwrap_or_else(|| path.to_string())
}

/// "850 MB", "2.1 GB".
pub fn format_mb(mb: i64) -> String {
    if mb >= 1000 { format!("{:.1} GB", mb as f64 / 1024.0) } else { format!("{mb} MB") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> AdmissionPolicy {
        AdmissionPolicy { need_mb: 1500, reserve_mb: 2048, max_pressure: "normal".into() }
    }

    fn dev(udid: &str, name: &str) -> SimDevice {
        SimDevice {
            udid: udid.into(),
            name: name.into(),
            state: "Booted".into(),
            is_available: true,
            runtime_identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
            device_type_identifier: None,
        }
    }

    #[test]
    fn sentences() {
        let p = policy();
        let m = MemoryStatus { available_mb: 2000, total_mb: 16384, pressure: "normal".into() };
        assert_eq!(
            sentence(&m, &p, 1),
            "Only 2000 MB is free; a new simulator needs 5048 MB for 2 simulators starting at once (1500 MB for it, 2048 MB left for the rest of the Mac)."
        );
        let crit = MemoryStatus { pressure: "critical".into(), ..m.clone() };
        assert!(sentence(&crit, &p, 0).contains("never starts a simulator then"));
        let ok = MemoryStatus { available_mb: 9000, ..m };
        assert_eq!(judge(&ok, &p, 0), (true, String::new()));
    }

    #[test]
    fn advice_lists_simulators_and_steps() {
        let devices = vec![dev("A", "iPhone A"), dev("B", "iPhone B")];
        let mut measured = BTreeMap::new();
        measured.insert("A".to_string(), SimMeasurement { processes: 80, bytes: 1024 * 1_048_576 });
        measured.insert("B".to_string(), SimMeasurement { processes: 80, bytes: 2048 * 1_048_576 });
        let mut leased_by = BTreeMap::new();
        leased_by.insert("B".to_string(), "runner[1]".to_string());
        let m = MemoryStatus { available_mb: 1000, total_mb: 16384, pressure: "warning".into() };
        let input = Inputs {
            devices,
            measured,
            leased_by,
            other_simulators: (1, 1200),
            largest_apps: vec![("Xcode".into(), 3000)],
            ..Default::default()
        };
        let a = build(&m, &policy(), &input);
        assert!(!a.can_start_new);
        assert_eq!(a.simulators[0].udid, "B");
        assert_eq!(a.usage[1], "- iPhone B (B): 2048 MB, leased by runner[1].");
        assert_eq!(a.usage[2], "- iPhone A (A): 1024 MB, not from the fast-ios pool.");
        assert_eq!(a.usage[3], "1 more simulator in other device sets uses 1.2 GB.");
        assert_eq!(a.usage[4], "Largest apps: Xcode 2.9 GB.");
        assert!(a.next_step.starts_with("Reuse a running simulator no agent leases"));
        assert!(a.next_step.contains("Or start a new one anyway with `--max-pressure warning`"));
        assert!(
            a.next_step
                .ends_with("Or shut down a simulator you are not using, such as iPhone A: `xcrun simctl shutdown A`.")
        );
        let json = crate::json::to_string(&a.simulators[1]).unwrap();
        assert!(json.contains(r#""leasedBy":null"#) && json.contains(r#""memoryMB":1024"#));
    }

    #[test]
    fn app_ids_and_names() {
        let text = "PID\tStatus\tLabel\n12\t0\tUIKitApplication:com.acme.app[ab12][rb-legacy]\n-\t0\tUIKitApplication:com.apple.Preferences[1]\n13\t0\tUIKitApplication:com.acme.app[cd]\n";
        assert_eq!(app_ids_from_launchctl_list(text), ["com.acme.app"]);
        assert_eq!(
            name_from_executable_path(
                "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper.app/Contents/MacOS/Helper"
            ),
            "Google Chrome"
        );
        assert_eq!(name_from_executable_path("/usr/libexec/thing"), "thing");
        assert_eq!(format_mb(999), "999 MB");
    }
}
