//! `run --mac` on a fake xcodebuild, ps and open.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::testutil::{FakeMac, ready, state_lock};

fn write_app(app: &Path) {
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(
        app.join("Contents/Info.plist"),
        r#"<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.sample</string><key>CFBundleExecutable</key><string>Sample</string></dict></plist>"#,
    )
    .unwrap();
}

fn value_after(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).map(|i| args[i + 1].clone())
}

/// A Mac where the compile works and `open` starts the app, or not.
fn mac(starts: bool) -> FakeMac {
    let running = Arc::new(AtomicBool::new(false));
    let executable = Arc::new(std::sync::Mutex::new(String::new()));
    FakeMac::new(move |c| match c[0].as_str() {
        "/usr/bin/xcrun" if c.iter().any(|a| a == "-list") => {
            (0, r#"{"project": {"name": "Sample", "schemes": ["Widget", "Sample"]}}"#.into())
        }
        "/usr/bin/xcrun" => {
            let app = PathBuf::from(value_after(c, "-derivedDataPath").unwrap())
                .join("Build/Products/Debug-maccatalyst/Sample.app");
            write_app(&app);
            (0, "** BUILD SUCCEEDED **".into())
        }
        "/usr/bin/open" => {
            let app = c.last().unwrap();
            *executable.lock().unwrap() = format!("{app}/Contents/MacOS/Sample");
            running.store(starts, Ordering::SeqCst);
            if !starts {
                std::fs::write(value_after(c, "--stdout").unwrap(), "Fatal error: no GPU\n").unwrap();
            }
            (0, String::new())
        }
        "/bin/ps" if running.load(Ordering::SeqCst) => {
            (0, format!("    1 /sbin/launchd\n 4242 {}\n", executable.lock().unwrap()))
        }
        "/bin/ps" => (0, "    1 /sbin/launchd\n".into()),
        other => panic!("unexpected {other}"),
    })
}

fn request(app: &Path) -> MacRunRequest {
    MacRunRequest { start_wait: Duration::ZERO, settle: Duration::ZERO, ..MacRunRequest::new(app.to_string_lossy()) }
}

fn cache() -> PathBuf {
    let dir = ready().parent().unwrap().join("cache");
    fios_cache::override_cache_dir(Some(dir.clone()));
    dir
}

#[tokio::test]
async fn compiles_an_expo_project_and_opens_it() {
    let _g = state_lock().await;
    cache();
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join("ios/Sample.xcodeproj")).unwrap();
    let mac = mac(true);
    let out = mac.run(run_mac(&request(project.path()), &|_| {})).await.unwrap();
    assert_eq!((out.pid, out.launched, out.compiled), (Some(4242), true, true));
    assert_eq!(out.bundle_identifier.as_deref(), Some("dev.sample"));
    assert!(out.log.unwrap().ends_with("app.log"));
    let calls = mac.calls();
    let build = calls.iter().find(|c| c.last().is_some_and(|a| a == "build")).unwrap();
    assert_eq!(value_after(build, "-scheme").as_deref(), Some("Sample"));
    for setting in ["SDK_VARIANT=iosmac", "EFFECTIVE_PLATFORM_NAME=-maccatalyst", "CODE_SIGN_IDENTITY=-"] {
        assert!(build.iter().any(|a| a == setting), "{setting} in {build:?}");
    }
    let entitlements = build.iter().find_map(|a| a.strip_prefix("CODE_SIGN_ENTITLEMENTS=")).unwrap();
    assert!(std::fs::read_to_string(entitlements).unwrap().contains("com.apple.security.app-sandbox"));
}

#[tokio::test]
async fn an_app_that_quits_shows_what_it_printed() {
    let _g = state_lock().await;
    cache();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Sample.app");
    write_app(&app);
    let e = mac(false).run(run_mac(&request(&app), &|_| {})).await.unwrap_err().to_string();
    assert!(e.contains("did not start") && e.contains("Fatal error: no GPU"), "{e}");
}

#[tokio::test]
async fn an_iphone_app_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Phone.app");
    std::fs::create_dir_all(&app).unwrap();
    let e = mac(true).run(run_mac(&request(&app), &|_| {})).await.unwrap_err().to_string();
    assert!(e.contains("is not a Mac app"), "{e}");
}

#[test]
fn a_workspace_wins_and_two_projects_are_a_question() {
    let dir = tempfile::tempdir().unwrap();
    assert!(find_project(dir.path()).unwrap_err().to_string().contains("No Xcode project"));
    std::fs::create_dir(dir.path().join("A.xcodeproj")).unwrap();
    assert!(!find_project(dir.path()).unwrap().workspace);
    std::fs::create_dir(dir.path().join("B.xcodeproj")).unwrap();
    assert!(find_project(dir.path()).unwrap_err().to_string().contains("more than one"));
    std::fs::create_dir(dir.path().join("A.xcworkspace")).unwrap();
    assert!(find_project(dir.path()).unwrap().workspace);
}

#[test]
fn schemes() {
    let list = |s: &str| format!(r#"{{"workspace": {{"schemes": [{s}]}}}}"#);
    assert_eq!(pick_scheme(&list(r#""Only""#), "App").unwrap(), "Only");
    assert_eq!(pick_scheme(&list(r#""Pods", "App""#), "App").unwrap(), "App");
    assert!(pick_scheme(&list(r#""X", "Y""#), "App").unwrap_err().to_string().contains("X, Y"));
    assert!(pick_scheme("", "App").is_err());
}

#[test]
fn a_library_without_catalyst_is_named() {
    let line =
        "error: While building for Mac Catalyst, no library for this platform was found in '/p/Ads.xcframework'.";
    let e = compile_failure(&format!("noise\n{line}\n{line}\n"), Path::new("/log")).to_string();
    assert!(e.contains("has no Mac Catalyst version"), "{e}");
    assert_eq!(e.matches("Ads.xcframework").count(), 1);
    let e = compile_failure("x.swift:1:1: error: cannot find 'y' in scope", Path::new("/log")).to_string();
    assert!(!e.contains("Mac Catalyst version") && e.contains("cannot find 'y'"), "{e}");
}
