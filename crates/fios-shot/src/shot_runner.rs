//! Reads a running app's accessibility tree with a tiny XCTest UI-test
//! bundle.
//!
//! Why XCTest: it is the only public, headless route on Xcode 27 / iOS 27.
//! The macOS Accessibility API on the Simulator window needs the Simulator
//! app open and an Accessibility grant; everything else (AXRuntime, idb's
//! AccessibilityPlatformTranslation) is private.
//!
//! Limits: each read runs `xcodebuild test-without-building` (~15–25 s on an
//! M5), and xcodebuild only sees simulators in the default device set.
//! [`crate::shot_session`] keeps one runner alive per simulator so later
//! reads take about a second.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_core::FiosError;
use fios_host::shell::{self, Cmd};
use sha2::{Digest, Sha256};

use crate::shot_tree::{AXNode, AXRunnerOutput, RunnerStep};
use crate::steps::Step;
use crate::{dirs, shot_runner_templates as templates, timed_process};

/// What one read returns.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub root: AXNode,
    pub wait_text_found: Option<bool>,
    /// None unless asked to accept the "Open in …?" prompt.
    pub open_prompt_accepted: Option<bool>,
    /// One per step asked for, in order.
    pub steps: Vec<RunnerStep>,
}

/// What to do in the app before the read.
#[derive(Debug, Clone, Copy)]
pub struct Steps<'a> {
    pub steps: &'a [Step],
    /// Folder the runner writes the pictures of holds to.
    pub pictures: &'a Path,
}

impl Steps<'static> {
    pub fn none() -> Self {
        Self { steps: &[], pictures: Path::new("") }
    }
}

/// A runner failure (Swift's `ShotRunner.RunnerError`): code `internal`,
/// the message as written.
pub fn runner_error(message: impl Into<String>) -> FiosError {
    FiosError::internal(message)
}

/// Progress lines for the caller (Swift's `Log`).
pub type Log<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// A log that drops every line.
pub fn no_log(_: &str) {}

/// `xcrun` as the runner calls it.
pub const XCRUN: &str = "/usr/bin/xcrun";

/// The first 8 bytes of SHA-256 over the Xcode identity and the three
/// templates, in hex. The same key the Swift fast-ios computed.
pub fn cache_key(xcode: &str) -> String {
    let mut h = Sha256::new();
    h.update(xcode.as_bytes());
    h.update(templates::test_source().as_bytes());
    h.update(templates::project().as_bytes());
    h.update(templates::scheme().as_bytes());
    hex::encode(&h.finalize()[..8])
}

/// `~/Library/Caches/fast-ios/ax-runner/<hash>`; the hash covers the
/// templates and the Xcode build, so a new Xcode rebuilds the runner.
pub async fn cache_folder() -> Result<PathBuf, FiosError> {
    // `xcodebuild -version` costs ~1.5 s; Xcode's version.plist says the same.
    let developer = shell::run(Cmd::new("/usr/bin/xcode-select").arg("-p")).await?.text().trim().to_string();
    let version_plist = Path::new(&developer).parent().unwrap_or(Path::new("/")).join("version.plist");
    let xcode = developer.clone() + &std::fs::read_to_string(version_plist).unwrap_or_default();
    Ok(dirs::cache_folder().join("ax-runner").join(cache_key(&xcode)))
}

/// Removes a folder when dropped, also when the future holding it is
/// cancelled (Swift's `defer { removeItem }`).
pub(crate) struct RemoveOnDrop(pub PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn new_uuid() -> String {
    uuid::Uuid::new_v4().hyphenated().to_string().to_uppercase()
}

/// The `.xctestrun` file of a built runner, building it first if needed.
/// Returns whether this call compiled it.
pub async fn prepare(log: Log<'_>) -> Result<(PathBuf, bool), FiosError> {
    let folder = cache_folder().await?;
    if let Some(found) = xctestrun(&folder) {
        return Ok((found, false));
    }

    let parent = folder.parent().unwrap_or(Path::new("/")).to_path_buf();
    let staging = parent.join(format!("staging-{}", new_uuid()));
    let _cleanup = RemoveOnDrop(staging.clone());
    let proj = staging.join("FastIOSAXRunner.xcodeproj");
    let schemes = proj.join("xcshareddata/xcschemes");
    let tests = staging.join("Tests");
    std::fs::create_dir_all(&schemes)?;
    std::fs::create_dir_all(&tests)?;
    std::fs::write(proj.join("project.pbxproj"), templates::project())?;
    std::fs::write(schemes.join("FastIOSAXRunner.xcscheme"), templates::scheme())?;
    std::fs::write(tests.join("AXSnapshotTests.swift"), templates::test_source())?;

    log("Compiling the accessibility runner once for this Xcode…");
    let dd = staging.join("dd");
    let args = build_args(&proj, &dd);
    let result =
        timed_process::run(XCRUN, &args, &BTreeMap::new(), Duration::from_secs(600), &staging.join("build.log"))
            .await?;
    if result.status != 0 || xctestrun(&dd).is_none() {
        return Err(runner_error(format!("Compiling the accessibility runner failed: {}", result.tail)));
    }
    // Publish the products atomically, so parallel shots never see half a runner.
    std::fs::create_dir_all(&parent)?;
    if let Err(e) = std::fs::rename(dd.join("Build/Products"), &folder)
        && !folder.exists()
    {
        return Err(e.into());
    }
    // (When the rename failed because the folder exists, another shot published first; use theirs.)
    match xctestrun(&folder) {
        Some(found) => Ok((found, true)),
        None => {
            Err(runner_error(format!("The accessibility runner built, but no .xctestrun is in {}.", folder.display())))
        }
    }
}

/// `xcodebuild build-for-testing` arguments (after `xcrun`).
pub fn build_args(proj: &Path, derived_data: &Path) -> Vec<String> {
    [
        "xcodebuild",
        "build-for-testing",
        "-project",
        &proj.to_string_lossy(),
        "-scheme",
        "FastIOSAXRunner",
        "-destination",
        "generic/platform=iOS Simulator",
        "-derivedDataPath",
        &derived_data.to_string_lossy(),
        "-quiet",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// `xcodebuild test-without-building` arguments (after `xcrun`) for one test
/// of the runner on simulator `udid`, with its products under `work`.
pub fn test_args(xctestrun: &Path, udid: &str, test: &str, work: &Path) -> Vec<String> {
    vec![
        "xcodebuild".into(),
        "test-without-building".into(),
        "-xctestrun".into(),
        xctestrun.to_string_lossy().into_owned(),
        "-destination".into(),
        format!("id={udid}"),
        format!("-only-testing:FastIOSAXRunner/AXSnapshotTests/{test}"),
        "-derivedDataPath".into(),
        work.join("dd").to_string_lossy().into_owned(),
        "-resultBundlePath".into(),
        work.join("result.xcresult").to_string_lossy().into_owned(),
    ]
}

/// The first `.xctestrun` in `folder` or `folder/Build/Products`.
pub fn xctestrun(folder: &Path) -> Option<PathBuf> {
    for dir in [folder.to_path_buf(), folder.join("Build/Products")] {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(".xctestrun"))
            .collect();
        names.sort();
        if let Some(name) = names.first() {
            return Some(dir.join(name));
        }
    }
    None
}

/// How long the runner may take in all: each step and the wait text have
/// their own `timeout`, and a hold lasts its seconds.
pub fn steps_time(timeout: Duration, steps: &[Step]) -> Duration {
    let holds = Duration::from_secs_f64(steps.iter().map(Step::seconds).sum());
    timeout.saturating_mul(u32::try_from(steps.len()).unwrap_or(u32::MAX).saturating_add(1)).saturating_add(holds)
}

/// Decodes what the runner wrote (Swift's `JSONDecoder` over `AXRunnerOutput`).
pub fn decode_output(bytes: &[u8]) -> Result<Output, FiosError> {
    let decoded: AXRunnerOutput = serde_json::from_slice(bytes)
        .map_err(|_| runner_error("The data couldn’t be read because it isn’t in the correct format.".to_string()))?;
    Ok(Output {
        root: decoded.root,
        wait_text_found: decoded.wait_text_found,
        open_prompt_accepted: decoded.open_prompt_accepted,
        steps: decoded.steps,
    })
}

/// Optionally taps Open on SpringBoard's "Open in …?" prompt, activates the
/// app (no relaunch), does each of `steps`, optionally waits for `wait_text` to appear in a label
/// or identifier, then snapshots the whole tree. One `xcodebuild` run;
/// cancelling the future kills it and removes the work folder.
pub async fn read(
    udid: &str,
    bundle_id: &str,
    wait_text: Option<&str>,
    accept_open_prompt: bool,
    steps: Steps<'_>,
    timeout: Duration,
    xctestrun: &Path,
) -> Result<Output, FiosError> {
    let work = dirs::temp_dir().join(format!("fast-ios-ax-{}", new_uuid()));
    std::fs::create_dir_all(&work)?;
    let _cleanup = RemoveOnDrop(work.clone());
    let out = work.join("tree.json");

    // xcodebuild passes TEST_RUNNER_<NAME> to the test process as <NAME>.
    let mut env = BTreeMap::from([
        ("TEST_RUNNER_FASTIOS_BUNDLE_ID".to_string(), bundle_id.to_string()),
        ("TEST_RUNNER_FASTIOS_OUT".to_string(), out.to_string_lossy().into_owned()),
        ("TEST_RUNNER_FASTIOS_TIMEOUT".to_string(), timeout.as_secs().to_string()),
    ]);
    if let Some(w) = wait_text {
        env.insert("TEST_RUNNER_FASTIOS_WAIT_TEXT".into(), w.to_string());
    }
    if accept_open_prompt {
        env.insert("TEST_RUNNER_FASTIOS_ACCEPT_OPEN".into(), "1".into());
    }
    if !steps.steps.is_empty() {
        env.insert("TEST_RUNNER_FASTIOS_STEPS".into(), fios_core::json::to_string(steps.steps)?);
        env.insert("TEST_RUNNER_FASTIOS_PICTURES".into(), steps.pictures.to_string_lossy().into_owned());
    }
    let args = test_args(xctestrun, udid, "testSnapshot", &work);
    let result = timed_process::run(
        XCRUN,
        &args,
        &env,
        steps_time(timeout, steps.steps) + Duration::from_secs(120),
        &work.join("xcodebuild.log"),
    )
    .await?;
    let Ok(data) = std::fs::read(&out) else {
        let why = if result.timed_out { "timed out".to_string() } else { format!("exited {}", result.status) };
        return Err(runner_error(format!("The accessibility runner {why} without a tree: {}", result.tail)));
    };
    decode_output(&data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dirs::{Dirs, with_dirs};
    use fios_host::shell::{BoxFuture, ShellResult, Spawner};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn dirs_in(root: &Path) -> Dirs {
        Dirs { cache: root.join("cache"), temp: root.join("tmp") }
    }

    const TREE: &str = r#"{"appState":4,"root":{"children":[{"frame":[0,0,10,10],"label":"Hi","type":"StaticText"}],"frame":[0,0,402,874],"type":"Application"},"waitSeconds":0.1,"waitTextFound":true}"#;

    /// Plays xcode-select and xcodebuild.
    #[derive(Default)]
    struct FakeXcode {
        calls: Mutex<Vec<Cmd>>,
        developer: String,
        /// build-for-testing writes an .xctestrun; testSnapshot writes TREE.
        fail_build: bool,
        no_tree: bool,
    }

    impl Spawner for FakeXcode {
        fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push(cmd.clone());
                if cmd.program == "/usr/bin/xcode-select" {
                    return Ok(ShellResult {
                        stdout: format!("{}\n", self.developer).into_bytes(),
                        ..Default::default()
                    });
                }
                let (log, argv) = timed_process::unwrap_logged(&cmd).expect("xcodebuild runs logged");
                assert_eq!(argv[0], XCRUN);
                assert_eq!(argv[1], "xcodebuild");
                let arg = |flag: &str| argv[argv.iter().position(|a| a == flag).unwrap() + 1].clone();
                match argv[2].as_str() {
                    "build-for-testing" => {
                        assert!(cmd.timeout == Some(Duration::from_secs(600)));
                        if self.fail_build {
                            std::fs::write(&log, "error: one\nerror: two\n").unwrap();
                            return Ok(ShellResult { status: 65, ..Default::default() });
                        }
                        let products = Path::new(&arg("-derivedDataPath")).join("Build/Products");
                        std::fs::create_dir_all(&products).unwrap();
                        std::fs::write(products.join("FastIOSAXRunner_iphonesimulator.xctestrun"), "x").unwrap();
                        Ok(ShellResult::default())
                    }
                    "test-without-building" => {
                        assert_eq!(arg("-destination"), "id=U1");
                        if !self.no_tree {
                            std::fs::write(&cmd.env["TEST_RUNNER_FASTIOS_OUT"], TREE).unwrap();
                            return Ok(ShellResult::default());
                        }
                        std::fs::write(&log, "Testing failed:\n\tsomething\n").unwrap();
                        Ok(ShellResult { status: 65, ..Default::default() })
                    }
                    other => panic!("unexpected {other}"),
                }
            })
        }
    }

    #[test]
    fn cache_key_is_8_bytes_of_hex_and_follows_xcode() {
        let a = cache_key("/Applications/Xcode.app/Contents/Developer<plist>27.2</plist>");
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, cache_key("/Applications/Xcode-beta.app/Contents/Developer"));
        assert_eq!(a, cache_key("/Applications/Xcode.app/Contents/Developer<plist>27.2</plist>"));
    }

    #[test]
    fn args_match_the_swift_commands() {
        let a = test_args(Path::new("/c/r.xctestrun"), "U1", "testSession", Path::new("/w"));
        assert_eq!(
            a.join(" "),
            "xcodebuild test-without-building -xctestrun /c/r.xctestrun -destination id=U1 \
             -only-testing:FastIOSAXRunner/AXSnapshotTests/testSession -derivedDataPath /w/dd \
             -resultBundlePath /w/result.xcresult"
        );
        assert_eq!(
            build_args(Path::new("/s/P.xcodeproj"), Path::new("/s/dd")).join(" "),
            "xcodebuild build-for-testing -project /s/P.xcodeproj -scheme FastIOSAXRunner \
             -destination generic/platform=iOS Simulator -derivedDataPath /s/dd -quiet"
        );
    }

    #[tokio::test]
    async fn prepare_builds_once_then_reuses() {
        let root = tempfile::tempdir().unwrap();
        let dev = root.path().join("Xcode.app/Contents/Developer");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.parent().unwrap().join("version.plist"), "<plist>27.2</plist>").unwrap();
        let fake = Arc::new(FakeXcode { developer: dev.to_string_lossy().into(), ..Default::default() });
        let lines = Mutex::new(Vec::<String>::new());
        let log = |l: &str| lines.lock().unwrap().push(l.to_string());
        let (first, compiled) =
            with_dirs(dirs_in(root.path()), shell::with_spawner(fake.clone(), prepare(&log))).await.unwrap();
        assert!(compiled);
        let key = cache_key(&format!("{}<plist>27.2</plist>", dev.display()));
        assert_eq!(
            first,
            root.path().join("cache/ax-runner").join(&key).join("FastIOSAXRunner_iphonesimulator.xctestrun")
        );
        assert_eq!(*lines.lock().unwrap(), vec!["Compiling the accessibility runner once for this Xcode…"]);
        // The staging folder is gone; only the published runner is left.
        let left: Vec<_> =
            std::fs::read_dir(root.path().join("cache/ax-runner")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from(&key)]);

        let (second, compiled) =
            with_dirs(dirs_in(root.path()), shell::with_spawner(fake.clone(), prepare(&no_log))).await.unwrap();
        assert!(!compiled);
        assert_eq!(second, first);
        let builds = fake.calls.lock().unwrap().iter().filter(|c| c.program == "/bin/sh").count();
        assert_eq!(builds, 1);
    }

    #[tokio::test]
    async fn prepare_reports_a_failed_build_with_its_tail() {
        let root = tempfile::tempdir().unwrap();
        let fake =
            Arc::new(FakeXcode { developer: "/nowhere/Developer".into(), fail_build: true, ..Default::default() });
        let e = with_dirs(dirs_in(root.path()), shell::with_spawner(fake, prepare(&no_log))).await.unwrap_err();
        assert_eq!(e.to_string(), "Compiling the accessibility runner failed: error: one\nerror: two");
        assert!(std::fs::read_dir(root.path().join("cache/ax-runner")).unwrap().next().is_none(), "staging removed");
    }

    #[tokio::test]
    async fn read_passes_the_request_and_decodes_the_tree() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("tmp")).unwrap();
        let fake = Arc::new(FakeXcode::default());
        let out = with_dirs(
            dirs_in(root.path()),
            shell::with_spawner(
                fake.clone(),
                read(
                    "U1",
                    "com.example.app",
                    Some("Hi"),
                    true,
                    Steps::none(),
                    Duration::from_secs(6),
                    Path::new("/r.xctestrun"),
                ),
            ),
        )
        .await
        .unwrap();
        assert_eq!(out.root.count(), 2);
        assert_eq!(out.wait_text_found, Some(true));
        assert_eq!(out.open_prompt_accepted, None);
        let calls = fake.calls.lock().unwrap();
        let env = &calls[0].env;
        assert_eq!(env["TEST_RUNNER_FASTIOS_BUNDLE_ID"], "com.example.app");
        assert_eq!(env["TEST_RUNNER_FASTIOS_TIMEOUT"], "6");
        assert_eq!(env["TEST_RUNNER_FASTIOS_WAIT_TEXT"], "Hi");
        assert_eq!(env["TEST_RUNNER_FASTIOS_ACCEPT_OPEN"], "1");
        assert_eq!(calls[0].timeout, Some(Duration::from_secs(126)));
        assert!(std::fs::read_dir(root.path().join("tmp")).unwrap().next().is_none(), "work folder removed");
    }

    #[tokio::test]
    async fn read_without_a_tree_says_why() {
        let root = tempfile::tempdir().unwrap();
        let fake = Arc::new(FakeXcode { no_tree: true, ..Default::default() });
        let e = with_dirs(
            dirs_in(root.path()),
            shell::with_spawner(
                fake,
                read("U1", "b", None, false, Steps::none(), Duration::from_secs(6), Path::new("/r")),
            ),
        )
        .await
        .unwrap_err();
        assert_eq!(e.to_string(), "The accessibility runner exited 65 without a tree: Testing failed:\n\tsomething");
    }

    #[test]
    fn decode_errors_read_like_swift() {
        assert_eq!(
            decode_output(b"{}").unwrap_err().to_string(),
            "The data couldn’t be read because it isn’t in the correct format."
        );
    }

    /// An xcodebuild that never finishes; records when its future is dropped.
    struct Hang {
        started: AtomicUsize,
        dropped: Arc<AtomicBool>,
    }

    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl Spawner for Hang {
        fn spawn(&self, _cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
            self.started.fetch_add(1, Ordering::SeqCst);
            let flag = DropFlag(self.dropped.clone());
            Box::pin(async move {
                let _flag = flag;
                std::future::pending::<()>().await;
                unreachable!()
            })
        }
    }

    /// Cancelling a shot (Ctrl-C, an MCP client's cancel, a caller's
    /// timeout) drops the xcodebuild future: with the real spawner that
    /// kills its process group, so no xcodebuild is left behind. The work
    /// folder goes too.
    #[tokio::test]
    async fn cancelling_a_read_drops_the_xcodebuild_future_and_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        let dropped = Arc::new(AtomicBool::new(false));
        let fake = Arc::new(Hang { started: AtomicUsize::new(0), dropped: dropped.clone() });
        let fut = with_dirs(
            dirs_in(root.path()),
            shell::with_spawner(
                fake.clone(),
                read("U1", "b", None, false, Steps::none(), Duration::from_secs(6), Path::new("/r")),
            ),
        );
        let r = tokio::time::timeout(Duration::from_millis(50), fut).await;
        assert!(r.is_err(), "the read was cancelled");
        assert_eq!(fake.started.load(Ordering::SeqCst), 1);
        assert!(dropped.load(Ordering::SeqCst), "the child future was dropped");
        assert!(std::fs::read_dir(root.path().join("tmp")).unwrap().next().is_none(), "work folder removed");
    }

    /// The same with real processes: an aborted read leaves no child running.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_a_real_xcodebuild_kills_it() {
        struct Sleepy(Mutex<Option<i32>>);
        impl Spawner for Sleepy {
            fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
                // Replace xcrun with a script that records its pid and sleeps.
                let (log, _) = timed_process::unwrap_logged(&cmd).unwrap();
                let pidfile = format!("{log}.pid");
                let real = Cmd { args: vec!["-c".into(), format!("echo $$ > '{pidfile}'; exec sleep 30")], ..cmd };
                let pid_slot = &self.0;
                Box::pin(async move {
                    let fut = shell::RealSpawner.spawn(real);
                    tokio::pin!(fut);
                    loop {
                        tokio::select! {
                            r = &mut fut => return r,
                            _ = tokio::time::sleep(Duration::from_millis(20)) => {
                                if let Ok(t) = std::fs::read_to_string(&pidfile)
                                    && let Ok(p) = t.trim().parse()
                                {
                                    *pid_slot.lock().unwrap() = Some(p);
                                }
                            }
                        }
                    }
                })
            }
        }
        let root = tempfile::tempdir().unwrap();
        let fake = Arc::new(Sleepy(Mutex::new(None)));
        let fut = with_dirs(
            dirs_in(root.path()),
            shell::with_spawner(
                fake.clone(),
                read("U1", "b", None, false, Steps::none(), Duration::from_secs(6), Path::new("/r")),
            ),
        );
        let r = tokio::time::timeout(Duration::from_millis(1500), fut).await;
        assert!(r.is_err());
        let pid = fake.0.lock().unwrap().expect("the child started");
        let mut gone = false;
        for _ in 0..100 {
            if !is_running_pid(pid) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone, "pid {pid} still runs after the read was cancelled");
    }

    /// Alive and not a zombie.
    #[cfg(unix)]
    fn is_running_pid(pid: i32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat.rsplit(')').next().is_some_and(|rest| !rest.trim_start().starts_with('Z')),
            Err(_) => fios_host::process::read(pid).is_some(),
        }
    }
}
