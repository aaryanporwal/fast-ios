//! The fake Mac through `fios_host::shell::run`, as engine code sees it.

use std::collections::BTreeMap;
use std::time::Duration;

use fios_core::FiosError;
use fios_fake::*;
use fios_host::shell::{Cmd, run, xcrun};
use serde_json::Value;

fn mac() -> FakeMac {
    FakeMac::builder().timings(Timings::instant()).build()
}

async fn simctl(args: &[&str]) -> Result<fios_host::ShellResult, FiosError> {
    xcrun(std::iter::once("simctl").chain(args.iter().copied())).await
}

async fn simctl_unchecked(args: &[&str]) -> fios_host::ShellResult {
    run(Cmd::new("/usr/bin/xcrun").arg("simctl").args(args.iter().copied()).unchecked()).await.unwrap()
}

/// What Simctl.swift decodes from `list devices -j`.
fn parse_devices(json: &str) -> Vec<(String, String, String, bool, String)> {
    let v: Value = serde_json::from_str(json).unwrap();
    let mut out = Vec::new();
    for (runtime, entries) in v["devices"].as_object().unwrap() {
        for e in entries.as_array().unwrap() {
            out.push((
                e["udid"].as_str().unwrap().to_string(),
                e["name"].as_str().unwrap().to_string(),
                e["state"].as_str().unwrap().to_string(),
                e["isAvailable"].as_bool().unwrap_or(true),
                runtime.clone(),
            ));
        }
    }
    out
}

#[tokio::test]
async fn device_lifecycle_through_simctl() {
    let mac = mac();
    mac.scope(async {
        let udid = simctl(&["create", "Test Phone", "iPhone 18 Pro", "iOS 27.0"]).await.unwrap().text();
        let udid = udid.trim().to_string();
        assert!(fios_host::process::is_uuid(&udid), "{udid}");

        let list = simctl(&["list", "devices", "-j"]).await.unwrap().text();
        let devices = parse_devices(&list);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].1, "Test Phone");
        assert_eq!(devices[0].2, "Shutdown");
        assert_eq!(devices[0].4, "com.apple.CoreSimulator.SimRuntime.iOS-27-0");
        // Every installed runtime is listed, even without devices.
        let v: Value = serde_json::from_str(&list).unwrap();
        assert!(v["devices"]["com.apple.CoreSimulator.SimRuntime.iOS-26-2"].as_array().unwrap().is_empty());

        simctl(&["boot", &udid]).await.unwrap();
        let again = simctl_unchecked(&["boot", &udid]).await;
        assert_eq!(again.status, 149);
        assert!(again.stderr.contains("Unable to boot device in current state: Booted"));
        let status = simctl(&["bootstatus", &udid, "-b"]).await.unwrap().text();
        assert!(status.contains("Device already booted"), "{status}");

        let list = simctl(&["list", "devices", "-j"]).await.unwrap().text();
        assert_eq!(parse_devices(&list)[0].2, "Booted");
        let v: Value = serde_json::from_str(&list).unwrap();
        let entry = &v["devices"]["com.apple.CoreSimulator.SimRuntime.iOS-27-0"][0];
        assert_eq!(entry["lastBootedAt"], "2026-12-03T05:00:00Z");

        simctl(&["shutdown", &udid]).await.unwrap();
        let again = simctl_unchecked(&["shutdown", &udid]).await;
        assert_eq!(again.status, 149);

        simctl(&["delete", &udid]).await.unwrap();
        let gone = simctl_unchecked(&["boot", &udid]).await;
        assert_eq!(gone.status, 164);
        assert_eq!(gone.stderr.trim(), format!("Invalid device: {udid}"));
        let e = simctl(&["boot", &udid]).await.unwrap_err();
        assert_eq!(e.code(), "command_failed");
    })
    .await;
}

#[tokio::test]
async fn create_refuses_bad_types_and_runtimes() {
    let mac = mac();
    mac.scope(async {
        let r = simctl_unchecked(&["create", "x", "Toaster"]).await;
        assert_eq!(r.status, 162);
        // iPhone 18 Pro does not run on iOS 26.2.
        let r = simctl_unchecked(&["create", "x", "iPhone 18 Pro", "iOS 26.2"]).await;
        assert_eq!(r.status, 162);
        let r = simctl(&["create", "x", "iPhone 17 Pro"]).await.unwrap();
        let udid = r.text().trim().to_string();
        assert_eq!(mac.device(&udid).unwrap().runtime, "com.apple.CoreSimulator.SimRuntime.iOS-27-0");
    })
    .await;
}

#[tokio::test]
async fn custom_sets_are_separate_and_must_exist() {
    let mac = mac();
    let set = mac.new_set_folder("agents");
    let set_s = set.to_string_lossy().to_string();
    mac.scope(async {
        let missing = simctl_unchecked(&["--set", "/definitely/not/here", "list", "devices", "-j"]).await;
        assert_ne!(missing.status, 0);
        let udid = simctl(&["--set", &set_s, "create", "Agent Phone", "iPhone 18"]).await.unwrap().text();
        let udid = udid.trim();
        let default = simctl(&["list", "devices", "-j"]).await.unwrap().text();
        assert!(parse_devices(&default).is_empty());
        let custom = simctl(&["--set", &set_s, "list", "devices", "-j"]).await.unwrap().text();
        assert_eq!(parse_devices(&custom)[0].0, udid);
        assert!(set.join(udid).join("device.plist").is_file());
    })
    .await;
}

#[tokio::test]
async fn overrides_are_read_at_boot_and_written_by_launchd_sim() {
    let mac = mac();
    let udid = mac.add_device("Phone", "iPhone 18 Pro", None);
    // fast-ios writes the overrides while the simulator is stopped.
    let mut entries = BTreeMap::new();
    entries.insert("com.apple.assetsd".to_string(), true);
    entries.insert("com.apple.searchd".to_string(), true);
    entries.insert("com.apple.SpringBoard".to_string(), false);
    mac.write_disabled(&udid, &entries);
    mac.scope(async {
        simctl(&["boot", &udid]).await.unwrap();
        let info = mac.device(&udid).unwrap();
        let loaded = info.loaded.unwrap();
        assert!(!loaded.contains("com.apple.assetsd"));
        assert!(loaded.contains("com.apple.contactsd"));
        assert!(loaded.contains("com.apple.SpringBoard"));

        // `print-disabled` in the shape Simctl.parseDisabled reads.
        let out = simctl(&["spawn", &udid, "launchctl", "print-disabled", "system"]).await.unwrap().text();
        assert!(out.starts_with("disabled services = {\n"));
        assert!(out.contains("\t\"com.apple.assetsd\" => disabled\n"));
        assert!(out.contains("\t\"com.apple.SpringBoard\" => enabled\n"));

        // LiveSlimmer: disable, then bootout (0 when it ran, 3 when not loaded).
        simctl(&["spawn", &udid, "launchctl", "disable", "system/com.apple.contactsd"]).await.unwrap();
        let r = simctl_unchecked(&["spawn", &udid, "launchctl", "bootout", "system/com.apple.contactsd"]).await;
        assert_eq!(r.status, 0);
        let r = simctl_unchecked(&["spawn", &udid, "launchctl", "bootout", "system/com.apple.assetsd"]).await;
        assert_eq!(r.status, 3);
        assert!(r.stderr.contains("No such process"));
        // launchd_sim wrote the store itself.
        assert_eq!(mac.disabled_on_disk(&udid).get("com.apple.contactsd"), Some(&true));
        assert_eq!(mac.disabled_on_disk(&udid).get("com.apple.assetsd"), Some(&true));

        // macOS empties /private/var/tmp; the running simulator keeps its copy…
        mac.wipe_var_tmp();
        assert!(mac.disabled_on_disk(&udid).is_empty());
        assert!(mac.device(&udid).unwrap().live_disabled.unwrap().contains("com.apple.assetsd"));
        // …and writes all of it back on the next change.
        simctl(&["spawn", &udid, "launchctl", "enable", "system/com.apple.searchd"]).await.unwrap();
        let disk = mac.disabled_on_disk(&udid);
        assert_eq!(disk.get("com.apple.assetsd"), Some(&true));
        assert_eq!(disk.get("com.apple.searchd"), Some(&false));

        // After a stop and a wipe, the next boot is full.
        simctl(&["shutdown", &udid]).await.unwrap();
        mac.wipe_var_tmp();
        simctl(&["boot", &udid]).await.unwrap();
        assert!(mac.device(&udid).unwrap().loaded.unwrap().contains("com.apple.assetsd"));
    })
    .await;
}

#[tokio::test]
async fn heal_flow_enable_bootstrap_print() {
    let mac = mac();
    let udid = mac.add_device("Phone", "iPhone 18 Pro", None);
    let mut entries = BTreeMap::new();
    entries.insert("com.apple.assetsd".to_string(), true);
    mac.write_disabled(&udid, &entries);
    mac.boot(&udid).unwrap();
    mac.scope(async {
        // ServiceMap: the runtime root from `list runtimes -j`, then the job plists.
        let rts: Value = serde_json::from_str(&simctl(&["list", "runtimes", "-j"]).await.unwrap().text()).unwrap();
        let rt = rts["runtimes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["identifier"] == "com.apple.CoreSimulator.SimRuntime.iOS-27-0")
            .unwrap();
        let root = std::path::PathBuf::from(rt["runtimeRoot"].as_str().unwrap());
        let plist_path = root.join("System/Library/LaunchDaemons/com.apple.assetsd.plist");
        let job = plist::Value::from_file(&plist_path).unwrap();
        let dict = job.as_dictionary().unwrap();
        assert_eq!(dict["Label"].as_string(), Some("com.apple.assetsd"));
        assert!(dict["MachServices"].as_dictionary().unwrap().contains_key("com.apple.photos.service"));
        assert!(rt["supportedDeviceTypes"].as_array().unwrap().iter().any(|t| t["name"] == "iPhone 18 Pro"));

        let plist_s = plist_path.to_string_lossy().to_string();
        let r = simctl_unchecked(&["spawn", &udid, "launchctl", "print", "system/com.apple.assetsd"]).await;
        assert_eq!(r.status, 113);
        let r = simctl_unchecked(&["spawn", &udid, "launchctl", "bootstrap", "system", &plist_s]).await;
        assert_eq!(r.status, 119, "disabled jobs do not bootstrap");
        simctl(&["spawn", &udid, "launchctl", "enable", "system/com.apple.assetsd"]).await.unwrap();
        simctl(&["spawn", &udid, "launchctl", "bootstrap", "system", &plist_s]).await.unwrap();
        let r = simctl_unchecked(&["spawn", &udid, "launchctl", "bootstrap", "system", &plist_s]).await;
        assert_eq!(r.status, 5);
        let r = simctl(&["spawn", &udid, "launchctl", "print", "system/com.apple.assetsd"]).await.unwrap();
        assert!(r.text().contains("state = running"));
        assert_eq!(mac.disabled_on_disk(&udid).get("com.apple.assetsd"), Some(&false));
    })
    .await;
}

#[tokio::test]
async fn spawn_needs_a_booted_simulator() {
    let mac = mac();
    let udid = mac.add_device("Phone", "iPhone 18 Pro", None);
    mac.scope(async {
        let r = simctl_unchecked(&["spawn", &udid, "launchctl", "print-disabled", "system"]).await;
        assert_eq!(r.status, 149);
        assert!(r.stderr.contains("current state: Shutdown"));
        let r = simctl_unchecked(&["io", "booted", "screenshot", "/tmp/x.png"]).await;
        assert_eq!(r.status, 149);
        assert!(r.stderr.contains("No devices are booted"));
    })
    .await;
}

#[tokio::test]
async fn apps_privacy_screenshot() {
    let mac = mac();
    let udid = mac.add_device("Phone", "iPhone 18 Pro", None);
    mac.boot(&udid).unwrap();
    let app_dir = mac.root().join("build/MyApp.app");
    std::fs::create_dir_all(&app_dir).unwrap();
    let mut info = plist::Dictionary::new();
    info.insert("CFBundleIdentifier".into(), "com.example.myapp".into());
    info.insert("CFBundleExecutable".into(), "MyApp".into());
    plist::Value::Dictionary(info).to_file_xml(app_dir.join("Info.plist")).unwrap();
    let app = app_dir.to_string_lossy().to_string();
    let shot = mac.root().join("shot.png");
    let shot_s = shot.to_string_lossy().to_string();
    mac.scope(async {
        let r = simctl_unchecked(&["launch", &udid, "com.example.myapp"]).await;
        assert_eq!(r.status, 4);
        simctl(&["install", &udid, &app]).await.unwrap();
        let out = simctl(&["launch", &udid, "com.example.myapp"]).await.unwrap().text();
        assert!(out.starts_with("com.example.myapp: "), "{out}");

        // listapps prints an OpenStep plist; the plist crate reads it.
        let apps = simctl(&["listapps", &udid]).await.unwrap();
        let parsed = plist::Value::from_reader(std::io::Cursor::new(apps.stdout)).unwrap();
        let d = parsed.as_dictionary().unwrap();
        let mine = d["com.example.myapp"].as_dictionary().unwrap();
        assert_eq!(mine["ApplicationType"].as_string(), Some("User"));
        assert_eq!(mine["CFBundleExecutable"].as_string(), Some("MyApp"));
        assert_eq!(d["com.apple.mobilesafari"].as_dictionary().unwrap()["ApplicationType"].as_string(), Some("System"));

        let container = simctl(&["get_app_container", &udid, "com.example.myapp", "app"]).await.unwrap().text();
        assert!(container.trim().ends_with("/MyApp.app"));

        simctl(&["privacy", &udid, "grant", "photos", "com.example.myapp"]).await.unwrap();
        let r = simctl_unchecked(&["privacy", &udid, "grant", "telepathy", "com.example.myapp"]).await;
        assert_ne!(r.status, 0);

        let r = simctl(&["io", &udid, "screenshot", "--type=png", &shot_s]).await.unwrap();
        assert!(r.stderr.contains("Wrote screenshot to:"));
        assert_eq!(std::fs::read(&shot).unwrap(), TINY_PNG);

        simctl(&["terminate", &udid, "com.example.myapp"]).await.unwrap();
        let r = simctl_unchecked(&["terminate", &udid, "com.example.myapp"]).await;
        assert_ne!(r.status, 0);
    })
    .await;
}

#[tokio::test]
async fn clone_needs_a_stopped_source_and_drops_overrides() {
    let mac = mac();
    let udid = mac.add_device("Template", "iPhone 18 Pro", None);
    let mut entries = BTreeMap::new();
    entries.insert("com.apple.assetsd".to_string(), true);
    mac.write_disabled(&udid, &entries);
    mac.scope(async {
        mac.boot(&udid).unwrap();
        let r = simctl_unchecked(&["clone", &udid, "Copy"]).await;
        assert_eq!(r.status, 149);
        simctl(&["shutdown", &udid]).await.unwrap();
        let copy = simctl(&["clone", &udid, "Copy"]).await.unwrap().text();
        let copy = copy.trim();
        assert_ne!(copy, udid);
        assert!(mac.disabled_on_disk(copy).is_empty(), "overrides are keyed by UDID");
        assert_eq!(mac.device(copy).unwrap().name, "Copy");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn bootstatus_waits_for_the_boot_and_timeouts_kill_hangs() {
    let mac = FakeMac::builder().timings(Timings { boot: Duration::from_secs(8), ..Timings::instant() }).build();
    let udid = mac.add_device("Phone", "iPhone 18 Pro", None);
    let other = mac.add_device("Other", "iPhone 18 Pro", None);
    mac.scope(async {
        let start = tokio::time::Instant::now();
        let out = simctl(&["bootstatus", &udid, "-b"]).await.unwrap().text();
        assert_eq!(start.elapsed(), Duration::from_secs(8));
        assert!(out.contains("Finished."));

        mac.hang_boots(&other, 1);
        let start = tokio::time::Instant::now();
        let e = run(Cmd::new("/usr/bin/xcrun")
            .args(["simctl", "bootstatus", other.as_str(), "-b"])
            .timeout(Duration::from_secs(180)))
        .await
        .unwrap_err();
        assert!(matches!(e, FiosError::Timeout { seconds: 180, .. }), "{e:?}");
        assert_eq!(start.elapsed(), Duration::from_secs(180));
        let call = mac.calls().into_iter().last().unwrap();
        assert!(call.timed_out);
        assert_eq!(call.status, Some(143));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn simulator_deleted_while_bootstatus_waits() {
    let mac = FakeMac::builder().timings(Timings { boot: Duration::from_secs(30), ..Timings::instant() }).build();
    let udid = mac.add_device("Phone", "iPhone 18 Pro", None);
    mac.scope(async {
        let args = ["bootstatus", udid.as_str(), "-b"];
        let waiter = simctl_unchecked(&args);
        let deleter = async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            mac.delete(&udid).unwrap();
        };
        let (r, ()) = tokio::join!(waiter, deleter);
        assert_eq!(r.status, 164);
    })
    .await;
}

#[tokio::test]
async fn triggers_fail_delete_and_count() {
    let mac = mac();
    let a = mac.add_device("A", "iPhone 18 Pro", None);
    let b = mac.add_device("B", "iPhone 18 Pro", None);
    mac.on(Matcher::simctl("boot")).after(1).fail(149, "Unable to boot the Simulator.");
    mac.on(Matcher::simctl("shutdown")).delete_target_first();
    mac.scope(async {
        simctl(&["boot", &a]).await.unwrap();
        let r = simctl_unchecked(&["boot", &b]).await;
        assert_eq!((r.status, r.stderr.as_str()), (149, "Unable to boot the Simulator.\n"));
        // Exhausted: the third boot works.
        simctl(&["boot", &b]).await.unwrap();
        // Deleted just before shutdown ran.
        let r = simctl_unchecked(&["shutdown", &a]).await;
        assert_eq!(r.status, 164);
        assert!(mac.device(&a).is_none());
    })
    .await;
    assert_eq!(mac.calls_matching(&Matcher::simctl("boot")).len(), 3);
}

#[tokio::test]
async fn delete_during_and_wipe_triggers() {
    let mac = mac();
    let udid = mac.add_device("A", "iPhone 18 Pro", None);
    let mut entries = BTreeMap::new();
    entries.insert("com.apple.assetsd".to_string(), true);
    mac.write_disabled(&udid, &entries);
    mac.on(Matcher::simctl("boot")).wipe_var_tmp_first();
    mac.on(Matcher::simctl("io")).delete_target_during();
    mac.scope(async {
        simctl(&["boot", &udid]).await.unwrap();
        // The overrides were wiped just before the boot: it booted full.
        assert!(mac.device(&udid).unwrap().loaded.unwrap().contains("com.apple.assetsd"));
        let shot = mac.root().join("s.png");
        let r = simctl_unchecked(&["io", &udid, "screenshot", &shot.to_string_lossy()]).await;
        assert_eq!(r.status, 0, "the screenshot itself finished");
        assert!(mac.device(&udid).is_none(), "but the simulator is gone");
    })
    .await;
}

#[tokio::test]
async fn reboot_stops_everything_and_wipes_overrides() {
    let mac = mac();
    let udid = mac.add_device("A", "iPhone 18 Pro", None);
    mac.write_disabled(&udid, &[("com.apple.assetsd".to_string(), true)].into_iter().collect());
    mac.boot(&udid).unwrap();
    mac.reboot_mac();
    let d = mac.device(&udid).unwrap();
    assert_eq!(d.state, "Shutdown");
    assert!(mac.disabled_on_disk(&udid).is_empty());
    assert!(mac.snapshot().var_tmp.is_empty());
}

#[tokio::test]
async fn dropped_calls_stay_unfinished() {
    let mac = mac();
    mac.on(Matcher::xcodebuild("build-for-testing")).hang();
    mac.scope(async {
        let r = tokio::time::timeout(
            Duration::from_millis(50),
            run(Cmd::new("/usr/bin/xcrun").args(["xcodebuild", "build-for-testing"])),
        )
        .await;
        assert!(r.is_err());
    })
    .await;
    let calls = mac.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].status, None, "the caller dropped it");
    assert_eq!(calls[0].tool, "xcodebuild");
}

#[tokio::test(start_paused = true)]
async fn xcodebuild_delays_and_destinations() {
    let mac = FakeMac::builder()
        .timings(Timings {
            build_for_testing: Duration::from_secs(25),
            test_without_building: Duration::from_secs(6),
            ..Timings::instant()
        })
        .build();
    let udid = mac.add_device("A", "iPhone 18 Pro", None);
    let derived = mac.root().join("dd");
    mac.scope(async {
        let dest = format!("platform=iOS Simulator,id={udid}");
        let start = tokio::time::Instant::now();
        let r = run(Cmd::new("/usr/bin/xcrun").args([
            "xcodebuild",
            "build-for-testing",
            "-destination",
            &dest,
            "-derivedDataPath",
            &derived.to_string_lossy(),
        ]))
        .await
        .unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(25));
        assert!(r.text().contains("** TEST BUILD SUCCEEDED **"));
        assert!(
            std::fs::read_dir(derived.join("Build/Products"))
                .unwrap()
                .any(|e| { e.unwrap().file_name().to_string_lossy().ends_with(".xctestrun") })
        );
        let start = tokio::time::Instant::now();
        let r = run(Cmd::new("xcodebuild").args(["test-without-building", "-destination", &dest])).await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(6));
        assert!(r.text().contains("** TEST EXECUTE SUCCEEDED **"));
        assert!(mac.device(&udid).unwrap().is_booted(), "xcodebuild boots its destination");

        let missing = "00000000-0000-4000-8000-000000000000";
        let r = run(Cmd::new("xcodebuild")
            .args(["test-without-building", "-destination", &format!("id={missing}")])
            .unchecked())
        .await
        .unwrap();
        assert_eq!(r.status, 70);
        assert!(r.stderr.contains("Unable to find a destination"));
    })
    .await;
}

#[tokio::test]
async fn host_launchctl_models_the_gui_domain() {
    let mac = mac();
    let plist_path = mac.home().join("Library/LaunchAgents/dev.fast-ios.auto.plist");
    std::fs::create_dir_all(plist_path.parent().unwrap()).unwrap();
    let mut d = plist::Dictionary::new();
    d.insert("Label".into(), "dev.fast-ios.auto".into());
    d.insert(
        "ProgramArguments".into(),
        plist::Value::Array(vec!["/opt/homebrew/bin/fast-ios".into(), "daemon".into()]),
    );
    plist::Value::Dictionary(d).to_file_xml(&plist_path).unwrap();
    let p = plist_path.to_string_lossy().to_string();
    mac.scope(async {
        let lc = |args: &[&str]| run(Cmd::new("/bin/launchctl").args(args.iter().copied()).unchecked());
        assert_eq!(lc(&["print", "gui/501/dev.fast-ios.auto"]).await.unwrap().status, 113);
        assert_eq!(lc(&["bootout", "gui/501/dev.fast-ios.auto"]).await.unwrap().status, 3);
        assert_eq!(lc(&["bootstrap", "gui/501", &p]).await.unwrap().status, 0);
        assert_eq!(lc(&["bootstrap", "gui/501", &p]).await.unwrap().status, 5);
        let printed = lc(&["print", "gui/501/dev.fast-ios.auto"]).await.unwrap();
        assert_eq!(printed.status, 0);
        assert!(printed.text().contains("daemon"));
        let list = lc(&["list"]).await.unwrap().text();
        assert!(list.lines().any(|l| l.ends_with("\tdev.fast-ios.auto")));
        assert_eq!(lc(&["kickstart", "-k", "gui/501/dev.fast-ios.auto"]).await.unwrap().status, 0);
        assert_eq!(lc(&["bootout", "gui/501/dev.fast-ios.auto"]).await.unwrap().status, 0);
        let id = run(Cmd::new("id").arg("-u")).await.unwrap().text();
        assert_eq!(id.trim(), "501");
    })
    .await;
    assert!(mac.host_agents().is_empty());
}

#[tokio::test]
async fn process_tools_see_booted_simulators() {
    let mac = mac();
    let udid = mac.add_device("A", "iPhone 18 Pro", None);
    mac.boot(&udid).unwrap();
    mac.scope(async {
        let pattern = format!("{udid}/data/var/run/launchd_bootstrap");
        let pid = run(Cmd::new("/usr/bin/pgrep").args(["-f", &pattern])).await.unwrap().text();
        let pid: i32 = pid.trim().parse().unwrap();
        let ps = run(Cmd::new("/bin/ps").args(["-axo", "pid=,ppid=,comm="])).await.unwrap().text();
        let children: Vec<i32> = ps
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                (f.get(1)?.parse::<i32>().ok()? == pid).then(|| f[0].parse().unwrap())
            })
            .collect();
        assert!(children.len() > 20, "{} jobs", children.len());
        let fp = run(Cmd::new("/usr/bin/footprint").args(["-f", "bytes", "--noCategories", &pid.to_string()]))
            .await
            .unwrap()
            .text();
        assert!(fp.contains(&format!("launchd_sim [{pid}]: 64-bit    Footprint: ")), "{fp}");
        let none = run(Cmd::new("/usr/bin/pgrep").args(["-f", "nothing-matches"]).unchecked()).await.unwrap();
        assert_eq!(none.status, 1);
    })
    .await;
}

#[tokio::test]
async fn log_stream_prints_scripted_lines() {
    let mac = mac();
    let udid = mac.add_device("A", "iPhone 18 Pro", None);
    mac.boot(&udid).unwrap();
    let line = "2026-11-15 18:40:12.483 E  MyApp[5695:10f90d9] [com.apple.photos:xpc] The connection to service named com.apple.photos.service was invalidated";
    mac.push_log_lines(&udid, &[line]);
    mac.scope(async {
        let out = simctl(&["spawn", &udid, "log", "stream", "--style", "compact"]).await.unwrap().text();
        assert!(out.contains(line));
        // Nothing queued: the stream runs until its timeout.
        let r = run(Cmd::new("/usr/bin/xcrun")
            .args(["simctl", "spawn", udid.as_str(), "log", "stream"])
            .timeout(Duration::from_millis(30))
            .unchecked())
        .await
        .unwrap();
        assert!(r.timed_out);
    })
    .await;
}

#[tokio::test]
async fn device_folders_appear_on_disk_like_coresimulator() {
    let mac = mac();
    let udid = mac.add_device("A", "iPhone 18 Pro", None);
    let plist_path = mac.default_set().join(&udid).join("device.plist");
    let read_state =
        || plist::Value::from_file(&plist_path).unwrap().as_dictionary().unwrap()["state"].as_signed_integer().unwrap();
    assert_eq!(read_state(), 1);
    mac.boot(&udid).unwrap();
    assert_eq!(read_state(), 3);
    mac.delete(&udid).unwrap();
    assert!(!plist_path.exists());
}

#[tokio::test]
async fn unknown_tools_exit_127() {
    let mac = mac();
    mac.scope(async {
        let r = run(Cmd::new("/usr/bin/swift").unchecked()).await.unwrap();
        assert_eq!(r.status, 127);
    })
    .await;
}

#[tokio::test]
async fn seeds_make_udids_and_random_faults_reproducible() {
    async fn boots(seed: u64) -> (Vec<String>, Vec<i32>) {
        let mac = FakeMac::builder()
            .seed(seed)
            .timings(Timings::instant())
            .random_faults(RandomFaults { boot_failure: 0.5, ..Default::default() })
            .build();
        let mut udids = Vec::new();
        let mut statuses = Vec::new();
        for i in 0..12 {
            let u = mac.add_device(&format!("D{i}"), "iPhone 18 Pro", None);
            let r = mac.scope(simctl_unchecked(&["boot", &u])).await;
            udids.push(u);
            statuses.push(r.status);
        }
        (udids, statuses)
    }
    let a = boots(7).await;
    let b = boots(7).await;
    let c = boots(8).await;
    assert_eq!(a, b);
    assert_ne!(a.0, c.0);
    assert!(a.1.contains(&0) && a.1.contains(&149), "{:?}", a.1);
}
