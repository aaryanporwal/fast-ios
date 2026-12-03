//! `run` on a fake simctl: a given simulator, a leased one, the retry on a
//! simulator that refuses the launch, and the argument checks.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use fios_core::model::MemoryStatus;
use fios_fake::FakeSim;

use super::*;

fn fixture() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/FastIOSCoreTests/Fixtures/Sample.app"))
}

/// A private state folder, disabled-store root and empty app cache for the
/// whole test process; tests run one at a time.
fn ready() -> PathBuf {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap()).path().to_path_buf();
    fios_host::paths::override_state_dir(Some(dir.join("state")));
    fios_sim::disabled_store::override_root(Some(dir.join("private-var-tmp")));
    fios_cache::override_cache_dir(Some(dir.join("cache")));
    let _ = std::fs::remove_file(dir.join("state/leases.json"));
    dir
}

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn roomy() -> MemoryStatus {
    MemoryStatus { available_mb: 16_000, total_mb: 24_576, pressure: "normal".into() }
}

fn fake() -> FakeSim {
    let sim = FakeSim::new();
    sim.honour_with(|udid| fios_sim::disabled_store::disabled_labels(udid).into_iter().collect());
    sim.on(&["launch"], |args| (0, format!("{}: 4242\n", args.last().unwrap())));
    sim
}

fn request(app: &Path) -> RunRequest {
    RunRequest { app: Some(app.to_string_lossy().into_owned()), ..Default::default() }
}

#[tokio::test]
async fn run_on_a_given_simulator_slims_installs_grants_and_launches() {
    let _g = SERIAL.lock().await;
    ready();
    let sim = fake();
    let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
    let mut r = request(&fixture());
    r.simulator = Some(udid.clone());
    r.grant = vec!["photos".into()];
    r.url = Some("sample://home".into());
    let out = fios_lease::with_memory(roomy(), sim.run(run(&r, &|_| {}))).await.unwrap();
    assert_eq!(out.udid, udid);
    assert_eq!(out.simulator_source, "given");
    assert_eq!(out.app_source, "--app");
    assert_eq!(out.bundle_identifier.as_deref(), Some("dev.fastios.sample"));
    assert!(out.launched);
    assert_eq!(out.pid, Some(4242));
    assert_eq!(out.granted, ["photos"]);
    assert!(out.lease_expires_at.is_none() && out.app_cache.is_none());
    let at = |line: &str| out.log.iter().position(|l| l == line).unwrap_or_else(|| panic!("{line} in {:?}", out.log));
    assert!(at("Making iPhone 18 Pro light for Sample.app…") < at("Installing Sample.app on iPhone 18 Pro…"));
    assert!(at("Installing Sample.app on iPhone 18 Pro…") < at("Granting photos to dev.fastios.sample…"));
    assert!(out.log.contains(&"Installing Sample.app on iPhone 18 Pro…".to_string()), "{:?}", out.log);
    assert!(out.log.contains(&"Granting photos to dev.fastios.sample…".to_string()), "{:?}", out.log);
    let subs = sim.subcommands();
    for s in ["install", "privacy", "launch", "openurl"] {
        assert!(subs.contains(&s.to_string()), "{s} in {subs:?}");
    }
    let v = fios_core::json::to_value(&out).unwrap();
    for k in ["schemaVersion", "bundleIdentifier", "leaseExpiresAt", "pid", "url", "appCache", "cloned", "replaced"] {
        assert!(v.get(k).is_some(), "{k}");
    }
    for k in ["waited", "simulator", "install", "launch", "total"] {
        assert!(v["seconds"].get(k).is_some(), "{k}");
    }
}

#[tokio::test]
async fn run_leases_a_simulator_and_retries_once_when_the_launch_is_refused() {
    let _g = SERIAL.lock().await;
    ready();
    let sim = fake();
    let launches = std::sync::Arc::new(AtomicUsize::new(0));
    let n = launches.clone();
    sim.on(&["launch"], move |args| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            (1, "launchd refused the request".into())
        } else {
            (0, format!("{}: 77\n", args.last().unwrap()))
        }
    });
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let l = lines.clone();
    let log = move |s: &str| l.lock().unwrap().push(s.to_string());
    let out = fios_lease::with_memory(roomy(), sim.run(run(&request(&fixture()), &log))).await.unwrap();
    assert_eq!(out.simulator_source, "leased");
    assert!(out.lease_expires_at.is_some());
    assert_eq!(out.pid, Some(77));
    assert_eq!(out.replaced.len(), 1, "{:?}", out.replaced);
    assert_eq!(out.replaced[0].reason, "not-responding");
    assert_eq!(out.replaced[0].detail, "booted but launchd did not answer: launchd refused the request");
    assert_ne!(out.replaced[0].udid, out.udid);
    assert_eq!(launches.load(Ordering::SeqCst), 2);
    assert!(lines.lock().unwrap().iter().any(|l| l.contains("did not start properly")), "{:?}", lines.lock().unwrap());
    let state = fios_lease::store::load();
    assert!(state.leases.contains_key(&out.udid));

    // With the retry off, the refusal is the answer.
    launches.store(0, Ordering::SeqCst);
    let r = RunRequest { retry_on_bad_simulator: false, ..request(&fixture()) };
    let e = fios_lease::with_memory(roomy(), sim.run(run(&r, &|_| {}))).await.unwrap_err();
    assert_eq!(e.code(), "command_failed");
}

#[tokio::test]
async fn no_launch_installs_only_and_a_missing_build_says_how_to_make_one() {
    let _g = SERIAL.lock().await;
    let dir = ready();
    let sim = fake();
    let udid = sim.add_device("iPhone 18 Pro", "Booted");
    let r = RunRequest { simulator: Some(udid), launch: false, ..request(&fixture()) };
    let out = fios_lease::with_memory(roomy(), sim.run(run(&r, &|_| {}))).await.unwrap();
    assert!(!out.launched && out.pid.is_none());
    assert!(!sim.subcommands().contains(&"launch".to_string()));

    let empty = dir.join("empty-project");
    std::fs::create_dir_all(&empty).unwrap();
    let r = RunRequest { folder: empty.to_string_lossy().into_owned(), ..Default::default() };
    let e = fios_lease::with_memory(roomy(), sim.run(run(&r, &|_| {}))).await.unwrap_err();
    assert_eq!(e.code(), "app");
    assert!(e.to_string().starts_with("No simulator build found for "), "{e}");
}

#[test]
fn run_arguments_are_checked_before_anything_runs() {
    let e = run_request(&RunInput {
        app: Some("/nope.app".into()),
        grant: vec!["notifications".into()],
        ..Default::default()
    })
    .unwrap_err();
    assert_eq!(e.code(), "invalid_arguments");
    let e = run_request(&RunInput { ttl: Some("soon".into()), ..Default::default() }).unwrap_err();
    assert_eq!(e.to_string(), "ttl must look like 90s, 30m or 2h; got soon.");
    let e = run_request(&RunInput { max_pressure: Some("critical".into()), ..Default::default() }).unwrap_err();
    assert_eq!(e.to_string(), "maxPressure must be normal or warning; got critical.");
    let e = run_request(&RunInput { timeout: Some("x".into()), ..Default::default() }).unwrap_err();
    assert_eq!(e.to_string(), "waitForMemory must look like 90s, 5m or 1h; got x.");
    let r = run_request(&RunInput {
        folder: Some("/p".into()),
        ttl: Some("2h".into()),
        no_launch: true,
        max_pressure: Some("warning".into()),
        wait_for_memory: Some("5m".into()),
        grant: vec!["photos".into()],
        cache: CacheInput { build: Some("make".into()), ..Default::default() },
        ..Default::default()
    })
    .unwrap();
    assert_eq!((r.folder.as_str(), r.ttl, r.launch, r.memory_wait), ("/p", 7200.0, false, 300.0));
    assert_eq!(r.policy.max_pressure, "warning");
    assert_eq!(r.grant, ["photos"]);
    assert_eq!(r.cache.build.as_deref(), Some("make"));
    assert!(r.retry_on_bad_simulator);
}
