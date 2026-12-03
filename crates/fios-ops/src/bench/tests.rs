//! The bench's arithmetic, the start-up and parallel scenarios on fakes, the
//! build scenario on a throwaway git repository, and the shot rows.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use fios_core::model::MemoryStatus;
use fios_fake::FakeSim;
use fios_host::shell::{Cmd, run as shell_run};
use fios_shot::output::Timing;

use super::*;

const FAST_IOS: &str = "/fake/bin/fast-ios";

fn ready() -> PathBuf {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap()).path().to_path_buf();
    fios_host::paths::override_state_dir(Some(dir.join("state")));
    fios_sim::disabled_store::override_root(Some(dir.join("private-var-tmp")));
    dir
}

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn roomy() -> MemoryStatus {
    MemoryStatus { available_mb: 16_000, total_mb: 24_576, pressure: "normal".into() }
}

fn fixture() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/FastIOSCoreTests/Fixtures/Sample.app"))
}

fn sample(first: f64, cold: f64, slim: Option<f64>, before: &str, after: &str) -> Sample {
    Sample {
        slim_command: slim.map(|_| "fast-ios slim U --set <set> --full".into()),
        slim,
        first_ready: first,
        cold,
        processes: 40,
        bytes: 1_000_000,
        disabled: 12,
        before: before.into(),
        after: after.into(),
    }
}

#[test]
fn medians_and_aggregates_read_like_swift() {
    assert_eq!(median(&[]), 0.0);
    assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
    assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
    assert_eq!(build::median(&[1.111, 2.222]), 1.67);
    assert_eq!(build::median(&[5.0]), 5.0);

    let v = aggregate(
        "fast-ios",
        &[sample(10.123, 5.0, Some(1.004), "normal", "normal"), sample(12.0, 7.0, Some(2.0), "normal", "warning")],
    );
    assert_eq!(v.first_ready_seconds, 11.06);
    assert_eq!(v.cold_boot_seconds, 6.0);
    assert_eq!(v.slim_seconds, Some(1.5));
    assert_eq!(v.slim_samples, [1.0, 2.0]);
    assert_eq!(v.first_ready_samples, [10.12, 12.0]);
    assert_eq!((v.runs, v.processes, v.services_disabled), (2, 40, 12));
    assert_eq!((v.pressure_before.as_str(), v.pressure_after.as_str(), v.noisy), ("normal", "warning", true));
    let stock = aggregate("stock", &[sample(20.0, 9.0, None, "normal", "normal")]);
    assert!(stock.slim_seconds.is_none() && stock.slim_command.is_none() && !stock.noisy);
    let j = fios_core::json::to_value(&stock).unwrap();
    assert!(j["slimSeconds"].is_null() && j["slimCommand"].is_null());
}

#[test]
fn json_keys_match_the_swift_names() {
    let host =
        BenchHost { model: "Mac".into(), cpu: "M".into(), memory_gb: 24, mac_os: "27.0".into(), xcode: "x".into() };
    let v = fios_core::json::to_value(&host).unwrap();
    assert!(v.get("memoryGB").is_some() && v.get("macOS").is_some(), "{v}");
    let c = BenchCapability { name: "n".into(), fast_ios: "f".into(), simslim: "s".into(), measured: false };
    assert!(fios_core::json::to_value(&c).unwrap().get("fastIOS").is_some());
    let r = BenchParallelRound {
        agents: 1,
        succeeded: 1,
        retries: 0,
        wall_seconds: 1.0,
        agent_seconds: vec![1.0],
        replaced: vec![],
        errors: vec![],
        min_available_mb: 100,
        worst_pressure: "normal".into(),
    };
    assert!(fios_core::json::to_value(&r).unwrap().get("minAvailableMB").is_some());
    let row = BenchShotRow {
        name: "n".into(),
        flags: String::new(),
        total_ms: 1,
        tree_ms: None,
        screen_ms: 1,
        screenshot_bytes: 1,
        screenshot_width: 1,
        tree_elements: None,
        samples_ms: vec![1],
    };
    let v = fios_core::json::to_value(&row).unwrap();
    assert!(v["treeMs"].is_null(), "treeMs encodes null");
    assert!(v.get("treeElements").is_none(), "treeElements is left out when missing");
}

fn fake() -> FakeSim {
    let sim = FakeSim::new();
    sim.honour_with(|udid| fios_sim::disabled_store::disabled_labels(udid).into_iter().collect());
    sim
}

#[tokio::test]
async fn startup_only_times_the_cli_and_skips_a_missing_simslim() {
    let _g = SERIAL.lock().await;
    ready();
    let sim = fake();
    sim.on_program(FAST_IOS, |_| (0, "{}".into()));
    let mut o = BenchOptions::new(FAST_IOS);
    o.variants = vec!["simslim".into()];
    o.startup_runs = 3;
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let l = lines.clone();
    let log = move |s: &str| l.lock().unwrap().push(s.to_string());
    let out = fios_lease::with_memory(roomy(), sim.run(run(&o, &log))).await.unwrap();
    assert!(out.variants.is_empty() && out.app.is_empty() && out.parallel.is_empty() && out.shot.is_empty());
    assert_eq!(out.runtime, fios_fake::sim::RUNTIME);
    assert_eq!(out.device_type, fios_fake::sim::DEVICE_TYPE);
    assert_eq!(out.fast_ios_profile, "full");
    assert!(out.simslim_version.is_none());
    let commands: Vec<&str> = out.startup.iter().map(|s| s.command.as_str()).collect();
    assert_eq!(commands, ["fast-ios help", "fast-ios status --json"]);
    assert!(out.startup.iter().all(|s| s.runs == 3 && s.min_ms <= s.median_ms));
    assert_eq!(out.notes[0], "simslim is not installed: its variant was skipped.");
    assert!(out.notes.iter().any(|n| n.starts_with("simslim's time is `simslim on`")));
    assert_eq!(out.capabilities.len(), 2);
    assert!(!out.capabilities[0].measured);
    assert_eq!(out.host.memory_gb, 24);
    let helps = sim.calls().iter().filter(|c| c[0] == FAST_IOS && c[1] == "help").count();
    assert_eq!(helps, 3);
    let first = lines.lock().unwrap()[0].clone();
    assert!(first.starts_with("Device set ") && first.ends_with("; 180 s settle"), "{first}");
    let v = fios_core::json::to_value(&out).unwrap();
    for k in ["schemaVersion", "date", "host", "fastIOSProfile", "simslimVersion", "settleSeconds", "shot", "noisy"] {
        assert!(v.get(k).is_some(), "{k}");
    }

    // Scenarios other than boot need an app.
    o.scenario = "app".into();
    let e = fios_lease::with_memory(roomy(), sim.run(run(&o, &|_| {}))).await.unwrap_err();
    assert_eq!(e.code(), "usage");
    assert_eq!(e.to_string(), "The app scenario needs --app <built .app or folder>.");
    o.scenario = "shot".into();
    let e = sim.run(run(&o, &|_| {})).await.unwrap_err();
    assert_eq!(e.to_string(), "The shot scenario needs --app <built .app or folder>.");
}

#[tokio::test]
async fn the_profile_capability_is_measured_with_an_app() {
    let sim = fake();
    sim.on_program(FAST_IOS, |_| {
        (0, r#"{"profile":{"keep":{"com.apple.a":["x"],"com.apple.b":["y"]},"disable":["c","d","e"]}}"#.into())
    });
    let mut o = BenchOptions::new(FAST_IOS);
    o.app = Some("/apps/Sample.app".into());
    let rows = sim.run(capability_rows(&o)).await;
    assert!(rows[0].measured);
    assert!(rows[0].fast_ios.starts_with("Derived from the built app in "), "{}", rows[0].fast_ios);
    assert!(rows[0].fast_ios.ends_with(" s: 2 services kept, 3 off, each kept one with its reason."));
}

#[tokio::test]
async fn parallel_rounds_count_launches_replacements_and_errors() {
    let _g = SERIAL.lock().await;
    ready();
    let sim = fake();
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    sim.on_program(FAST_IOS, move |args| {
        if args.first().map(String::as_str) != Some("run") {
            return (0, "{}".into());
        }
        match n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 => (
                0,
                r#"{"udid":"U1","launched":true,"replaced":[{"udid":"X","reason":"boot-timeout","detail":"d","deleted":true}]}"#
                    .into(),
            ),
            // The fake puts output on stdout only for status 0.
            1 => (0, r#"{"schemaVersion":1,"error":{"code":"memory_pressure","message":"No simulator was started"}}"#.into()),
            _ => (1, String::new()),
        }
    });
    let mut o = BenchOptions::new(FAST_IOS);
    o.scenario = "parallel".into();
    o.agents = 3;
    o.variants = vec![];
    o.startup_runs = 1;
    o.app = Some(fixture().to_string_lossy().into_owned());
    let out = fios_lease::with_memory(roomy(), sim.run(run(&o, &|_| {}))).await.unwrap();
    assert_eq!(out.parallel.len(), 1);
    let r = &out.parallel[0];
    assert_eq!((r.agents, r.succeeded, r.retries), (3, 1, 1));
    assert_eq!(r.agent_seconds.len(), 3);
    assert_eq!(r.replaced[0].reason, "boot-timeout");
    assert_eq!(r.errors.len(), 2);
    assert!(r.errors.iter().any(|e| e.ends_with(": No simulator was started")), "{:?}", r.errors);
    assert!(r.errors.iter().any(|e| e.ends_with(": no JSON output")), "{:?}", r.errors);
    assert!(out.notes.iter().any(|n| n.starts_with("Parallel agents run with FASTIOS_TEMPLATE=off")));
    let runs: Vec<Vec<String>> = sim.calls().into_iter().filter(|c| c[0] == FAST_IOS && c[1] == "run").collect();
    assert_eq!(runs.len(), 3);
    assert!(runs[0].contains(&"--set".to_string()) && runs[0].contains(&"--json".to_string()));
}

#[test]
fn shot_rows_take_medians_per_case() {
    let shot = |total: i64, tree: Option<i64>, screen: i64, bytes: u64| {
        let mut r: fios_shot::ShotResult<fios_cache::AppCacheSummary> = fios_shot::ShotResult {
            total_ms: total,
            screenshot_bytes: bytes,
            screenshot_width: 1206,
            ..Default::default()
        };
        if let Some(t) = tree {
            r.timings.push(Timing { step: "treeSession".into(), ms: t });
            r.timings.push(Timing { step: "tree".into(), ms: 100 });
            r.tree_elements = Some(42);
        }
        r.timings.push(Timing { step: "stableScreen".into(), ms: screen });
        r
    };
    let mut samples = BTreeMap::new();
    samples.insert(
        "First shot with tree (runner starts)",
        vec![shot(9000, Some(8000), 500, 300), shot(11000, Some(9000), 700, 500)],
    );
    samples.insert("Shot without tree", vec![shot(1200, None, 900, 200)]);
    let rows = shot::rows(&samples);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].total_ms, 10000);
    assert_eq!(rows[0].tree_ms, Some(8600));
    assert_eq!(rows[0].screen_ms, 600);
    assert_eq!(rows[0].screenshot_bytes, 400);
    assert_eq!(rows[0].tree_elements, Some(42));
    assert_eq!(rows[0].samples_ms, [9000, 11000]);
    assert_eq!(rows[3].name, "Shot without tree");
    assert_eq!((rows[3].tree_ms, rows[3].tree_elements, rows[3].flags.as_str()), (None, None, "--no-tree"));
    assert_eq!(rows[1].samples_ms, Vec::<i64>::new());
    assert_eq!(rows[4].flags, "--no-tree --max-width 400");
}

async fn git(dir: &Path, args: &[&str]) {
    let mut all = vec!["-C", dir.to_str().unwrap(), "-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    all.extend(["-c", "commit.gpgsign=false"]);
    all.extend(args);
    shell_run(Cmd::new("/usr/bin/git").args(all)).await.unwrap();
}

/// A minimal simulator .app for this Mac: Info.plist and a Mach-O header.
fn fake_app(dir: &Path) -> PathBuf {
    let app = dir.join("Debug-iphonesimulator/App.app");
    std::fs::create_dir_all(&app).unwrap();
    let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>App</string>
<key>CFBundleIdentifier</key><string>dev.example.app</string>
<key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>
</dict></plist>"#;
    std::fs::write(app.join("Info.plist"), plist).unwrap();
    let cpu: u8 = if fios_inspect::fingerprint::host_arch() == "x86_64" { 0x07 } else { 0x0c };
    let mut header = vec![0xcf, 0xfa, 0xed, 0xfe, cpu, 0, 0, 0x01, 0, 0, 0, 0, 0x02, 0, 0, 0];
    header.extend([0u8; 16]);
    std::fs::write(app.join("App"), header).unwrap();
    app
}

#[tokio::test]
async fn the_build_scenario_compiles_once_and_times_hits_in_a_throwaway_cache() {
    if !Path::new("/usr/bin/git").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = std::fs::canonicalize(dir.path()).unwrap().join("Proj");
    std::fs::create_dir_all(repo.join("Sources")).unwrap();
    std::fs::write(repo.join("Sources/App.swift"), "print(1)\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
    git(&repo, &["init", "-q"]).await;
    git(&repo, &["add", "-A"]).await;
    git(&repo, &["commit", "-qm", "init"]).await;
    let src = fake_app(&dir.path().join("src"));
    let command = format!("mkdir -p build && cp -R '{}' build/", src.parent().unwrap().display());
    let mut o = build::BuildBenchOptions::new(repo.to_string_lossy(), command);
    o.built_app = Some("build/Debug-iphonesimulator/App.app".into());
    o.repeats = 2;
    let r = build::run(&o, &|_| {}).await.unwrap();
    assert_eq!(r.scenario, "build");
    assert_eq!(r.project, "Proj");
    assert_eq!(r.kind, "files");
    assert_eq!((r.fingerprint_seconds.len(), r.hit_seconds.len()), (2, 2));
    assert!(r.app_bytes > 0);
    assert_eq!(r.notes[2], "Medians of 2 runs after one warm-up fingerprint.");
    assert!(fios_cache::store::list().iter().all(|m| m.fingerprint != r.fingerprint), "the real cache is untouched");
}
