//! `shot` end to end on a fake simctl, the install fingerprint (Swift's
//! DecisionTests) and the argument checks (the rest of ShotAndGrantTests).

use super::*;
use crate::png_io::testing::solid;
use fios_fake::FakeSim;
use std::sync::{Arc, OnceLock};

fn fixture() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/Sample.app"))
}

/// Copies a folder tree, keeping modification dates (like `simctl install`).
fn copy_keeping_dates(from: &Path, to: &Path) {
    for item in walkdir::WalkDir::new(from) {
        let item = item.unwrap();
        let target = to.join(item.path().strip_prefix(from).unwrap());
        if item.file_type().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
        } else {
            std::fs::copy(item.path(), &target).unwrap();
            let mtime = item.metadata().unwrap().modified().unwrap();
            std::fs::File::options().write(true).open(&target).unwrap().set_modified(mtime).unwrap();
        }
    }
}

/// A private state folder and disabled-store root for the whole test
/// process; tests that use them run one at a time.
fn ready() {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap()).path().to_path_buf();
    fios_host::paths::override_state_dir(Some(dir.join("state")));
    disabled_store::override_root(Some(dir.join("private-var-tmp")));
}

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn the_install_fingerprint_changes_when_a_file_changes_not_when_nothing_does() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("A.app"), dir.path().join("B.app"));
    copy_keeping_dates(&fixture(), &a);
    copy_keeping_dates(&a, &b);
    assert_eq!(fingerprint(&a), fingerprint(&b));
    assert!(fingerprint(&a).contains_key("/PlugIns/Widget.appex/Info.plist"));
    std::fs::write(b.join("Sample"), "rebuilt").unwrap();
    assert_ne!(fingerprint(&a), fingerprint(&b));
}

#[test]
fn arguments_are_checked_before_anything_runs() {
    let bad = |a: ShotInput| options(&a).unwrap_err();
    let base = || ShotInput { app: "/nope.app".into(), ..Default::default() };
    let e = bad(ShotInput { grant: vec!["camera".into()], ..base() });
    assert_eq!(e.code(), "invalid_arguments");
    assert!(e.to_string().starts_with("--grant camera: "), "{e}");
    assert_eq!(
        bad(ShotInput { max_width: Some(0), ..base() }).to_string(),
        "maxWidth must be a positive number of pixels."
    );
    assert_eq!(bad(ShotInput { scale: Some(1.5), ..base() }).to_string(), "scale must be more than 0 and at most 1.");
    assert_eq!(bad(ShotInput { scale: Some(0.0), ..base() }).to_string(), "scale must be more than 0 and at most 1.");
    assert_eq!(bad(ShotInput { timeout: Some(-1), ..base() }).to_string(), "timeout must be 0 or more seconds.");
    let e = bad(ShotInput { cache: CacheInput { configuration: Some(String::new()), ..Default::default() }, ..base() });
    assert_eq!(e.to_string(), "configuration must not be empty, such as Debug.");

    let tap = |t: &str, no_tree| ShotInput { tap: vec![t.into()], no_tree, ..base() };
    assert!(bad(tap(" ", false)).to_string().starts_with("tap needs the label"));
    assert!(bad(tap("Continue", true)).to_string().contains("--no-tree"));
    let o = options(&ShotInput { no_relaunch: true, ..tap("Continue", false) }).unwrap();
    assert_eq!((o.no_relaunch, o.steps), (true, vec![Step::parse("tap Continue").unwrap()]));
    let o = options(&ShotInput { steps: vec!["swipe up".into(), "tap B".into()], ..tap("A", false) }).unwrap();
    assert_eq!(o.steps.iter().map(Step::to_string).collect::<Vec<_>>(), ["tap A", "swipe up", "tap B"]);
    assert!(bad(ShotInput { steps: vec!["swipe".into()], ..base() }).to_string().starts_with("swipe needs"));

    let o = options(&ShotInput {
        wait: Some("Welcome".into()),
        grant: vec!["Photos".into(), "photos".into()],
        max_width: Some(400),
        scale: Some(0.5),
        no_session: true,
        out: Some("/tmp/shots".into()),
        ..base()
    })
    .unwrap();
    assert_eq!(o.wait_text.as_deref(), Some("Welcome"));
    assert_eq!(o.timeout, Duration::from_secs(20));
    assert_eq!(o.grant, ["photos"]);
    assert_eq!((o.max_width, o.scale, o.session, o.tree), (Some(400), Some(0.5), false, true));
    assert_eq!(o.out_dir, PathBuf::from("/tmp/shots"));
    let o = options(&ShotInput { wait: Some("2.5".into()), timeout: Some(9), ..base() }).unwrap();
    assert_eq!((o.wait_text, o.timeout), (None, Duration::from_secs(9)));
    assert_eq!(options(&base()).unwrap().out_dir, output::default_out_dir());
}

/// A fake simctl whose screenshots are a solid white PNG, with the app
/// installed at `installed` when given.
fn fake(installed: Option<PathBuf>) -> FakeSim {
    let sim = FakeSim::new();
    let png = solid(60, 120, [255, 255, 255], None);
    sim.on(&["io"], move |args| {
        std::fs::write(args.last().unwrap(), &png).unwrap();
        (0, String::new())
    });
    sim.on(&["get_app_container"], move |_| match &installed {
        Some(p) => (0, format!("{}\n", p.display())),
        None => (1, "No such app".into()),
    });
    sim
}

#[tokio::test]
async fn a_shot_installs_launches_and_photographs_the_app() {
    let _g = SERIAL.lock().await;
    ready();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Sample.app");
    copy_keeping_dates(&fixture(), &app);
    let sim = fake(None);
    let udid = sim.add_device("iPhone 18 Pro", "Booted");
    let mut o = Options::new(app.to_string_lossy(), dir.path().join("shots"));
    o.udid = Some(udid.clone());
    o.tree = false;
    o.grant = vec!["photos".into()];
    o.url = Some("sample://home".into());
    o.max_width = Some(30);
    let r = sim.run(run(&o)).await.unwrap();
    assert_eq!(r.bundle_id, "dev.fastios.sample");
    assert_eq!(r.simulator_source, "given");
    assert_eq!(r.simulator.as_ref().unwrap().udid, udid);
    assert!(r.installed);
    assert_eq!(r.granted, ["photos"]);
    assert_eq!(r.tree_status, "skipped");
    assert!(r.tree.is_none() && r.tree_session.is_none() && r.pixels_per_point.is_none());
    assert_eq!(r.url_note.as_deref(), Some(output::URL_NOTE_NO_RUNNER));
    assert!(r.screen_stable);
    assert_eq!(r.screen_stability, "identical");
    assert_eq!((r.screenshot_width, r.screenshot_height), (30, 60));
    let prefix = dir.path().join("shots/dev.fastios.sample-").to_string_lossy().into_owned();
    assert!(r.screenshot.starts_with(&prefix), "{}", r.screenshot);
    assert!(Path::new(&r.screenshot).exists());
    let steps: Vec<&str> = r.timings.iter().map(|t| t.step.as_str()).collect();
    assert_eq!(steps, ["simulator", "install", "grant", "launch", "openurl", "stableScreen", "resize"]);
    assert_eq!(r.log, ["Installing Sample.app…"]);
    let subs = sim.subcommands();
    for s in ["get_app_container", "install", "privacy", "launch", "openurl", "io"] {
        assert!(subs.contains(&s.to_string()), "{s} in {subs:?}");
    }
    assert!(sim.calls().iter().any(|c| c.len() > 1 && c[0] == "launch" && c[1] == "--terminate-running-process"));
    let v = fios_core::json::to_value(&r).unwrap();
    assert!(v["appCache"].is_null() && v["treeNote"].is_null());

    // The same build installed: no install.
    let sim2 = fake(Some(app.clone()));
    sim2.add(sim.device(&udid).unwrap());
    let mut o = Options::new(app.to_string_lossy(), dir.path().join("shots"));
    o.udid = Some(udid.clone());
    o.tree = false;
    let r = sim2.run(run(&o)).await.unwrap();
    assert!(!r.installed);
    assert!(!sim2.subcommands().contains(&"install".to_string()));
    assert!(r.log.is_empty());

    // --no-relaunch: a running app is brought to the front, not ended.
    let sim3 = fake(Some(app.clone()));
    sim3.add(sim.device(&udid).unwrap());
    o.no_relaunch = true;
    sim3.run(run(&o)).await.unwrap();
    let launch = sim3.calls().into_iter().find(|c| c.first().is_some_and(|a| a == "launch")).unwrap();
    assert_eq!(launch, ["launch", udid.as_str(), "dev.fastios.sample"]);
}

#[tokio::test]
async fn a_clean_shot_reinstalls_dresses_the_status_bar_and_saves_a_jpeg() {
    let _g = SERIAL.lock().await;
    ready();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Sample.app");
    copy_keeping_dates(&fixture(), &app);
    let sim = fake(Some(app.clone()));
    let udid = sim.add_device("iPhone 18 Pro", "Booted");
    let mut o = Options::new(app.to_string_lossy(), dir.path().join("shots"));
    o.udid = Some(udid.clone());
    o.tree = false;
    (o.fresh, o.clean_status_bar, o.jpeg) = (true, true, true);
    let r = sim.run(run(&o)).await.unwrap();
    assert!(r.installed, "the same build is installed again");
    assert!(r.screenshot.ends_with(".jpg"));
    assert_eq!(std::fs::metadata(&r.screenshot).unwrap().len(), r.screenshot_bytes);
    let calls = sim.calls();
    let at = |first: &str, has: &str| {
        calls
            .iter()
            .position(|c| c.first().is_some_and(|a| a == first) && c.iter().any(|a| a == has))
            .unwrap_or_else(|| panic!("no {first} {has} in {calls:?}"))
    };
    assert!(at("uninstall", "dev.fastios.sample") < at("install", &udid));
    assert!(at("install", &udid) < at("launch", &udid));
    let shot = at("io", "screenshot");
    assert!(at("status_bar", "9:41") < shot && shot < at("status_bar", "clear"));

    o.no_relaunch = true;
    assert!(sim.run(run(&o)).await.unwrap_err().to_string().contains("--no-relaunch"));
}

#[tokio::test]
async fn the_status_bar_is_cleared_when_the_shot_fails() {
    let _g = SERIAL.lock().await;
    ready();
    let dir = tempfile::tempdir().unwrap();
    let sim = FakeSim::new();
    sim.on(&["io"], |_| (1, "no display".into()));
    let udid = sim.add_device("iPhone 18 Pro", "Booted");
    let mut o = Options::new(fixture().to_string_lossy(), dir.path().join("shots"));
    o.udid = Some(udid);
    o.tree = false;
    o.clean_status_bar = true;
    assert!(sim.run(run(&o)).await.is_err());
    assert_eq!(sim.calls().last().unwrap().last().unwrap(), "clear");
}

#[tokio::test]
async fn taps_in_a_custom_device_set_are_refused_before_anything_runs() {
    let _g = SERIAL.lock().await;
    ready();
    let sim = fake(None);
    let mut o = Options::new(fixture().to_string_lossy(), PathBuf::from("/nope"));
    o.steps = vec![Step::parse("swipe up").unwrap()];
    let e = simctl::with_device_set(Some("/tmp/set".into()), sim.run(run(&o))).await.unwrap_err();
    assert_eq!(e.code(), "invalid_arguments");
    assert!(e.to_string().contains("custom device set"), "{e}");
    assert!(sim.calls().is_empty());
}

#[tokio::test]
async fn a_custom_device_set_has_no_tree_and_wait_text_falls_back_to_a_stable_screen() {
    let _g = SERIAL.lock().await;
    ready();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Sample.app");
    copy_keeping_dates(&fixture(), &app);
    let sim = fake(None);
    let udid = sim.add_device("iPhone 18 Pro", "Booted");
    let mut o = Options::new(app.to_string_lossy(), dir.path().join("shots"));
    o.udid = Some(udid);
    o.set_wait("Welcome");
    o.timeout = Duration::from_secs(2);
    let set = dir.path().join("set");
    std::fs::create_dir_all(&set).unwrap();
    let set = set.to_string_lossy().into_owned();
    let r = simctl::with_device_set(Some(set.clone()), sim.run(run(&o))).await.unwrap();
    assert_eq!(r.tree_status, "unavailable");
    let note = r.tree_note.unwrap();
    let custom = output::tree_note_custom_set(
        simctl::with_device_set(Some(set), async { simctl::device_set() }).await.as_deref().unwrap(),
    );
    assert!(note.starts_with(&custom), "{note}");
    assert!(note.ends_with(output::TREE_NOTE_WAIT_TEXT_NEEDS_TREE), "{note}");
    assert_eq!(r.wait_text.as_deref(), Some("Welcome"));
    assert!(r.wait_text_found.is_none());
}

#[tokio::test]
async fn without_udid_a_stopped_iphone_is_slimmed_for_the_app_and_booted() {
    let _g = SERIAL.lock().await;
    ready();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Sample.app");
    copy_keeping_dates(&fixture(), &app);
    let sim = fake(None);
    sim.honour_with(|udid| disabled_store::disabled_labels(udid).into_iter().collect());
    let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let l = lines.clone();
    let log = move |s: &str| l.lock().unwrap().push(s.to_string());

    let e = sim.run(pick_simulator(None, &app, &log)).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "No running light simulator and no stopped iPhone simulator to start. Pass --udid, or create one with `xcrun simctl create`."
    );
    let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
    let (d, source) = sim.run(pick_simulator(None, &app, &log)).await.unwrap();
    assert_eq!((d.udid.as_str(), source, d.state.as_str()), (udid.as_str(), "booted-now", "Booted"));
    assert!(lines.lock().unwrap().iter().any(|l| l == "Starting iPhone 18 Pro light for Sample.app…"));
    // Now it runs slim: it is picked as is.
    let (d, source) = sim.run(pick_simulator(None, &app, &log)).await.unwrap();
    assert_eq!((d.udid.as_str(), source), (udid.as_str(), "booted-slim"));
    // A given simulator that is shut down is booted.
    sim.set_state(&udid, "Shutdown");
    let (d, source) = sim.run(pick_simulator(Some(&udid), &app, &log)).await.unwrap();
    assert_eq!((source, d.state.as_str()), ("given", "Booted"));
    assert!(lines.lock().unwrap().iter().any(|l| l == "Booting iPhone 18 Pro…"));
}

#[tokio::test]
async fn a_foldable_is_photographed_on_its_lit_screen() {
    let _g = SERIAL.lock().await;
    ready();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Sample.app");
    copy_keeping_dates(&fixture(), &app);
    let sim = fake(None);
    let udid = sim.add(fios_fake::sim::FakeDevice {
        udid: String::new(),
        name: "iPhone Duo".into(),
        state: "Booted".into(),
        runtime: "com.apple.CoreSimulator.SimRuntime.iOS-27-1".into(),
        device_type: "com.apple.CoreSimulator.SimDeviceType.iPhone-Duo".into(),
        available: true,
    });
    let open = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let is_open = open.clone();
    sim.on_program("/usr/bin/xcrun", move |_| {
        let open = is_open.load(std::sync::atomic::Ordering::Relaxed);
        let screen = |name: &str, primary: bool, active: bool| {
            serde_json::json!({"name": name, "primary": primary, "active": active, "type": {"integrated": {}},
                "backlightState": if active { "activeOn" } else { "off" }})
        };
        let list = [screen("LCD", true, !open), screen("LCD-1", false, open)];
        (0, serde_json::json!({"result": {"displays": list}}).to_string())
    });
    let mut o = Options::new(app.to_string_lossy(), dir.path().join("shots"));
    o.udid = Some(udid);
    o.tree = false;
    for (unfold, side, flag) in [(false, "outer", "--display=LCD"), (true, "inner", "--display=LCD-1")] {
        open.store(unfold, std::sync::atomic::Ordering::Relaxed);
        let r = sim.run(run(&o)).await.unwrap();
        assert_eq!(r.screen.as_deref(), Some(side));
        let last = sim.calls().into_iter().rfind(|c| c[0] == "io").unwrap();
        assert!(last.iter().any(|a| a == flag), "{last:?}");
    }
}

#[test]
fn steps_are_reported_in_order_and_taps_stay_in_taps() {
    let steps = ["tap Go", "hold Brake for 2", "swipe up"].map(|s| Step::parse(s).unwrap());
    let mut r = ShotResult::default();
    record_steps(&mut r, &steps[..1], vec![RunnerStep { done: true, place: Some("app".into()), ..Default::default() }]);
    assert!(r.taps[0].tapped && r.steps.is_empty(), "only taps: as before");

    let outcomes = vec![
        RunnerStep { done: true, place: Some("app".into()), ..Default::default() },
        RunnerStep { note: Some("no element".into()), ..Default::default() },
    ];
    record_steps(&mut r, &steps, outcomes);
    assert_eq!((r.taps.len(), r.taps[0].target.as_str()), (1, "Go"));
    let said: Vec<_> = r.steps.iter().map(|s| (s.step.as_str(), s.done)).collect();
    assert_eq!(said, [("tap Go", true), ("hold Brake for 2", false), ("swipe up", false)]);
    assert!(r.steps[2].note.as_deref().unwrap().contains("did not finish"));
}

#[test]
fn hold_pictures_land_next_to_the_screenshot() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("0.png");
    let bitmap = crate::png_io::Bitmap { width: 8, height: 4, channels: 4, data: vec![200; 128] };
    std::fs::write(&from, crate::png_io::encode(&bitmap).unwrap()).unwrap();
    let hold = StepResult {
        step: "hold A for 1".into(),
        done: true,
        place: None,
        note: None,
        screenshot: Some(from.to_string_lossy().into_owned()),
    };
    let mut steps = vec![StepResult { screenshot: None, ..hold.clone() }, hold];
    let mut o = Options::new("a", dir.path().to_path_buf());
    o.max_width = Some(4);
    hold_pictures(&mut steps, &dir.path().join("app.png"), &o).unwrap();
    assert_eq!(steps[0].screenshot, None);
    let to = dir.path().join("app-hold-2.png");
    assert_eq!(steps[1].screenshot.as_deref(), to.to_str());
    assert_eq!(crate::png_io::dimensions(&std::fs::read(to).unwrap()), Some((4, 2)));
}
