//! On and off switch (fast-ios on / off) and the helper's steps.

use std::sync::Mutex;

use super::*;
use crate::testutil::{FakeMac, device, devices_json, fake_udid, ready, repo_file, state_lock};

/// A launchctl that remembers what it was asked and keeps a loaded set, so
/// the switch can be tested without touching launchd.
#[derive(Default)]
struct FakeLaunchctl {
    state: Mutex<FakeState>,
}

#[derive(Default)]
struct FakeState {
    calls: Vec<Vec<String>>,
    loaded: BTreeSet<String>,
    listed: Vec<String>,
    bootstrap_status: i32,
    /// bootstrap answers 0 but nothing gets loaded.
    loads_nothing: bool,
}

impl FakeLaunchctl {
    fn new(other_loaded: &[&str], bootstrap_status: i32) -> Self {
        let f = Self::default();
        {
            let mut s = f.state.lock().unwrap();
            s.listed = other_loaded.iter().map(|s| s.to_string()).collect();
            s.bootstrap_status = bootstrap_status;
        }
        f
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.state.lock().unwrap().calls.clone()
    }

    fn count(&self, verb: &str) -> usize {
        self.calls().iter().filter(|c| c[0] == verb).count()
    }

    fn load(&self, service: &str) {
        self.state.lock().unwrap().loaded.insert(service.into());
    }
}

impl LaunchctlRunner for FakeLaunchctl {
    fn run(&self, arguments: Vec<String>) -> BoxFuture<'_, LaunchctlResult> {
        let mut s = self.state.lock().unwrap();
        s.calls.push(arguments.clone());
        let r = |status: i32, output: &str| LaunchctlResult { status, output: output.into() };
        let result = match arguments[0].as_str() {
            "print" => r(if s.loaded.contains(&arguments[1]) { 0 } else { 113 }, ""),
            "list" => {
                let mut lines = vec!["PID\tStatus\tLabel".to_string()];
                lines.extend(s.listed.iter().map(|l| format!("-\t0\t{l}")));
                r(0, &lines.join("\n"))
            }
            "bootstrap" if s.bootstrap_status != 0 => r(s.bootstrap_status, "Bootstrap failed: 5: Input/output error"),
            "bootstrap" => {
                // gui/<uid> + plist path -> service gui/<uid>/<label>
                let label = Path::new(&arguments[2]).file_stem().unwrap().to_string_lossy().into_owned();
                if !s.loads_nothing {
                    let service = format!("{}/{label}", arguments[1]);
                    s.loaded.insert(service);
                }
                r(0, "")
            }
            "bootout" => r(if s.loaded.remove(&arguments[1]) { 0 } else { 3 }, ""),
            _ => r(0, ""),
        };
        Box::pin(async move { result })
    }
}

/// A config with its own LaunchAgents folder and label; the program is
/// /bin/sh, which exists and is executable everywhere.
fn config(device_set: Option<String>, executable: &str) -> (AutoModeConfig, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let mut c = AutoModeConfig::new(
        executable,
        format!("dev.fast-ios.test-{}", &uuid::Uuid::new_v4().to_string()[..8]),
        device_set,
    );
    c.launch_agents_folder = root.path().join("LaunchAgents");
    c.log_file = root.path().join("fast-ios.log");
    c.user_id = 501;
    (c, root)
}

fn temp_set() -> (Option<String>, tempfile::TempDir) {
    let t = tempfile::tempdir().unwrap();
    (Some(t.path().display().to_string()), t)
}

fn quiet(_: &str) {}

fn plist_args(c: &AutoModeConfig) -> Vec<String> {
    string_array(&read_plist(&c.plist_path()).unwrap(), "ProgramArguments").unwrap()
}

/// Turning on writes a user LaunchAgent that runs the daemon of the given
/// program, and loads it in gui/<uid>.
#[tokio::test]
async fn turn_on_installs_and_loads() {
    let _g = state_lock().await;
    ready();
    let (set, _s) = temp_set();
    let (c, _r) = config(set.clone(), "/bin/sh");
    let launchctl = FakeLaunchctl::default();
    let before = status(&c, &launchctl).await;
    assert!(!before.is_on && !before.agent_loaded);

    let r = turn_on(&c, &launchctl, false, &quiet).await.unwrap();
    assert_eq!(r.agent_label, c.label);

    let plist = read_plist(&c.plist_path()).unwrap();
    assert_eq!(plist.get("Label").and_then(plist::Value::as_string), Some(c.label.as_str()));
    assert_eq!(plist_args(&c), ["/bin/sh", "daemon", "--set", set.as_deref().unwrap()]);
    assert_eq!(plist.get("KeepAlive").and_then(plist::Value::as_boolean), Some(true));
    let bootstrap = vec!["bootstrap".to_string(), "gui/501".into(), c.plist_path().display().to_string()];
    assert!(launchctl.calls().contains(&bootstrap));

    let after = status(&c, &launchctl).await;
    assert!(after.is_on && after.agent_installed && after.agent_loaded);
    assert_eq!(after.device_set, set);
    assert_eq!(after.executable_path.as_deref(), Some("/bin/sh"));
    assert!(!after.runs_legacy_agent);
    assert_eq!(after.profile_name, "general");
    assert!(after.kept_services.contains(&"com.apple.apsd".to_string()));
}

/// Turning off unloads and removes the LaunchAgent.
#[tokio::test]
async fn turn_off_removes() {
    let _g = state_lock().await;
    ready();
    let (set, _s) = temp_set();
    let (c, _r) = config(set, "/bin/sh");
    let launchctl = FakeLaunchctl::default();
    turn_on(&c, &launchctl, false, &quiet).await.unwrap();
    let r = turn_off(&c, &launchctl, false).await.unwrap();
    assert!(r.agent_removed);
    assert!(!c.plist_path().exists());
    assert!(launchctl.calls().contains(&vec!["bootout".to_string(), format!("gui/501/{}", c.label)]));
    let s = status(&c, &launchctl).await;
    assert!(!s.is_on && !s.agent_loaded);
    // Off twice is fine and says nothing was removed.
    assert!(!turn_off(&c, &launchctl, false).await.unwrap().agent_removed);
}

/// A simslim agent blocks turning on in the default set and changes
/// nothing; a custom set is not blocked.
#[tokio::test]
async fn conflicting_agent() {
    let _g = state_lock().await;
    ready();
    let (c, _r) = config(None, "/bin/sh");
    let launchctl = FakeLaunchctl::new(&["ai.example.simslim-watch"], 0);
    let s = status(&c, &launchctl).await;
    assert!(s.conflict_blocks_turning_on);
    assert_eq!(s.conflicting_agents, [OtherSlimmingAgent { label: "ai.example.simslim-watch".into(), loaded: true }]);

    let e = turn_on(&c, &launchctl, false, &quiet).await.unwrap_err();
    assert_eq!(e.kind, AutoModeErrorKind::ConflictingAgent);
    assert!(e.next_step.contains("launchctl bootout gui/501/ai.example.simslim-watch"));
    assert!(!c.plist_path().exists());
    assert_eq!(launchctl.count("bootstrap"), 0);

    // An installed (not loaded) simslim plist counts too.
    let (c2, _r2) = config(None, "/bin/sh");
    std::fs::create_dir_all(&c2.launch_agents_folder).unwrap();
    std::fs::write(c2.launch_agents_folder.join("com.other.simslim.plist"), b"").unwrap();
    let labels: Vec<String> =
        status(&c2, &FakeLaunchctl::default()).await.conflicting_agents.into_iter().map(|a| a.label).collect();
    assert_eq!(labels, ["com.other.simslim"]);

    // simslim watches the default set only, so a custom set is fine.
    let (set, _s) = temp_set();
    let (custom, _r3) = config(set, "/bin/sh");
    turn_on(&custom, &launchctl, false, &quiet).await.unwrap();
    assert!(custom.plist_path().exists());
}

/// A missing program or a launchctl refusal is a typed error with a next
/// step, and leaves no LaunchAgent behind.
#[tokio::test]
async fn failures_leave_nothing() {
    let _g = state_lock().await;
    ready();
    let (set, _s) = temp_set();
    let (missing, _r) = config(set.clone(), "/nonexistent/fast-ios");
    let e = turn_on(&missing, &FakeLaunchctl::default(), false, &quiet).await.unwrap_err();
    assert_eq!(e.kind, AutoModeErrorKind::ExecutableMissing);
    assert!(!e.next_step.is_empty());
    assert!(!missing.plist_path().exists());

    let (refused, _r2) = config(set.clone(), "/bin/sh");
    let e = turn_on(&refused, &FakeLaunchctl::new(&[], 5), false, &quiet).await.unwrap_err();
    assert_eq!(e.kind, AutoModeErrorKind::LaunchctlFailed);
    assert!(e.message.contains("Input/output error"));
    assert!(!refused.plist_path().exists());

    // bootstrap says yes but nothing is loaded: also refused, nothing left.
    let (silent, _r3) = config(set, "/bin/sh");
    let launchctl = FakeLaunchctl::default();
    launchctl.state.lock().unwrap().loads_nothing = true;
    let e = turn_on(&silent, &launchctl, false, &quiet).await.unwrap_err();
    assert_eq!(e.kind, AutoModeErrorKind::LaunchctlFailed);
    assert!(e.message.contains("found nothing"), "{}", e.message);
    assert!(!silent.plist_path().exists());

    // As JSON: the kind is the code, with the next step.
    let j = FiosError::from(e).to_json();
    assert_eq!(j["error"]["code"], "launchctlFailed");
    assert_eq!(j["error"]["nextStep"], "Run `fast-ios doctor`, then try again.");
}

/// Status notices a fast-ios helper installed and loaded under another label.
#[tokio::test]
async fn other_fast_ios_helper() {
    let _g = state_lock().await;
    ready();
    let (set, _s) = temp_set();
    let (c, _r) = config(set, "/bin/sh");
    let launchctl = FakeLaunchctl::default();
    // Another config (another label) in the same LaunchAgents folder, with
    // a Swift release's helper.
    let mut other = c.clone();
    other.executable_path = "/usr/local/bin/fast-ios".into();
    other.label = "dev.fast-ios.someone-else".into();
    other.device_set = Some("/tmp/other-set".into());
    other.helper_arguments = vec![LEGACY_AGENT_ARGUMENT.into()];
    install_agent(&other).unwrap();
    launchctl.load("gui/501/dev.fast-ios.someone-else");
    // A plist that is not fast-ios's does not count.
    std::fs::write(
        c.launch_agents_folder.join("com.example.x.plist"),
        "<plist><dict><key>Label</key><string>com.example.x</string><key>ProgramArguments</key><array><string>/bin/x</string></array></dict></plist>",
    )
    .unwrap();

    let s = status(&c, &launchctl).await;
    assert!(!s.is_on);
    assert_eq!(
        s.other_fast_ios_agents,
        [OtherFastIOSAgent {
            label: "dev.fast-ios.someone-else".into(),
            loaded: true,
            executable_path: "/usr/local/bin/fast-ios".into(),
            device_set: Some("/tmp/other-set".into()),
        }]
    );
}

/// A dry run says what would change and changes nothing.
#[tokio::test]
async fn dry_run() {
    let _g = state_lock().await;
    ready();
    let (blocked_config, _r) = config(None, "/bin/sh");
    let blocked = plan(true, &blocked_config, &FakeLaunchctl::new(&["x.simslim.watch"], 0), false).await;
    assert_eq!(blocked.blocked_by.as_ref().map(|b| b.kind), Some(AutoModeErrorKind::ConflictingAgent));
    assert!(!blocked.changes_agent);
    let json = fios_core::json::to_string(&SwitchDryRunOutput::from(&blocked)).unwrap();
    assert!(json.contains(r#""blockedBy":{"code":"conflictingAgent","message":"fast-ios would not turn on"#));

    let (set, _s) = temp_set();
    let (c, _r2) = config(set, "/bin/sh");
    let launchctl = FakeLaunchctl::default();
    let on = plan(true, &c, &launchctl, false).await;
    assert!(on.blocked_by.is_none() && on.changes_agent);
    let off = plan(false, &c, &launchctl, false).await;
    assert!(!off.changes_agent, "nothing installed, nothing to remove");
    assert!(!c.plist_path().exists());
    assert!(launchctl.calls().iter().all(|c| c[0] == "list" || c[0] == "print"));
}

/// The dry-run JSON has the fields of the Swift golden, with blockedBy null.
#[tokio::test]
async fn dry_run_json_matches_the_golden_shape() {
    let _g = state_lock().await;
    ready();
    let (set, _s) = temp_set();
    let (c, _r) = config(set, "/bin/sh");
    let p = plan(true, &c, &FakeLaunchctl::default(), false).await;
    let ours: serde_json::Value = serde_json::to_value(SwitchDryRunOutput::from(&p)).unwrap();
    for name in ["on-dry-run.json", "off-dry-run.json"] {
        let text = std::fs::read_to_string(repo_file(&format!("tests/golden/swift/json/{name}"))).unwrap();
        let golden: serde_json::Value = serde_json::from_str(&text).unwrap();
        // Sorted: a whole-workspace build turns on serde_json's preserve_order.
        let keys = |v: &serde_json::Value| {
            let mut k = v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
            k.sort();
            k
        };
        assert_eq!(keys(&ours), keys(&golden));
        assert!(golden["blockedBy"].is_null() && ours["blockedBy"].is_null());
    }
}

/// Turning on when already on does nothing again and says so.
#[tokio::test]
async fn already_on() {
    let _g = state_lock().await;
    ready();
    let (set, _s) = temp_set();
    let (c, _r) = config(set, "/bin/sh");
    let launchctl = FakeLaunchctl::default();
    assert!(!turn_on(&c, &launchctl, false, &quiet).await.unwrap().already_on);
    let written = std::fs::read(c.plist_path()).unwrap();
    assert!(turn_on(&c, &launchctl, false, &quiet).await.unwrap().already_on);
    assert_eq!(launchctl.count("bootstrap"), 1);
    assert_eq!(std::fs::read(c.plist_path()).unwrap(), written);

    // A different program path is a real change: reinstall, not "already on".
    let mut moved = c.clone();
    moved.executable_path = "/bin/ls".into();
    assert!(!turn_on(&moved, &launchctl, false, &quiet).await.unwrap().already_on);
    assert_eq!(launchctl.count("bootstrap"), 2);
}

/// A helper a Swift release installed (`fast-ios _agent`) is replaced by
/// the daemon: booted out, rewritten, bootstrapped and checked loaded.
#[tokio::test]
async fn upgrades_a_swift_helper() {
    let _g = state_lock().await;
    ready();
    let (set, _s) = temp_set();
    let (c, _r) = config(set.clone(), "/bin/sh");
    let mut swift = c.clone();
    swift.helper_arguments = vec![LEGACY_AGENT_ARGUMENT.into()];
    install_agent(&swift).unwrap();
    let launchctl = FakeLaunchctl::default();
    launchctl.load(&c.service());
    assert!(status(&c, &launchctl).await.runs_legacy_agent);
    assert!(!is_installed_as_configured(&c));

    let r = turn_on(&c, &launchctl, false, &quiet).await.unwrap();
    assert!(!r.already_on);
    let verbs: Vec<String> = launchctl.calls().into_iter().map(|c| c[0].clone()).filter(|v| v != "list").collect();
    assert_eq!(verbs, ["print", "bootout", "bootstrap", "print"]);
    assert_eq!(plist_args(&c), ["/bin/sh", "daemon", "--set", set.as_deref().unwrap()]);
    let s = status(&c, &launchctl).await;
    assert!(s.agent_loaded && !s.runs_legacy_agent);
    // The next `on` finds it as configured.
    assert!(turn_on(&c, &launchctl, false, &quiet).await.unwrap().already_on);
}

/// The plist is the one the Swift helper wrote, byte for byte, apart from
/// the arguments the daemon takes.
#[test]
fn plist_matches_the_swift_file() {
    let mut c = AutoModeConfig::new("/Users/USER/.local/bin/fast-ios", DEFAULT_LABEL_FOR_TEST, None);
    // Rendered, not installed: a Mac refuses to create /Users/USER.
    c.log_file = PathBuf::from("/Users/USER/Library/Logs/fast-ios.log");
    c.helper_arguments = vec![LEGACY_AGENT_ARGUMENT.into()];
    let ours = String::from_utf8(agent_plist_xml(&c).unwrap()).unwrap();
    let golden = std::fs::read_to_string(repo_file("tests/golden/swift/state/extra/dev.fast-ios.auto.plist")).unwrap();
    assert_eq!(ours, golden);

    c.helper_arguments = DAEMON_ARGUMENTS.iter().map(|s| s.to_string()).collect();
    c.state_dir = Some("/tmp/state".into());
    let d = agent_plist(&c);
    let keys: Vec<&String> = d.keys().collect();
    assert_eq!(keys[0], "EnvironmentVariables");
    let args: Vec<&str> =
        d.get("ProgramArguments").unwrap().as_array().unwrap().iter().map(|v| v.as_string().unwrap()).collect();
    assert_eq!(args, ["/Users/USER/.local/bin/fast-ios", "daemon"]);
}

const DEFAULT_LABEL_FOR_TEST: &str = agent_ids::DEFAULT_LABEL;

/// The general profile keeps the common services, and what heal learned.
#[test]
fn general_profile_keeps_common_and_learned() {
    let _g = crate::testutil::state_lock_blocking();
    ready();
    let app = format!("dev.fastios.general-{}", uuid::Uuid::new_v4());
    heal_store::learn(
        fios_core::model::LearnedService {
            label: "com.apple.healthd".into(),
            mach_service: "com.apple.healthd.server".into(),
            evidence: "line".into(),
            learned_at: fios_host::clock::now(),
            udid: "U".into(),
        },
        &app,
    )
    .unwrap();
    let p = general_profile();
    assert_eq!(p.name, "general");
    assert_eq!(p.keep["com.apple.apsd"], ["general profile: push notifications"]);
    assert_eq!(p.keep["com.apple.healthd"], [format!("heal learned it for {app}")]);
    assert!(!p.disable.contains(&"com.apple.healthd".to_string()));
    heal_store::forget(&app, None).unwrap();
}

/// A record with its own list keeps it; an older record gets the general profile.
#[test]
fn profile_for_a_record() {
    let general = SlimProfile { name: "general".into(), app_path: None, keep: BTreeMap::new(), disable: vec![] };
    let mut rec = fios_core::model::DeviceRecord {
        profile_name: "auto: MyApp.app".into(),
        app_path: Some("/x/MyApp.app".into()),
        disabled_count: 2,
        updated_at: fios_host::clock::now(),
        disabled: Some(vec!["b".into(), "a".into()]),
    };
    let p = profile_for(Some(&rec), &general);
    assert_eq!((p.name.as_str(), p.disable.clone()), ("auto: MyApp.app", vec!["a".to_string(), "b".into()]));
    rec.disabled = None;
    assert_eq!(profile_for(Some(&rec), &general), general);
    assert_eq!(profile_for(None, &general), general);
}

/// A simulator fake: `list devices` answers `devices`, print-disabled answers `live`.
fn sim_mac(devices: Vec<SimDevice>, live: &'static str) -> FakeMac {
    let json = devices_json(&devices);
    FakeMac::new(move |cmd| {
        let has = |w: &str| cmd.iter().any(|a| a == w);
        if has("list") && has("devices") {
            (0, json.clone())
        } else if has("print-disabled") {
            (0, live.into())
        } else {
            (0, String::new())
        }
    })
}

/// Turning on makes stopped simulators light, counts light ones, and makes
/// a running full one light in place; turning off makes them full again.
#[tokio::test]
async fn on_and_off_change_the_simulators() {
    let _g = state_lock().await;
    ready();
    let (stopped, light, running) = (fake_udid(), fake_udid(), fake_udid());
    let mut devices = vec![device(&stopped, "Shutdown"), device(&light, "Shutdown"), device(&running, "Booted")];
    devices[0].name = "Stopped".into();
    devices[1].name = "Light".into();
    devices[2].name = "Running".into();
    let general = general_profile();
    disabled_store::apply(&light, &general.disable_set()).unwrap();
    state_store::record(&light, &general).unwrap();
    let mac = sim_mac(devices.clone(), "");
    let (set, _s) = temp_set();
    let (c, _r) = config(set, "/bin/sh");
    let launchctl = FakeLaunchctl::default();
    let logged = Mutex::new(Vec::new());
    let r = mac.run(turn_on(&c, &launchctl, true, &|l| logged.lock().unwrap().push(l.to_string()))).await.unwrap();
    assert_eq!(r.made_light, ["Stopped"]);
    assert_eq!(r.already_light, 1);
    assert_eq!(r.made_light_running, ["Running"]);
    assert!(r.running_left_alone.is_empty());
    assert_eq!(*logged.lock().unwrap(), ["Making Running light now, without restarting it…"]);
    assert!(disabled_store::disabled_labels(&stopped).iter().any(|l| catalog::is_slimmable(l)));
    assert!(state_store::load().devices.contains_key(&running));
    let json = fios_core::json::to_string(&OnOutput::from(&r)).unwrap();
    assert!(json.starts_with(r#"{"agentLabel":"#) && json.contains(r#""on":true"#));

    // The plan for off: stopped ones change, the running one gets its services back.
    let p = mac.run(plan(false, &c, &launchctl, true)).await;
    assert_eq!(p.would_change, ["Light", "Stopped"]);
    assert!(p.changes_agent);

    let off = mac.run(turn_off(&c, &launchctl, true)).await.unwrap();
    assert!(off.agent_removed);
    assert_eq!(off.made_full, ["Light", "Stopped"]);
    assert!(off.running_full_after_restart.is_empty(), "the fake's running one stored no overrides");
    assert!(disabled_store::disabled_labels(&stopped).is_empty());
    let state = state_store::load();
    assert!(!state.devices.contains_key(&stopped) && !state.devices.contains_key(&light));
    let json = fios_core::json::to_string(&OffAutoOutput::from(&off)).unwrap();
    assert!(json.contains(r#""on":false"#));
    for u in [&stopped, &light, &running] {
        disabled_store::remove(u);
        let _ = state_store::forget(u);
    }
}

/// A running simulator made full by `off` gets one enable per label, and is
/// remembered as light until its restart.
#[tokio::test]
async fn off_turns_a_running_simulators_services_back_on() {
    let _g = state_lock().await;
    ready();
    let udid = fake_udid();
    disabled_store::apply(&udid, &["com.apple.tipsd".to_string(), "com.apple.newsd".to_string()].into()).unwrap();
    let mac = sim_mac(vec![device(&udid, "Booted")], "");
    let r = mac.run(make_simulators_full(true)).await.unwrap();
    assert_eq!(r.running_full_after_restart, ["Test iPhone"]);
    let enables: BTreeSet<String> = mac
        .calls()
        .into_iter()
        .filter(|c| c.contains(&"enable".to_string()))
        .map(|c| c.last().unwrap().clone())
        .collect();
    assert_eq!(enables, ["system/com.apple.newsd".to_string(), "system/com.apple.tipsd".to_string()].into());
    assert!(state_store::load().full_after_restart.unwrap().contains_key(&udid));
    state_store::update(|s| s.full_after_restart = None).unwrap();
    disabled_store::remove(&udid);
}

/// The helper writes lost overrides again for a recorded stopped simulator,
/// makes a recorded running full one light in place, and leaves
/// unrecorded simulators alone.
#[tokio::test]
async fn restores_lost_light() {
    let _g = state_lock().await;
    ready();
    let (stopped, running, unknown) = (fake_udid(), fake_udid(), fake_udid());
    let general = general_profile();
    state_store::record(&stopped, &general).unwrap();
    state_store::record(&running, &general).unwrap();
    let devices = vec![device(&stopped, "Shutdown"), device(&running, "Booted"), device(&unknown, "Shutdown")];
    let mac = sim_mac(devices.clone(), "");
    let logged = Mutex::new(Vec::new());
    let made = mac.run(restore_lost_light(&devices, &|l| logged.lock().unwrap().push(l.to_string()))).await;
    assert_eq!(made, [stopped.clone(), running.clone()]);
    let lines = logged.into_inner().unwrap();
    assert!(lines[0].starts_with(&format!("{stopped}: its light settings were gone")));
    assert!(lines[1].starts_with(&format!("{running}: was running full; made light without a restart (")));
    assert!(disabled_store::disabled_labels(&unknown).is_empty());
    // Light already: nothing to do.
    assert!(mac.run(restore_lost_light(&devices[..1], &quiet)).await.is_empty());
    for u in [&stopped, &running] {
        disabled_store::remove(u);
        let _ = state_store::forget(u);
    }
}

/// A new stopped simulator is made light before its first start and the
/// event says so; one already booting is left alone.
#[tokio::test]
async fn new_simulators_are_made_light() {
    let _g = state_lock().await;
    ready();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let helper = Helper::new(Arc::new(move |e| sink.lock().unwrap().push(e)));
    let udid = fake_udid();
    let off = helper.on_new_device(&NewDevice { udid: udid.clone(), folder: PathBuf::new(), is_shutdown: true });
    assert!(off.unwrap() > 0);
    assert!(
        helper.on_new_device(&NewDevice { udid: fake_udid(), folder: PathBuf::new(), is_shutdown: false }).is_none()
    );
    let lines: Vec<String> = events.lock().unwrap().iter().filter_map(HelperEvent::log_line).collect();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with(&format!("{udid}: new simulator made light before its first start (")));
    assert!(state_store::load().devices.contains_key(&udid));
    disabled_store::remove(&udid);
    let _ = state_store::forget(&udid);
}

/// Heal events reach the log only when they changed something or hit the cap.
#[test]
fn heal_events_in_the_log() {
    let mut e = HealEvent::new("repaired", "U", "com.example.myapp");
    e.label = Some("com.apple.assetsd".into());
    e.why = Some("why".into());
    let ev = HelperEvent::Heal { udid: "U".into(), event: Box::new(e.clone()) };
    assert_eq!(ev.log_line().as_deref(), Some("U: repaired com.apple.assetsd for com.example.myapp: why"));
    e.event = "healing".into();
    assert_eq!(HelperEvent::Heal { udid: "U".into(), event: Box::new(e) }.log_line(), None);
    assert!(timestamped("x").ends_with("Z x"));
}

/// The pool trimmer is called with a log that reaches the event sink.
#[tokio::test]
async fn trims_through_the_injected_trimmer() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let helper = Helper::new(Arc::new(move |e| sink.lock().unwrap().push(e)));
    fn trimmer<'a>(log: Log<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move { log("shut down an idle simulator") })
    }
    helper.trim_pool(&trimmer).await;
    assert_eq!(*events.lock().unwrap(), [HelperEvent::Log("shut down an idle simulator".into())]);
}

/// A light running simulator gets a healer; the healer follows its log
/// and ends with it.
#[tokio::test]
async fn heals_running_light_simulators_once() {
    let _g = state_lock().await;
    ready();
    let udid = fake_udid();
    state_store::record(&udid, &general_profile()).unwrap();
    let json = devices_json(&[device(&udid, "Booted")]);
    let mac = FakeMac::new(move |cmd| {
        let has = |w: &str| cmd.iter().any(|a| a == w);
        if has("devices") {
            (0, json.clone())
        } else if has("runtimes") {
            (0, r#"{"runtimes":[{"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-27-0","runtimeRoot":"/nonexistent"}]}"#.into())
        } else {
            (0, String::new())
        }
    });
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let helper = Helper::new(Arc::new(move |e| sink.lock().unwrap().push(e)));
    let started = mac.run(helper.heal_running()).await;
    assert_eq!(started, std::slice::from_ref(&udid));
    for _ in 0..100 {
        if !helper.healing(&udid).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!helper.healing(&udid).await, "the healer ends when the log stream does");
    let kinds: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .map(|e| match e {
            HelperEvent::Heal { event, .. } => event.event.clone(),
            HelperEvent::Log(l) => l.clone(),
        })
        .collect();
    assert_eq!(kinds, ["healing", "stopped"]);
    let _ = state_store::forget(&udid);
}

struct CountingTrimmer(Mutex<usize>);

impl PoolTrimmer for CountingTrimmer {
    fn trim_idle<'a>(&'a self, _log: Log<'a>) -> BoxFuture<'a, ()> {
        *self.0.lock().unwrap() += 1;
        Box::pin(async {})
    }
}

/// A tick runs every part once, then only what is due; the wait is the
/// shortest interval left.
#[tokio::test]
async fn tick_runs_what_is_due() {
    let _g = state_lock().await;
    ready();
    pending_light::clear();
    let mac = sim_mac(vec![], "");
    let trimmer = CountingTrimmer(Mutex::new(0));
    let helper = Helper::new(Arc::new(|_| {}));
    let wait = mac.run(helper.tick(&trimmer)).await;
    assert_eq!(*trimmer.0.lock().unwrap(), 1);
    assert!(wait <= HEAL_INTERVAL && wait > Duration::from_secs(4), "{wait:?}");
    mac.run(helper.tick(&trimmer)).await;
    assert_eq!(*trimmer.0.lock().unwrap(), 1, "the trim is not due again for a minute");
}
