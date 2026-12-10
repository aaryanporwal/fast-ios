//! The engine steps on a scripted simctl (fios-fake's `FakeSim`), with a
//! private state folder and disabled-store root for the whole test binary.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use fios_fake::FakeSim;
use fios_host::shell::{BoxFuture, Cmd, ShellResult, Spawner};

use super::*;

/// One temporary folder for the process: the state folder and the
/// disabled-store root are process-wide, so every test that touches them
/// holds [`lock`].
fn ready() -> PathBuf {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap());
    fios_host::paths::override_state_dir(Some(dir.path().join("state")));
    disabled_store::override_root(Some(dir.path().join("private-var-tmp")));
    dir.path().to_path_buf()
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn lock() -> tokio::sync::MutexGuard<'static, ()> {
    LOCK.lock().await
}

fn ctx(device_set: Option<&str>) -> Ctx {
    let mut c = Ctx::new(vec![]);
    c.device_set = device_set.map(PathBuf::from);
    c
}

fn full() -> SlimProfile {
    fios_core::profile::full(&[])
}

/// Records every command line as it reaches the spawner, then lets the
/// fake answer.
struct Recorder {
    inner: Arc<dyn Spawner>,
    lines: Mutex<Vec<Vec<String>>>,
}

impl Spawner for Recorder {
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult>> {
        let mut line = vec![cmd.program.clone()];
        line.extend(cmd.args.iter().cloned());
        self.lines.lock().unwrap().push(line);
        self.inner.spawn(cmd)
    }
}

#[tokio::test]
async fn set_reaches_simctl_without_the_environment() {
    let sim = FakeSim::new();
    let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
    let rec = Arc::new(Recorder { inner: sim.spawner(), lines: Mutex::default() });
    let c = ctx(Some("/tmp/fast-ios-test-set"));
    let found = fios_host::shell::with_spawner(rec.clone(), resolve_simulator(&c, &udid)).await.unwrap();
    assert_eq!(found.udid, udid);
    assert_eq!(found.runtime_name, "iOS 27.0");
    assert_eq!(found.device().runtime_identifier, fios_fake::sim::RUNTIME);
    let lines = rec.lines.lock().unwrap().clone();
    let list = lines.iter().find(|l| l.contains(&"list".to_string())).expect("simctl list");
    let at = list.iter().position(|a| a == "--set").expect("--set");
    assert_eq!(list[at + 1], "/tmp/fast-ios-test-set");
    assert!(std::env::var("FASTIOS_DEVICE_SET").is_err());
    // Without --set, nothing is added.
    let rec = Arc::new(Recorder { inner: sim.spawner(), lines: Mutex::default() });
    fios_host::shell::with_spawner(rec.clone(), resolve_simulator(&ctx(None), &udid)).await.unwrap();
    assert!(!rec.lines.lock().unwrap().iter().flatten().any(|a| a == "--set"));
}

#[tokio::test]
async fn slim_status_and_restore_a_stopped_simulator() {
    let _g = lock().await;
    ready();
    let sim = FakeSim::new();
    let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
    let c = ctx(None);
    let device = sim.run(resolve_simulator(&c, &udid)).await.unwrap();
    let profile = full();
    let r = sim.run(slim(&c, &device, &profile, false, &|_| {})).await.unwrap();
    assert_eq!(r.disabled.len(), profile.disable.len());
    assert!(r.reenabled.is_empty() && r.not_honoured.is_none() && !r.live);

    let rows = sim.run(status_rows(&c)).await.unwrap();
    let row = rows.iter().find(|r| r.udid == udid).unwrap();
    assert!(row.light && !row.booted);
    assert_eq!(row.disabled_count, profile.disable.iter().filter(|l| catalog::is_slimmable(l)).count());
    assert_eq!(row.profile_name.as_deref(), Some("full"));
    assert_eq!(row.memory, None);

    let back = sim.run(restore(&c, &device, false, &|_| {})).await.unwrap();
    assert_eq!(back.len(), profile.disable.len());
    let rows = sim.run(status_rows(&c)).await.unwrap();
    let row = rows.iter().find(|r| r.udid == udid).unwrap();
    assert!(!row.light && row.profile_name.is_none() && row.disabled_count == 0);
    assert!(sim.run(restore(&c, &device, false, &|_| {})).await.unwrap().is_empty());
    disabled_store::remove(&udid);
}

#[tokio::test]
async fn watch_makes_a_new_stopped_simulator_light_and_skips_a_starting_one() {
    let _g = lock().await;
    ready();
    let profile = full();
    let udid = "FASTIOS-TEST-WATCH-0001";
    let e = watch_new_device(udid, true, &profile);
    assert_eq!(e.event, "slimmed");
    assert_eq!(e.disabled_count, Some(profile.disable.len() as i64));
    assert_eq!(state_store::load().devices.get(udid).map(|r| r.profile_name.as_str()), Some("full"));
    let e = watch_new_device("FASTIOS-TEST-WATCH-0002", false, &profile);
    assert_eq!(e.event, "skipped");
    assert_eq!(
        e.message.as_deref(),
        Some("already starting; make it light with `fast-ios slim FASTIOS-TEST-WATCH-0002`")
    );
    let v = fios_core::json::to_value(&e).unwrap();
    assert_eq!(v["disabledCount"], Value::Null);
    disabled_store::remove(udid);
    state_store::forget(udid).unwrap();
}

#[tokio::test]
async fn off_dry_run_lists_simulators_with_overrides() {
    let _g = lock().await;
    ready();
    let sim = FakeSim::new();
    let stopped = sim.add_device("Stopped iPhone", "Shutdown");
    sim.add_device("Untouched iPhone", "Shutdown");
    let c = ctx(None);
    let device = sim.run(resolve_simulator(&c, &stopped)).await.unwrap();
    sim.run(slim(&c, &device, &full(), false, &|_| {})).await.unwrap();
    let p = sim.run(plan(&c, false)).await.unwrap();
    assert_eq!(p.would_change, ["Stopped iPhone"]);
    assert!(p.running.is_empty() && p.blocked_by.is_none());
    sim.run(restore(&c, &device, false, &|_| {})).await.unwrap();
    disabled_store::remove(&stopped);
}

#[test]
fn switch_errors_keep_their_code_and_next_step() {
    let e = AutoModeError {
        kind: auto_mode::AutoModeErrorKind::ConflictingAgent,
        message: "M".into(),
        next_step: "N".into(),
    };
    assert_eq!(
        SwitchError::from(e),
        SwitchError { code: "conflictingAgent".into(), message: "M".into(), next_step: "N".into() }
    );
}

#[test]
fn helper_times_read_like_swift() {
    use chrono::TimeZone;
    let now = chrono::Local.with_ymd_and_hms(2026, 12, 3, 18, 0, 0).unwrap();
    let today = chrono::Local.with_ymd_and_hms(2026, 12, 3, 9, 5, 0).unwrap();
    let before = chrono::Local.with_ymd_and_hms(2026, 11, 28, 17, 30, 0).unwrap();
    assert_eq!(helper_time(&today, &now), "9:05\u{202F}AM");
    assert_eq!(helper_time(&before, &now), "Nov 28, 2026 at 5:30\u{202F}PM");
}

#[test]
fn last_helper_action_is_the_newest_line_about_these_simulators() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("fast-ios.log");
    let stamp = |h: u32| {
        use chrono::TimeZone;
        fios_core::json::date::format(&chrono::Utc.with_ymd_and_hms(2026, 12, 3, h, 0, 0).unwrap())
    };
    let text = format!(
        "{} fast-ios helper started; watching /x\n{} AAAA: made light before its first start\n{} BBBB: made light again\n{} ZZZZ: about another one\nnot a line\n",
        stamp(1),
        stamp(2),
        stamp(3),
        stamp(4)
    );
    std::fs::write(&log, text).unwrap();
    let device = |udid: &str, name: &str| SimDevice {
        udid: udid.into(),
        name: name.into(),
        state: "Shutdown".into(),
        is_available: true,
        runtime_identifier: fios_fake::sim::RUNTIME.into(),
        device_type_identifier: None,
    };
    let devices = [device("AAAA", "First"), device("BBBB", "Second")];
    let now = chrono::DateTime::<chrono::Utc>::UNIX_EPOCH.with_timezone(&chrono::Local);
    let line = last_helper_action(&log, &devices, now).unwrap();
    assert!(line.starts_with("Last helper action, "), "{line}");
    assert!(line.ends_with(&format!(": Second: made light again (from {}).", log.display())), "{line}");
    assert_eq!(last_helper_action(&log, &devices[..0], now), None);
    assert_eq!(last_helper_action(&dir.path().join("missing.log"), &devices, now), None);
}

#[test]
fn run_request_fills_the_engine_defaults() {
    let r = RunRequest { launch: true, ..Default::default() }.engine().unwrap();
    assert_eq!(r.ttl, 30.0 * 60.0);
    assert_eq!(r.memory_wait, fios_lease::manager::DEFAULT_MEMORY_WAIT);
    assert_eq!(r.policy, fios_core::model::AdmissionPolicy::default());
    assert!(r.launch && r.retry_on_bad_simulator);
    let r = RunRequest {
        app: Some("MyApp.app".into()),
        ttl_seconds: Some(90.0),
        max_pressure: Some("warning".into()),
        memory_wait_seconds: Some(300.0),
        cache: CacheRequest {
            build: Some("make".into()),
            configuration: Some("Release".into()),
            variant: Some("v".into()),
            timeout_seconds: Some(60.0),
            ..Default::default()
        },
        ..Default::default()
    }
    .engine()
    .unwrap();
    assert_eq!(r.ttl, 90.0);
    assert_eq!(r.memory_wait, 300.0);
    assert_eq!(r.policy, fios_lease::commands::policy_for(Some("warning")).unwrap());
    assert_eq!(r.cache.build.as_deref(), Some("make"));
    assert_eq!(r.cache.options.configuration, "Release");
    assert_eq!(r.cache.options.variant.as_deref(), Some("v"));
    assert_eq!(r.cache.timeout, 60.0);
    assert!(!r.launch);
}

#[test]
fn shot_options_wait_then_timeout() {
    let o = ShotOptions { app: "MyApp.app".into(), tree: true, session: true, ..Default::default() }.engine();
    assert_eq!(o.timeout, Duration::from_secs(6));
    assert_eq!(o.out_dir, fios_shot::output::default_out_dir());
    let o = ShotOptions {
        app: "MyApp.app".into(),
        out_dir: Some("/tmp/shots".into()),
        wait: Some("Welcome".into()),
        max_width: Some(400),
        ..Default::default()
    }
    .engine();
    assert_eq!(o.wait_text.as_deref(), Some("Welcome"));
    assert_eq!(o.timeout, Duration::from_secs(20));
    assert_eq!(o.max_width, Some(400));
    assert_eq!(o.out_dir, PathBuf::from("/tmp/shots"));
    assert!(!o.tree && !o.session);
    // --timeout after --wait wins, as in the Swift command.
    let o = ShotOptions { app: "a".into(), wait: Some("Welcome".into()), timeout_ms: Some(2500), ..Default::default() }
        .engine();
    assert_eq!(o.timeout, Duration::from_millis(2500));
}

#[test]
fn bench_and_heal_options_keep_the_defaults_they_do_not_set() {
    let o = BenchOptions { fast_ios_path: "/bin/fast-ios".into(), ..Default::default() }.engine();
    assert_eq!(o, fios_ops::bench::BenchOptions::new("/bin/fast-ios"));
    let o = BenchOptions {
        fast_ios_path: "/bin/fast-ios".into(),
        variants: Some(vec!["stock".into()]),
        settle_seconds: Some(0),
        scenario: Some("parallel".into()),
        agents: Some(4),
        ..Default::default()
    }
    .engine();
    assert_eq!(o.variants, ["stock"]);
    assert_eq!((o.settle_seconds, o.agents, o.scenario.as_str()), (0, 4, "parallel"));
    let b = BuildBenchOptions { project: "p".into(), build: "b".into(), ..Default::default() }.engine();
    assert_eq!(b, fios_ops::bench::build::BuildBenchOptions::new("p", "b"));

    let h = HealOptions::default().engine();
    assert_eq!(h, healer::HealOptions::default());
    let h = HealOptions { seconds: Some(30), cooldown: Some(5), max_repairs: Some(2) }.engine();
    assert_eq!(h.duration, Some(Duration::from_secs(30)));
    assert_eq!(h.cooldown, Duration::from_secs(5));
    assert_eq!(h.max_repairs, 2);
}

#[test]
fn leftovers_round_trip_and_the_helper_stays() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(state.join("sub")).unwrap();
    let plist = dir.path().join("helper.plist");
    std::fs::write(&plist, "x").unwrap();
    let item = |kind: &str, path: &PathBuf| Leftover {
        kind: kind.into(),
        what: kind.into(),
        path: path.display().to_string(),
        removable: true,
        how_to_remove: None,
    };
    let manual = Leftover { removable: false, how_to_remove: Some("rm it".into()), ..item("commandLink", &plist) };
    for l in [item("helper", &plist), item("state", &state), manual.clone()] {
        assert_eq!(Leftover::of(l.engine()), l);
    }
    let (removed, failed) = remove_leftovers(&[item("helper", &plist), item("state", &state), manual]);
    assert_eq!(removed, [item("state", &state)]);
    assert!(failed.is_empty());
    assert!(!state.exists() && plist.exists());
}

#[test]
fn the_catalog_in_order() {
    let c = catalog().unwrap();
    assert_eq!(c.len(), catalog::categories().len());
    let first = &catalog::categories()[0];
    assert_eq!(c[0].id, first.id);
    assert_eq!(c[0].services.len(), first.labels.len());
    assert_eq!(c[0].services[0].1, catalog::description(&first.labels[0]));
}

#[test]
fn keep_and_grant_are_checked() {
    assert_eq!(validate_keep(&["photos".into()]).unwrap(), ["photos"]);
    assert_eq!(validate_keep(&["no-such-service".into()]).unwrap_err().code(), "usage");
    assert_eq!(validate_grant(&["Photos".into(), "photos".into()]).unwrap(), ["photos"]);
    assert_eq!(validate_grant(&["teleport".into()]).unwrap_err().code(), "invalid_arguments");
}

#[test]
fn versions_compare_as_numbers() {
    assert!(is_newer("0.4.10", "0.4.2"));
    assert!(is_newer("v1.0.0", "0.4.2"));
    assert!(!is_newer("1.0", "1.0.0"));
    assert!(!is_newer("x", "1.0.0"));
}

#[test]
fn install_method_from_path() {
    assert_eq!(
        UpdateMethod::of("/opt/homebrew/Cellar/fast-ios/1.0.0/bin/fast-ios"),
        UpdateMethod::Homebrew { prefix: "/opt/homebrew".into() }
    );
    assert_eq!(
        UpdateMethod::of("/Applications/fast-ios.app/Contents/MacOS/fast-ios"),
        UpdateMethod::App { folder: "/Applications".into() }
    );
    assert_eq!(UpdateMethod::of("/tmp/fast-ios"), UpdateMethod::Other);
}
