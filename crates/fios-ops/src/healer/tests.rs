//! Heal: log line to launchd label, with cool-down and cap.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use super::*;
use crate::testutil::{FakeMac, device, fake_udid, ready, repo_file, state_lock};

fn map() -> ServiceMap {
    let mut m = ServiceMap::default();
    for (mach, label) in [
        ("com.apple.photos.service", "com.apple.assetsd"),
        ("com.apple.assetsd", "com.apple.assetsd"),
        ("com.apple.contactsd", "com.apple.contactsd"),
        ("com.apple.healthd.server", "com.apple.healthd"),
    ] {
        m.label_for_mach.insert(mach.into(), label.into());
    }
    m
}

fn lines() -> Vec<String> {
    std::fs::read_to_string(repo_file("tests/FastIOSCoreTests/Fixtures/heal-log.txt"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn fail(service: &str) -> Failure {
    Failure { process: "Probe".into(), mach_service: service.into(), line: "line".into() }
}

fn set(labels: &[&str]) -> BTreeSet<String> {
    labels.iter().map(|s| s.to_string()).collect()
}

fn now() -> Date {
    fios_host::clock::now()
}

fn secs(n: i64) -> chrono::Duration {
    chrono::Duration::seconds(n)
}

/// Each known failure line yields its Mach service, only from watched processes.
#[test]
fn parse_lines() {
    let lines = lines();
    let probe = set(&["Probe"]);
    assert_eq!(failure(&lines[0], Some(&probe)).unwrap().mach_service, "com.apple.photos.service");
    assert_eq!(failure(&lines[1], Some(&probe)).unwrap().mach_service, "com.apple.contactsd");
    assert!(failure(&lines[2], Some(&probe)).is_none(), "SpringBoard is not watched");
    assert_eq!(failure(&lines[2], Some(&set(&["SpringBoard"]))).unwrap().mach_service, "com.apple.apsd");
    assert!(failure(&lines[3], Some(&probe)).is_none(), "no failure in this line");
    assert!(failure("garbage", Some(&probe)).is_none());
    let f = failure(&lines[0], None).unwrap();
    assert_eq!(f.process, "Probe");
    assert_eq!(f.line, lines[0]);
}

/// The compact layout is checked piece by piece, like the Swift pattern.
#[test]
fn compact_line_shape() {
    let ok = b"2026-11-15 18:40:12.483 E  Probe[5695:10f90d9] [a:b] msg";
    assert_eq!(compact_line(ok), Some((&b"Probe"[..], &b"[a:b] msg"[..])));
    assert!(compact_line(b"2026-11-15  18:40:12.483 E Probe[1:a] m").is_none(), "two spaces after the date");
    assert!(compact_line(b"2026-11-15 18:40:12.483 E Probe[x:a] m").is_none(), "pid is digits");
    assert!(compact_line(b"2026-11-15 18:40:12.483 E Probe[1:g] m").is_none(), "thread id is hex");
    assert!(compact_line(b"2026-11-15 18:40:12.483 E Probe[1:a]m").is_none(), "a space after ]");
    assert!(compact_line(b"2026-11-15 18:40:12.483 E [1:a] m").is_none(), "a process name");
    assert_eq!(compact_line(b"d t L My App[1:a] m"), None, "process names have no spaces");
    assert_eq!(compact_line(b"d t L P[1:0x1f] "), Some((&b"P"[..], &b""[..])));
}

/// Every failure line fast-ios repaired on real Macs parses to the same
/// process and service again (the evidence in the Swift repairs.jsonl).
#[test]
fn recorded_evidence_parses_the_same() {
    let text = std::fs::read_to_string(repo_file("tests/golden/swift/state/app-support/repairs.jsonl")).unwrap();
    let mut parsed = 0;
    for line in text.lines() {
        let e: HealEvent = serde_json::from_str(line).unwrap();
        let evidence = e.evidence.unwrap();
        let (process, _) = compact_line(evidence.as_bytes()).unwrap();
        assert_eq!(Some(String::from_utf8_lossy(process).into_owned()), e.process);
        // Evidence is cut at 400 characters (then anonymised); a few cuts
        // fall before the service name.
        if !evidence.contains(e.mach_service.as_deref().unwrap()) {
            continue;
        }
        let f = failure(&evidence, None).unwrap_or_else(|| panic!("no failure in {evidence}"));
        assert_eq!(Some(f.process), e.process);
        assert_eq!(Some(f.mach_service), e.mach_service);
        assert_eq!(f.line, evidence);
        parsed += 1;
    }
    assert!(parsed >= 20, "{parsed}");
}

/// Lines split across chunks come out whole; CRLF and a last line without a newline too.
#[test]
fn splits_lines_across_chunks() {
    let mut s = LineSplitter::default();
    let mut out = Vec::new();
    for chunk in [&b"ab"[..], b"c\r\nd", b"e\n\nf"] {
        s.push(chunk, |l| out.push(String::from_utf8(l.to_vec()).unwrap()));
    }
    assert_eq!(out, ["abc", "de", ""]);
    assert_eq!(s.finish(), Some(b"f".to_vec()));
    assert_eq!(s.finish(), None);
}

/// A failure on a disabled service maps to its label and is repaired.
#[test]
fn repairs_disabled_service() {
    let mut d = HealDecider::new(Duration::from_secs(30), 10);
    let f = failure(&lines()[0], Some(&set(&["Probe"]))).unwrap();
    let decision = d.decide(&f, &map(), || set(&["com.apple.assetsd"]), now());
    assert_eq!(decision, Decision::Repair { label: "com.apple.assetsd".into() });
    assert_eq!(d.repairs(), 1);
}

/// A short service name resolves through the com.apple. prefix.
#[test]
fn short_name() {
    let mut d = HealDecider::new(Duration::from_secs(30), 10);
    let decision = d.decide(&fail("assetsd"), &map(), || set(&["com.apple.assetsd"]), now());
    assert_eq!(decision, Decision::Repair { label: "com.apple.assetsd".into() });
}

/// The same service is not retried within the cool-down, and is after it.
#[test]
fn cool_down() {
    let mut d = HealDecider::new(Duration::from_secs(30), 10);
    let t0 = now();
    let f = fail("com.apple.photos.service");
    let repair = Decision::Repair { label: "com.apple.assetsd".into() };
    assert_eq!(d.decide(&f, &map(), || set(&["com.apple.assetsd"]), t0), repair);
    let mut read = false;
    let decision = d.decide(
        &f,
        &map(),
        || {
            read = true;
            set(&["com.apple.assetsd"])
        },
        t0 + secs(29),
    );
    assert_eq!(decision, Decision::Silent);
    assert!(!read, "a cooling-down label does not read the store");
    assert_eq!(d.decide(&f, &map(), || set(&["com.apple.assetsd"]), t0 + secs(31)), repair);
    assert_eq!(d.repairs(), 2);
}

/// After the cap, further services are reported once and not repaired.
#[test]
fn cap() {
    let mut d = HealDecider::new(Duration::from_secs(30), 1);
    let all = || set(&["com.apple.assetsd", "com.apple.contactsd", "com.apple.healthd"]);
    let t = now();
    assert_eq!(
        d.decide(&fail("com.apple.photos.service"), &map(), all, t),
        Decision::Repair { label: "com.apple.assetsd".into() }
    );
    let Decision::CapReached { label, why } = d.decide(&fail("com.apple.contactsd"), &map(), all, t) else {
        panic!("expected cap-reached")
    };
    assert_eq!(label, "com.apple.contactsd");
    assert!(why.contains("--max-repairs"));
    assert_eq!(d.decide(&fail("com.apple.contactsd"), &map(), all, t + secs(60)), Decision::Silent);
    assert!(
        matches!(d.decide(&fail("com.apple.healthd.server"), &map(), all, t), Decision::CapReached { .. }),
        "each label is reported once"
    );
    assert_eq!(d.repairs(), 1);
}

/// A service that is not disabled is ignored, reported once.
#[test]
fn not_disabled() {
    let mut d = HealDecider::new(Duration::from_secs(30), 10);
    let f = fail("com.apple.contactsd");
    let Decision::Ignore { label, why } = d.decide(&f, &map(), BTreeSet::new, now()) else {
        panic!("expected ignore")
    };
    assert_eq!(label.as_deref(), Some("com.apple.contactsd"));
    assert!(why.contains("not disabled"));
    assert_eq!(d.decide(&f, &map(), BTreeSet::new, now()), Decision::Silent);
    assert_eq!(d.repairs(), 0);
}

/// A service fast-ios does not manage is ignored without a label.
#[test]
fn unknown_service() {
    let mut d = HealDecider::new(Duration::from_secs(30), 10);
    let f = fail("com.example.vendor.daemon");
    let Decision::Ignore { label: None, why } = d.decide(&f, &map(), BTreeSet::new, now()) else {
        panic!("expected ignore with no label")
    };
    assert!(why.contains("not a service fast-ios turns off"));
    assert_eq!(d.decide(&f, &map(), BTreeSet::new, now()), Decision::Silent);
}

/// Reads `simctl listapps` in its old-style plist form; only user apps count.
#[test]
fn reads_user_apps() {
    let text = br#"{
    "com.apple.Preferences" = { ApplicationType = System; CFBundleExecutable = Preferences; };
    "dev.fastios.probe" = { ApplicationType = User; CFBundleExecutable = Probe; };
}"#;
    let apps = parse_user_apps(text).unwrap();
    assert_eq!(apps, BTreeMap::from([("Probe".to_string(), "dev.fastios.probe".to_string())]));
}

/// The bundle id and executable come from Info.plist; a missing executable
/// falls back to the bundle name.
#[test]
fn identity_from_info_plist() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("Probe.app");
    std::fs::create_dir_all(&app).unwrap();
    let mut d = plist::Dictionary::new();
    d.insert("CFBundleIdentifier".into(), "dev.fastios.probe".into());
    plist::Value::Dictionary(d).to_file_xml(app.join("Info.plist")).unwrap();
    assert_eq!(identity_of(&app).unwrap(), ("dev.fastios.probe".into(), "Probe".into()));
    let e = identity_of(&tmp.path().join("None.app")).unwrap_err();
    assert_eq!(e.code(), "app");
    assert!(e.to_string().ends_with("has no readable Info.plist with a bundle identifier."));
}

/// A runtime root with the job plists of the three services the fixture names.
fn runtime_root() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let daemons = tmp.path().join("System/Library/LaunchDaemons");
    std::fs::create_dir_all(&daemons).unwrap();
    for (label, mach) in [
        ("com.apple.assetsd", "com.apple.photos.service"),
        ("com.apple.contactsd", "com.apple.contactsd"),
        ("com.apple.apsd", "com.apple.apsd"),
    ] {
        let mut services = plist::Dictionary::new();
        services.insert(mach.into(), plist::Value::Boolean(true));
        let mut job = plist::Dictionary::new();
        job.insert("Label".into(), label.into());
        job.insert("MachServices".into(), plist::Value::Dictionary(services));
        plist::Value::Dictionary(job).to_file_xml(daemons.join(format!("{label}.plist"))).unwrap();
    }
    tmp
}

/// A fake Mac whose `log stream` prints `log` and whose launchctl agrees to everything.
fn healing_mac(root: &Path, log: String, launchctl_print_status: i32) -> FakeMac {
    let root = root.display().to_string();
    FakeMac::new(move |cmd| {
        let args = &cmd[1..];
        let has = |w: &str| args.iter().any(|a| a == w);
        if has("runtimes") {
            let json = serde_json::json!({"runtimes": [{
                "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0", "runtimeRoot": root,
            }]});
            return (0, json.to_string());
        }
        if has("log") && has("stream") {
            return (0, log.clone());
        }
        if has("listapps") {
            return (0, r#"{ "dev.fastios.probe" = { ApplicationType = User; CFBundleExecutable = Probe; }; }"#.into());
        }
        if has("print") {
            return (launchctl_print_status, String::new());
        }
        (0, String::new())
    })
}

fn summary(events: &[HealEvent]) -> Vec<String> {
    events
        .iter()
        .map(|e| format!("{} {} {}", e.event, e.label.as_deref().unwrap_or("-"), e.bundle_identifier))
        .collect()
}

/// The whole recorded log, replayed through `heal` for one app: exactly the
/// app's two failures are repaired, in log order, learned and recorded;
/// SpringBoard's push failure is not the app's.
#[tokio::test]
async fn replays_the_recorded_log_for_one_app() {
    let _g = state_lock().await;
    ready();
    let udid = fake_udid();
    let off: BTreeSet<String> = set(&["com.apple.assetsd", "com.apple.contactsd", "com.apple.apsd"]);
    disabled_store::apply(&udid, &off).unwrap();
    let root = runtime_root();
    let log = lines().join("\n") + "\n";
    let mac = healing_mac(root.path(), log, 0);
    let events = Mutex::new(Vec::new());
    let options = HealOptions::default();
    mac.run(run(&device(&udid, "Booted"), "dev.fastios.probe", "Probe", &options, &|e| {
        events.lock().unwrap().push(e)
    }))
    .await
    .unwrap();
    let events = events.into_inner().unwrap();
    assert_eq!(
        summary(&events),
        [
            "healing - dev.fastios.probe",
            "repaired com.apple.assetsd dev.fastios.probe",
            "repaired com.apple.contactsd dev.fastios.probe",
            "stopped - dev.fastios.probe",
        ]
    );
    assert_eq!(
        events[0].why.as_deref(),
        Some("following the log of Probe; cool-down 30 s, at most 10 repairs")
    );
    let repaired = &events[1];
    assert_eq!(repaired.mach_service.as_deref(), Some("com.apple.photos.service"));
    assert_eq!(repaired.process.as_deref(), Some("Probe"));
    assert_eq!(repaired.saved_to_profile, Some(true));
    assert!(repaired.repair_ms.is_some());
    assert_eq!(
        repaired.why.as_deref(),
        Some(
            "Probe failed to reach com.apple.photos.service, served by com.apple.assetsd, which fast-ios had turned off"
        )
    );
    assert_eq!(events[3].why.as_deref(), Some("turned on 2 service(s)"));

    // The log was followed with the predicate for the app, and each repair
    // enabled, bootstrapped and checked its job.
    let calls = mac.calls();
    let stream = calls.iter().find(|c| c.contains(&"stream".to_string())).unwrap();
    assert_eq!(stream.last().map(String::as_str), Some("process == \"Probe\""));
    let launchctl: Vec<String> = calls
        .iter()
        .filter_map(|c| c.iter().position(|a| a == "launchctl").map(|i| c[i + 1..].join(" ")))
        .collect();
    let plist = root.path().join("System/Library/LaunchDaemons/com.apple.assetsd.plist");
    assert_eq!(launchctl[0], "enable system/com.apple.assetsd");
    assert_eq!(launchctl[1], format!("bootstrap system {}", plist.display()));
    assert_eq!(launchctl[2], "print system/com.apple.assetsd");
    assert_eq!(launchctl[3], "enable system/com.apple.contactsd");
    assert_eq!(launchctl.len(), 6);

    // Learned for the app and recorded in repairs.jsonl.
    let learned = heal_store::learned_for("dev.fastios.probe");
    assert!(learned.contains_key("com.apple.assetsd") && learned.contains_key("com.apple.contactsd"));
    let recorded = heal_store::repairs(Some(&udid), None, 100);
    assert_eq!(summary(&recorded), summary(&events[1..3]));
    heal_store::forget("dev.fastios.probe", None).unwrap();
    disabled_store::remove(&udid);
}

/// The recorded log twice over, healing every user app with one repair
/// allowed: the first failure is repaired, the second app failure hits the
/// cap (reported once), repeats are silent, and SpringBoard is no user app.
#[tokio::test]
async fn replays_twice_for_user_apps_with_a_cap() {
    let _g = state_lock().await;
    ready();
    let udid = fake_udid();
    disabled_store::apply(&udid, &set(&["com.apple.assetsd", "com.apple.contactsd"])).unwrap();
    let root = runtime_root();
    let once = lines().join("\n") + "\n";
    let mac = healing_mac(root.path(), format!("{once}{once}"), 0);
    let events = Mutex::new(Vec::new());
    let options = HealOptions { max_repairs: 1, ..Default::default() };
    mac.run(run_for_user_apps(&device(&udid, "Booted"), &options, &|e| events.lock().unwrap().push(e)))
        .await
        .unwrap();
    let events = events.into_inner().unwrap();
    assert_eq!(
        summary(&events),
        [
            "healing - user apps",
            "repaired com.apple.assetsd dev.fastios.probe",
            "cap-reached com.apple.contactsd dev.fastios.probe",
            "stopped - user apps",
        ]
    );
    assert_eq!(events[0].process, None);
    assert!(events[0].why.as_deref().unwrap().starts_with("following the log of every installed app;"));
    let stream = mac.calls().into_iter().find(|c| c.contains(&"stream".to_string())).unwrap();
    assert_eq!(stream.last().map(String::as_str), Some(USER_APPS_PREDICATE));
    assert_eq!(mac.calls().iter().filter(|c| c.contains(&"listapps".to_string())).count(), 1);
    heal_store::forget("dev.fastios.probe", None).unwrap();
    disabled_store::remove(&udid);
}

/// A job launchd does not load is a repair-failed event with the reason,
/// recorded, and nothing is learned.
#[tokio::test]
async fn a_job_that_does_not_load_is_a_failed_repair() {
    let _g = state_lock().await;
    ready();
    let udid = fake_udid();
    disabled_store::apply(&udid, &set(&["com.apple.assetsd"])).unwrap();
    let root = runtime_root();
    let mac = healing_mac(root.path(), lines()[0].clone(), 113);
    let events = Mutex::new(Vec::new());
    mac.run(run(&device(&udid, "Booted"), "dev.fastios.fail", "Probe", &HealOptions::default(), &|e| {
        events.lock().unwrap().push(e)
    }))
    .await
    .unwrap();
    let events = events.into_inner().unwrap();
    assert_eq!(events[1].event, "repair-failed");
    assert_eq!(events[1].why.as_deref(), Some("com.apple.assetsd is enabled but launchd did not load it."));
    assert_eq!(events[1].saved_to_profile, None);
    assert!(heal_store::learned_for("dev.fastios.fail").is_empty());
    assert_eq!(heal_store::repairs(Some(&udid), None, 10).len(), 1);
    disabled_store::remove(&udid);
}

/// A simulator that is not running is refused before anything starts.
#[tokio::test]
async fn refuses_a_stopped_simulator() {
    let mac = FakeMac::new(|_| (0, String::new()));
    let e = mac
        .run(run(&device("X", "Shutdown"), "b", "P", &HealOptions::default(), &|_| {}))
        .await
        .unwrap_err();
    assert_eq!(e.to_string(), "Test iPhone is not running. Start it first, then run heal again.");
    assert!(mac.calls().is_empty());
}

/// The text lines `heal` prints.
#[test]
fn event_lines() {
    let mut e = HealEvent::new("repaired", "U", "b");
    e.time = "T".into();
    e.label = Some("L".into());
    e.repair_ms = Some(12);
    e.why = Some("why".into());
    assert_eq!(event_line(&e), "T repaired L in 12 ms: why");
    e.event = "repair-failed".into();
    assert_eq!(event_line(&e), "T could not turn on L: why");
    e.event = "stopped".into();
    e.label = None;
    assert_eq!(event_line(&e), "T stopped: why");
}

/// The repairs output against the Swift golden: same events, same learned map.
#[tokio::test]
async fn repairs_output_matches_the_swift_golden() {
    let _g = state_lock().await;
    let state = ready();
    let golden = repo_file("tests/golden/swift/state/app-support");
    let saved: Vec<(PathBuf, Option<Vec<u8>>)> = ["learned.json", "repairs.jsonl"]
        .iter()
        .map(|f| (state.join(f), std::fs::read(state.join(f)).ok()))
        .collect();
    std::fs::create_dir_all(&state).unwrap();
    for f in ["learned.json", "repairs.jsonl"] {
        std::fs::copy(golden.join(f), state.join(f)).unwrap();
    }
    let out = fios_core::json::to_string_pretty(&repairs(None, None, None)).unwrap();
    let expected = std::fs::read_to_string(repo_file("tests/golden/swift/json/repairs.json")).unwrap();
    for (path, bytes) in saved {
        match bytes {
            Some(b) => std::fs::write(path, b).unwrap(),
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    // Compared as JSON: the anonymised bundle ids no longer sort as captured.
    let out: serde_json::Value = serde_json::from_str(&out).unwrap();
    let expected: serde_json::Value = serde_json::from_str(&expected).unwrap();
    assert_eq!(out, expected);
}
