//! `fast-ios doctor`: checks the Mac for what fast-ios needs, with a fix
//! line for each problem. Read-only.

use fios_core::model::{AdmissionPolicy, LeaseState, MemoryStatus};
use fios_core::{SCHEMA_VERSION, memory_advice};
use fios_host::shell::{self, Cmd};
use serde::{Deserialize, Serialize};

use crate::auto_mode::{self, AutoModeConfig, LaunchctlRunner, SystemLaunchctl};

/// One check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct DoctorCheck {
    pub id: String,
    /// "ok", "warn" or "fail".
    pub status: String,
    pub summary: String,
    /// What to do about it; null when the check passed.
    pub fix: Option<String>,
}

impl DoctorCheck {
    fn new(id: &str, status: &str, summary: impl Into<String>, fix: Option<String>) -> Self {
        Self { id: id.into(), status: status.into(), summary: summary.into(), fix }
    }
    fn ok(id: &str, summary: impl Into<String>) -> Self {
        Self::new(id, "ok", summary, None)
    }
}

/// `doctor --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DoctorOutput {
    pub schema_version: i64,
    /// False when any check failed (warnings do not count).
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
    /// True when a new simulator could start now (the rule `lease` uses).
    pub can_start_simulator: bool,
}

/// Every check. `switch_config`: also report whether `fast-ios on` is on
/// (the CLI passes its own; the MCP tool leaves it out).
pub async fn run(switch_config: Option<&AutoModeConfig>) -> DoctorOutput {
    run_with(switch_config, &SystemLaunchctl).await
}

/// [`run`] with a chosen launchctl for the switch check.
pub async fn run_with(switch_config: Option<&AutoModeConfig>, launchctl: &dyn LaunchctlRunner) -> DoctorOutput {
    let (xcode, runtimes, simslim) = tokio::join!(xcode_check(), runtime_check(), simslim_check());
    let memory = memory_check().await;
    let can_start = memory.status == "ok";
    let mut checks = vec![xcode, runtimes, memory, disk_check(), state_check()];
    checks.extend(simslim);
    if let Some(config) = switch_config {
        checks.push(switch_check(config, launchctl).await);
    }
    DoctorOutput {
        schema_version: SCHEMA_VERSION,
        ok: !checks.iter().any(|c| c.status == "fail"),
        checks,
        can_start_simulator: can_start,
    }
}

pub async fn xcode_check() -> DoctorCheck {
    let path = shell::run(Cmd::new("/usr/bin/xcode-select").arg("-p")).await;
    let version = shell::xcrun(["xcodebuild", "-version"]).await;
    let (Ok(path), Ok(version)) = (path, version) else {
        return DoctorCheck::new(
            "xcode",
            "fail",
            "Xcode is not installed or not selected.",
            Some("Install Xcode from the App Store, then run `sudo xcode-select -s /Applications/Xcode.app`.".into()),
        );
    };
    let dir = path.text().trim().to_string();
    let v = version.text().split('\n').filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    if dir.ends_with("CommandLineTools") {
        return DoctorCheck::new(
            "xcode",
            "fail",
            format!("Only the Command Line Tools are selected ({dir}); simctl needs Xcode."),
            Some("Run `sudo xcode-select -s /Applications/Xcode.app`.".into()),
        );
    }
    DoctorCheck::ok("xcode", format!("{v} at {dir}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Runtime {
    name: String,
    version: String,
    is_available: bool,
    platform: Option<String>,
}

#[derive(Deserialize)]
struct Runtimes {
    runtimes: Vec<Runtime>,
}

/// `a` compared with `b` as dotted numbers ("18.10" > "18.5").
fn compare_numeric(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect() };
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p.cmp(&q);
        }
    }
    std::cmp::Ordering::Equal
}

pub async fn runtime_check() -> DoctorCheck {
    let list = shell::xcrun(["simctl", "list", "runtimes", "-j"])
        .await
        .ok()
        .and_then(|r| serde_json::from_slice::<Runtimes>(&r.stdout).ok());
    let Some(list) = list else {
        return DoctorCheck::new(
            "runtimes",
            "fail",
            "`xcrun simctl list runtimes` failed.",
            Some("Open Xcode once to finish installing its components, then rerun `fast-ios doctor`.".into()),
        );
    };
    runtime_check_from(&list.runtimes)
}

fn runtime_check_from(runtimes: &[Runtime]) -> DoctorCheck {
    let ios: Vec<&Runtime> =
        runtimes.iter().filter(|r| r.is_available && r.platform.as_deref().unwrap_or("iOS") == "iOS").collect();
    if ios.is_empty() {
        return DoctorCheck::new(
            "runtimes",
            "fail",
            "No iOS simulator runtime is installed.",
            Some("Run `xcodebuild -downloadPlatform iOS`.".into()),
        );
    }
    let names = ios.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ");
    let persistent = ios.iter().any(|r| compare_numeric(&r.version, "18.5") != std::cmp::Ordering::Less);
    if !persistent {
        return DoctorCheck::new(
            "runtimes",
            "warn",
            format!(
                "iOS runtimes: {names}. None is 18.5 or newer, so light simulators turn full again after a restart."
            ),
            Some("Run `xcodebuild -downloadPlatform iOS` to get a current runtime.".into()),
        );
    }
    DoctorCheck::ok("runtimes", format!("iOS runtimes: {names}"))
}

pub async fn simslim_check() -> Vec<DoctorCheck> {
    let plists: Vec<String> = std::fs::read_dir(fios_host::paths::launch_agents_dir())
        .map(|r| {
            r.flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .filter(|n| n.to_lowercase().contains("simslim") && n.ends_with(".plist"))
                .map(|n| n[..n.len() - 6].to_string())
                .collect()
        })
        .unwrap_or_default();
    let listed = shell::run(Cmd::new("/bin/launchctl").arg("list")).await.map(|r| r.text()).unwrap_or_default();
    vec![simslim_check_from(&plists, &listed)]
}

fn simslim_check_from(plists: &[String], launchctl_list: &str) -> DoctorCheck {
    let loaded: Vec<String> = launchctl_list
        .split('\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split('\t').next_back().map(str::to_string))
        .filter(|l| l.to_lowercase().contains("simslim"))
        .collect();
    let labels: std::collections::BTreeSet<String> = loaded.iter().chain(plists).cloned().collect();
    let labels: Vec<String> = labels.into_iter().collect();
    if labels.is_empty() {
        return DoctorCheck::ok("simslim-watch", "No simslim watch agent.");
    }
    DoctorCheck::new(
        "simslim-watch",
        "warn",
        format!(
            "simslim watch agent present ({}{}). It makes every simulator in the default device set light with its own list, so `fast-ios off` does not stay full there.",
            labels.join(", "),
            if loaded.is_empty() { ", not loaded" } else { ", loaded" }
        ),
        Some(format!(
            "Give fast-ios its own device set with `--set <path>`, or stop the agent yourself: `launchctl bootout gui/$(id -u)/{}`.",
            labels[0]
        )),
    )
}

/// The lease table as it is on disk (read-only), for the memory advice.
fn lease_table() -> LeaseState {
    fios_host::fsx::read_json(&fios_host::paths::state_file("leases.json")).unwrap_or_default()
}

/// Judged with the same rule as `lease` and `run`
/// ([`memory_advice::judge`]), so doctor never says yes while they refuse.
pub async fn memory_check() -> DoctorCheck {
    let m = fios_host::memory::status();
    let policy = AdmissionPolicy::default();
    let (can, _) = memory_advice::judge(&m, &policy, 0);
    if can {
        return memory_check_from(&m, None);
    }
    let advice = fios_sim::memory_advice::current(&policy, 0, &m, false, lease_table()).await;
    memory_check_from(&m, Some(&advice))
}

/// The memory check for `m`; `advice` is None when a simulator can start.
pub fn memory_check_from(m: &MemoryStatus, advice: Option<&memory_advice::MemoryAdvice>) -> DoctorCheck {
    let summary = format!("Memory pressure {}, {} MB of {} MB available.", m.pressure, m.available_mb, m.total_mb);
    let Some(advice) = advice else {
        return DoctorCheck::ok("memory", format!("{summary} A new simulator can start now."));
    };
    let mut parts = vec![summary, format!("A new simulator cannot start right now: {}", lower_first(&advice.why))];
    parts.extend(advice.usage.iter().cloned());
    // Critical pressure is a failure; anything else only blocks new simulators.
    DoctorCheck::new(
        "memory",
        if m.pressure == "critical" { "fail" } else { "warn" },
        parts.join(" "),
        Some(format!(
            "{} `fast-ios run` and `fast-ios lease` stop at once until then; `--wait-for-memory 5m` makes them wait.",
            advice.next_step
        )),
    )
}

pub async fn switch_check(config: &AutoModeConfig, launchctl: &dyn LaunchctlRunner) -> DoctorCheck {
    let s = auto_mode::status(config, launchctl).await;
    if s.is_on && s.agent_loaded {
        return DoctorCheck::ok(
            "automatic",
            "fast-ios is on: its background helper is running and keeps simulators light.",
        );
    }
    if s.is_on {
        return DoctorCheck::new(
            "automatic",
            "warn",
            "fast-ios is on, but its background helper is not running.",
            Some("Run `fast-ios on` again.".into()),
        );
    }
    DoctorCheck::ok("automatic", "fast-ios is off: simulators stay as they are. Turn it on with `fast-ios on`.")
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

pub fn disk_check() -> DoctorCheck {
    let free = fios_host::sys::available_disk_bytes(&fios_host::paths::home()).unwrap_or(0);
    disk_check_from(free)
}

fn disk_check_from(free_bytes: u64) -> DoctorCheck {
    let gb = free_bytes / 1_000_000_000;
    if gb < 10 {
        return DoctorCheck::new(
            "disk",
            "warn",
            format!("{gb} GB free on the home volume; each new simulator takes 1 to 5 GB."),
            Some("Delete simulators you created and no longer need (`xcrun simctl delete <udid>`), or run `xcrun simctl delete unavailable`.".into()),
        );
    }
    DoctorCheck::ok("disk", format!("{gb} GB free on the home volume."))
}

pub fn state_check() -> DoctorCheck {
    let path = fios_sim::state_store::path();
    let shown = path.display();
    if !path.exists() {
        return DoctorCheck::ok("state", format!("No fast-ios state yet ({shown})."));
    }
    let valid = std::fs::read(&path).ok().is_some_and(|d| serde_json::from_slice::<serde_json::Value>(&d).is_ok());
    if !valid {
        return DoctorCheck::new(
            "state",
            "warn",
            format!("{shown} is not valid JSON; fast-ios ignores it."),
            Some(format!(
                "Move it aside: `mv '{shown}' '{shown}.bad'`. fast-ios writes a new one when it next changes a simulator."
            )),
        );
    }
    DoctorCheck::ok("state", format!("State file {shown} is readable."))
}

/// Xcode's licence and first-launch components. `xcrun simctl` fails until
/// both are done, with messages a new user rarely connects to it.
/// Read-only: `-license check` and `-checkFirstLaunchStatus` change nothing.
pub async fn first_launch_check() -> DoctorCheck {
    if let Ok(license) =
        shell::run(Cmd::new("/usr/bin/xcrun").args(["xcodebuild", "-license", "check"]).unchecked()).await
        && license.status != 0
    {
        return DoctorCheck::new(
            "xcode-license",
            "fail",
            "The Xcode licence has not been accepted on this Mac.",
            Some("Run `sudo xcodebuild -license accept` in Terminal (it asks for your password), or open Xcode once and agree.".into()),
        );
    }
    if let Ok(first) =
        shell::run(Cmd::new("/usr/bin/xcrun").args(["xcodebuild", "-checkFirstLaunchStatus"]).unchecked()).await
        && first.status != 0
    {
        return DoctorCheck::new(
            "xcode-license",
            "fail",
            "Xcode has not finished installing its components.",
            Some("Open Xcode once and let it install, or run `xcodebuild -runFirstLaunch` in Terminal.".into()),
        );
    }
    DoctorCheck::ok("xcode-license", "Xcode licence accepted and components installed.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeMac, ready, repo_file, state_lock};

    fn runtime(name: &str, version: &str, platform: Option<&str>) -> Runtime {
        Runtime { name: name.into(), version: version.into(), is_available: true, platform: platform.map(Into::into) }
    }

    #[test]
    fn runtimes_need_ios_18_5_to_stay_light() {
        let ok = runtime_check_from(&[
            runtime("iOS 26.4", "26.4", Some("iOS")),
            runtime("watchOS 12.0", "12.0", Some("watchOS")),
        ]);
        assert_eq!((ok.status.as_str(), ok.summary.as_str()), ("ok", "iOS runtimes: iOS 26.4"));
        let old = runtime_check_from(&[runtime("iOS 18.4", "18.4", None)]);
        assert_eq!(old.status, "warn");
        assert!(old.summary.contains("None is 18.5 or newer"));
        assert_eq!(runtime_check_from(&[runtime("iOS 18.10", "18.10", None)]).status, "ok");
        assert_eq!(runtime_check_from(&[]).status, "fail");
        assert_eq!(compare_numeric("18.5", "18.5.0"), std::cmp::Ordering::Equal);
    }

    #[test]
    fn simslim_agents_warn() {
        assert_eq!(simslim_check_from(&[], "PID\tStatus\tLabel\n-\t0\tcom.apple.x").summary, "No simslim watch agent.");
        let c = simslim_check_from(&["com.x.simslim".into()], "PID\tStatus\tLabel\n-\t0\tai.simslim.watch");
        assert_eq!(c.status, "warn");
        assert!(c.summary.starts_with("simslim watch agent present (ai.simslim.watch, com.x.simslim, loaded)."));
        assert!(c.fix.unwrap().ends_with("`launchctl bootout gui/$(id -u)/ai.simslim.watch`."));
        let not_loaded = simslim_check_from(&["com.x.simslim".into()], "");
        assert!(not_loaded.summary.contains("(com.x.simslim, not loaded)"));
    }

    /// doctor, lease and run judge memory with one rule, and a refusal names the next step.
    #[test]
    fn memory_uses_the_lease_rule() {
        let normal = MemoryStatus { available_mb: 9000, total_mb: 24576, pressure: "normal".into() };
        let c = memory_check_from(&normal, None);
        assert_eq!(c.summary, "Memory pressure normal, 9000 MB of 24576 MB available. A new simulator can start now.");
        let warning = MemoryStatus { available_mb: 4700, total_mb: 24576, pressure: "warning".into() };
        let policy = AdmissionPolicy::new(Some(1500), Some(2048), Some("normal".into()));
        assert!(!memory_advice::judge(&warning, &policy, 0).0);
        let advice = memory_advice::build(&warning, &policy, &memory_advice::Inputs::default());
        let c = memory_check_from(&warning, Some(&advice));
        assert_eq!(c.status, "warn");
        assert!(c.summary.starts_with(
            "Memory pressure warning, 4700 MB of 24576 MB available. A new simulator cannot start right now: macOS reports memory pressure as warning"
        ));
        assert!(c.fix.unwrap().ends_with("`--wait-for-memory 5m` makes them wait."));
        let critical = MemoryStatus { pressure: "critical".into(), ..warning };
        assert_eq!(memory_check_from(&critical, Some(&advice)).status, "fail");
    }

    #[test]
    fn disk_space() {
        assert_eq!(disk_check_from(175_400_000_000).summary, "175 GB free on the home volume.");
        let low = disk_check_from(9_999_999_999);
        assert_eq!(
            (low.status.as_str(), low.summary.as_str()),
            ("warn", "9 GB free on the home volume; each new simulator takes 1 to 5 GB.")
        );
    }

    #[test]
    fn state_file() {
        let _g = crate::testutil::state_lock_blocking();
        let dir = ready();
        let path = fios_sim::state_store::path();
        let saved = std::fs::read(&path).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "{nope").unwrap();
        let bad = state_check();
        assert_eq!(bad.status, "warn");
        assert!(bad.fix.unwrap().starts_with("Move it aside: `mv '"));
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(state_check().summary, format!("State file {} is readable.", path.display()));
        let _ = std::fs::remove_file(&path);
        assert!(state_check().summary.starts_with("No fast-ios state yet ("));
        if let Some(b) = saved {
            std::fs::write(&path, b).unwrap();
        }
    }

    /// Xcode, from xcode-select and xcodebuild.
    #[tokio::test]
    async fn xcode() {
        let mac = FakeMac::new(|cmd| match cmd[0].as_str() {
            "/usr/bin/xcode-select" => (0, "/Applications/Xcode.app/Contents/Developer\n".into()),
            _ => (0, "Xcode 27.2\nBuild version 27B52\n".into()),
        });
        let c = mac.run(xcode_check()).await;
        assert_eq!(c.summary, "Xcode 27.2 Build version 27B52 at /Applications/Xcode.app/Contents/Developer");
        let clt = FakeMac::new(|cmd| match cmd[0].as_str() {
            "/usr/bin/xcode-select" => (0, "/Library/Developer/CommandLineTools\n".into()),
            _ => (0, "Xcode 27.2\n".into()),
        });
        assert_eq!(clt.run(xcode_check()).await.status, "fail");
        let none = FakeMac::new(|_| (1, "error".into()));
        assert_eq!(none.run(xcode_check()).await.summary, "Xcode is not installed or not selected.");
    }

    /// The licence check comes first, then the first-launch components.
    #[tokio::test]
    async fn first_launch() {
        let unlicensed =
            FakeMac::new(|cmd| (if cmd.contains(&"-license".to_string()) { 69 } else { 0 }, String::new()));
        let c = unlicensed.run(first_launch_check()).await;
        assert_eq!(
            (c.status.as_str(), c.summary.as_str()),
            ("fail", "The Xcode licence has not been accepted on this Mac.")
        );
        let installing = FakeMac::new(|cmd| {
            (if cmd.contains(&"-checkFirstLaunchStatus".to_string()) { 1 } else { 0 }, String::new())
        });
        assert_eq!(
            installing.run(first_launch_check()).await.summary,
            "Xcode has not finished installing its components."
        );
        let ready = FakeMac::new(|_| (0, String::new()));
        assert_eq!(ready.run(first_launch_check()).await.status, "ok");
    }

    /// The whole run on a scripted Mac has the golden's checks in order, and
    /// the same fields.
    #[tokio::test]
    async fn output_has_the_golden_shape() {
        let _g = state_lock().await;
        ready();
        let mac = FakeMac::new(|cmd| {
            let has = |w: &str| cmd.iter().any(|a| a == w);
            if cmd[0] == "/usr/bin/xcode-select" {
                (0, "/Applications/Xcode.app/Contents/Developer".into())
            } else if has("runtimes") {
                (0, r#"{"runtimes":[{"name":"iOS 27.0","version":"27.0","isAvailable":true,"platform":"iOS"}]}"#.into())
            } else if has("devices") {
                (0, r#"{"devices":{}}"#.into())
            } else {
                (0, "Xcode 27.2\nBuild version 27B52".into())
            }
        });
        let out = mac.run(run(None)).await;
        let ids: Vec<&str> = out.checks.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["xcode", "runtimes", "memory", "disk", "state", "simslim-watch"]);
        let ours = serde_json::to_value(&out).unwrap();
        let golden: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(repo_file("tests/golden/swift/json/doctor.json")).unwrap())
                .unwrap();
        // Sorted: a whole-workspace build turns on serde_json's preserve_order.
        // `savings` is added by the tool layer, not doctor itself.
        let keys = |v: &serde_json::Value| {
            let mut k = v.as_object().unwrap().keys().filter(|k| *k != "savings").cloned().collect::<Vec<_>>();
            k.sort();
            k
        };
        assert_eq!(keys(&ours), keys(&golden));
        assert_eq!(keys(&ours["checks"][0]), keys(&golden["checks"][0]));
        assert!(ours["checks"][0]["fix"].is_null());
    }
}
