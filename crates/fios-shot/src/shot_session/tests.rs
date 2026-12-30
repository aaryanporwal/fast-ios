use super::*;
use crate::dirs::{Dirs, with_dirs};
use fios_host::shell::{BoxFuture, RealSpawner, ShellResult, Spawner};
use std::sync::{Arc, Mutex};

fn dirs_in(root: &Path) -> Dirs {
    Dirs { cache: root.join("cache"), temp: root.join("tmp") }
}

#[tokio::test]
async fn a_session_folder_with_no_live_process_is_not_live() {
    let root = tempfile::tempdir().unwrap();
    with_dirs(dirs_in(root.path()), async {
        let udid = format!("SESSION-TEST-{}", shot_runner::new_uuid());
        let dir = folder(&udid);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_live(&udid));
        // A dead pid with a heartbeat is still not live.
        let dead = Info { pid: 999_999, start_time: 1.0, xctestrun: "/x".into() };
        std::fs::write(dir.join("session.json"), fios_core::json::to_string(&dead).unwrap()).unwrap();
        std::fs::write(dir.join("heartbeat"), "1").unwrap();
        assert!(!is_live(&udid));
        // This test process, with its real start time, counts as alive.
        let me = fios_host::process::current();
        let info = Info { pid: me.pid, start_time: me.start_time, xctestrun: "/x".into() };
        std::fs::write(dir.join("session.json"), fios_core::json::to_string(&info).unwrap()).unwrap();
        assert!(is_live(&udid));
        // Without the heartbeat it is not ready.
        std::fs::remove_file(dir.join("heartbeat")).unwrap();
        assert!(!is_live(&udid));
    })
    .await;
}

/// The interleaving a CI runner hit: the start-time check still saw the
/// zombie's entry, then init reaped it before the state was read. That must
/// count as exited, or a session already seen stopped looks running again.
#[test]
fn a_process_reaped_between_the_two_reads_has_exited() {
    assert!(exited_from_stat(None), "entry gone: exited and reaped");
    assert!(exited_from_stat(Some("4242 (sh) Z 1 4242 4242 0 -1 4194828 0 0 0 0 0 0 0 0 20 0 1 0 5 0 0")));
    assert!(exited_from_stat(Some("4242 (sh) X 1 4242")));
    assert!(!exited_from_stat(Some("4242 (sh) S 1 4242 4242 0 -1")));
    assert!(!exited_from_stat(Some("4242 (a) b) R 1 4242")), "a name with a parenthesis");
    assert!(exited_from_stat(Some("garbage")), "an unreadable state is no proof of life");
}

#[cfg(target_os = "linux")]
#[test]
fn liveness_needs_the_same_start_time_and_a_live_entry() {
    let me = fios_host::process::current();
    let info = |pid, start_time| Info { pid, start_time, xctestrun: String::new() };
    assert!(is_running(&info(me.pid, me.start_time)));
    assert!(!is_running(&info(me.pid, me.start_time + 5.0)), "a reused pid");
    assert!(!is_running(&info(i32::MAX, 0.0)), "no such process");
}

#[test]
fn session_info_reads_what_swift_wrote() {
    let i: Info =
        serde_json::from_str(r#"{"pid":123,"startTime":1763200000.25,"xctestrun":"/a/b.xctestrun"}"#).unwrap();
    assert_eq!(i, Info { pid: 123, start_time: 1763200000.25, xctestrun: "/a/b.xctestrun".into() });
}

#[test]
fn requests_are_compact_sorted_json() {
    let r = Request {
        bundle_id: "com.example.app".into(),
        out: "/t/out-1.json".into(),
        wait_text: String::new(),
        timeout: 6.0,
        accept_open: false,
        steps: vec![],
        pictures: None,
    };
    assert_eq!(
        fios_core::json::to_string(&r).unwrap(),
        r#"{"acceptOpen":false,"bundleId":"com.example.app","out":"/t/out-1.json","timeout":6,"waitText":""}"#
    );
    let r = Request { steps: vec![Step::parse("tap Continue").unwrap()], pictures: Some("/t/p".into()), ..r };
    let text = fios_core::json::to_string(&r).unwrap();
    assert!(text.contains(r#""pictures":"/t/p""#) && text.contains(r#""steps":[{"kind":"tap","target":"Continue"}]"#));
}

#[test]
fn detached_command_wraps_and_unwraps() {
    let env = BTreeMap::from([("TEST_RUNNER_FASTIOS_IDLE".to_string(), "300".to_string())]);
    let cmd = detached_cmd(XCRUN, &["xcodebuild".into()], &env, Path::new("/d/xcodebuild.log"));
    assert!(cmd.check);
    assert_eq!(cmd.env["TEST_RUNNER_FASTIOS_IDLE"], "300");
    let (log, argv) = unwrap_detached(&cmd).unwrap();
    assert_eq!(log, "/d/xcodebuild.log");
    assert_eq!(argv, vec![XCRUN, "xcodebuild"]);
}

#[tokio::test]
async fn reading_without_a_session_fails_clearly() {
    let root = tempfile::tempdir().unwrap();
    let e = with_dirs(dirs_in(root.path()), read("NOPE", "b", None, false, Steps::none(), Duration::from_secs(1)))
        .await
        .unwrap_err();
    assert_eq!(e.to_string(), "No accessibility session is running for NOPE.");
    assert_eq!(e.code(), "internal");
}

#[test]
fn prune_dead_removes_old_folders_of_other_simulators_only() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("fast-ios-shot-sessions");
    let mine = base.join("MINE");
    let old = base.join("OLD");
    let fresh = base.join("FRESH");
    for d in [&mine, &old, &fresh] {
        std::fs::create_dir_all(d).unwrap();
    }
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(7200);
    for d in [&mine, &old] {
        std::fs::File::open(d).unwrap().set_modified(long_ago).unwrap();
    }
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    rt.block_on(with_dirs(dirs_in(root.path()).with_temp(root.path()), async { prune_dead("MINE") }));
    assert!(mine.exists(), "the simulator being started is kept");
    assert!(!old.exists(), "an old dead session folder is removed");
    assert!(fresh.exists(), "a recent one is kept");
}

trait WithTemp {
    fn with_temp(self, t: &Path) -> Self;
}
impl WithTemp for Dirs {
    fn with_temp(mut self, t: &Path) -> Self {
        self.temp = t.to_path_buf();
        self
    }
}

/// A stand-in for the XCTest runner's `testSession`, speaking the same file
/// protocol: rewrites `heartbeat`, answers `req-*.json` (bundle `crash`
/// answers an error, `hang` never answers), ends on `stop` or after 30 s.
const FAKE_RUNNER: &str = r#"
dir="$TEST_RUNNER_FASTIOS_SESSION_DIR"
echo "fake runner in $dir, idle $TEST_RUNNER_FASTIOS_IDLE"
if [ "$FAKE_MODE" = "die" ]; then echo "Testing failed: no device"; exit 70; fi
i=0
while [ ! -e "$dir/stop" ] && [ $i -lt 600 ]; do
  i=$((i+1))
  if [ "$FAKE_MODE" != "slow" ]; then date +%s > "$dir/heartbeat"; fi
  for req in "$dir"/req-*.json; do
    [ -e "$req" ] || continue
    out=$(sed 's/.*"out":"\([^"]*\)".*/\1/' "$req")
    bundle=$(sed 's/.*"bundleId":"\([^"]*\)".*/\1/' "$req")
    wait=$(sed 's/.*"waitText":"\([^"]*\)".*/\1/' "$req")
    case "$bundle" in
      hang) continue ;;
      crash) printf '{"error":"boom"}' > "$out.partial" ;;
      *) printf '{"appState":4,"root":{"frame":[0,0,402,874],"label":"%s","type":"Application"},"steps":%s,"waitTextFound":%s}' \
           "$bundle" "$( grep -q '"steps"' "$req" && echo '[{"place":"app","done":true},{"note":"no","done":false}]' || echo '[]' )" \
           "$( [ -n "$wait" ] && echo true || echo false )" > "$out.partial" ;;
    esac
    mv "$out.partial" "$out"
    rm -f "$req"
  done
  sleep 0.05
done
echo "fake runner done"
"#;

/// Runs the detached start for real, with the fake runner in place of
/// `xcrun xcodebuild`.
struct FakeSession {
    script: PathBuf,
    mode: &'static str,
    starts: Mutex<Vec<Vec<String>>>,
}

impl Spawner for FakeSession {
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
        let (_, argv) = unwrap_detached(&cmd).expect("only the session start runs");
        assert_eq!(&argv[..2], &[XCRUN, "xcodebuild"]);
        self.starts.lock().unwrap().push(argv.clone());
        let mut args = cmd.args[..4].to_vec();
        args.push("/bin/sh".into());
        args.push(self.script.to_string_lossy().into_owned());
        args.extend(argv[2..].iter().cloned());
        let real = Cmd { args, ..cmd }.env("FAKE_MODE", self.mode);
        static REAL: RealSpawner = RealSpawner;
        REAL.spawn(real)
    }
}

fn fake(root: &Path, mode: &'static str) -> Arc<FakeSession> {
    let script = root.join("fake-runner.sh");
    std::fs::write(&script, FAKE_RUNNER).unwrap();
    Arc::new(FakeSession { script, mode, starts: Mutex::new(vec![]) })
}

async fn wait_until(mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..200 {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

#[cfg(unix)]
#[tokio::test]
async fn a_session_starts_once_serves_reads_and_stops() {
    let root = tempfile::tempdir().unwrap();
    let f = fake(root.path(), "normal");
    let lines = Mutex::new(Vec::<String>::new());
    let log = |l: &str| lines.lock().unwrap().push(l.to_string());
    let run = async {
        let xr = Path::new("/c/r.xctestrun");
        assert!(ensure("U1", xr, &log).await.unwrap(), "the first call starts it");
        assert!(is_live("U1"));
        assert!(!ensure("U1", xr, &log).await.unwrap(), "the second reuses it");
        let started = info(&folder("U1")).unwrap();
        assert_eq!(started.xctestrun, "/c/r.xctestrun");

        let out = read("U1", "com.example.app", Some("Hi"), true, Steps::none(), Duration::from_secs(6)).await.unwrap();
        assert_eq!(out.root.label.as_deref(), Some("com.example.app"));
        assert_eq!(out.wait_text_found, Some(true));
        let out = read("U1", "other.app", None, false, Steps::none(), Duration::from_secs(6)).await.unwrap();
        assert_eq!(out.wait_text_found, Some(false));
        assert!(out.steps.is_empty());
        let steps = ["tap Go", "swipe up"].map(|s| Step::parse(s).unwrap());
        let steps = Steps { steps: &steps, pictures: Path::new("/t/p") };
        let out = read("U1", "other.app", None, false, steps, Duration::from_secs(6)).await.unwrap();
        assert_eq!((out.steps[0].done, out.steps[0].place.as_deref()), (true, Some("app")));
        assert_eq!((out.steps[1].done, out.steps[1].note.as_deref()), (false, Some("no")));
        let e = read("U1", "crash", None, false, Steps::none(), Duration::from_secs(6)).await.unwrap_err();
        assert_eq!(e.to_string(), "The accessibility runner failed: boom");
        let leftovers: Vec<String> = std::fs::read_dir(folder("U1"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("req-") || n.starts_with("out-") || n.starts_with("tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        // A new runner (new Xcode) replaces the session.
        assert!(ensure("U1", Path::new("/c/new.xctestrun"), &log).await.unwrap());
        let replaced = info(&folder("U1")).unwrap();
        assert_ne!(replaced.pid, started.pid);
        assert!(wait_until(|| !is_running(&started)).await, "the old runner was stopped");

        stop_and_wait("U1", Duration::from_secs(10)).await;
        assert!(!is_running(&replaced));
        assert!(!is_live("U1"));
        assert!(std::fs::read_to_string(folder("U1").join("xcodebuild.log")).unwrap().contains("fake runner done"));
    };
    with_dirs(dirs_in(root.path()), shell::with_spawner(f.clone(), run)).await;
    assert_eq!(
        *lines.lock().unwrap(),
        vec!["Starting the accessibility session (once per simulator; later shots reuse it)…"; 2]
    );
    let starts = f.starts.lock().unwrap();
    assert_eq!(starts.len(), 2);
    assert!(starts[0].contains(&"-only-testing:FastIOSAXRunner/AXSnapshotTests/testSession".to_string()));
    assert!(starts[0].contains(&"id=U1".to_string()));
}

#[cfg(unix)]
#[tokio::test]
async fn a_session_that_does_not_answer_is_stopped() {
    let root = tempfile::tempdir().unwrap();
    let f = fake(root.path(), "normal");
    let run = async {
        assert!(ensure("U2", Path::new("/r"), &shot_runner::no_log).await.unwrap());
        let started = info(&folder("U2")).unwrap();
        // Virtual time: the 30 s grace passes at once.
        tokio::time::pause();
        let e = read("U2", "hang", None, false, Steps::none(), Duration::ZERO).await.unwrap_err();
        tokio::time::resume();
        assert_eq!(e.to_string(), "The accessibility session did not answer in time; it was stopped.");
        assert!(wait_until(|| !is_running(&started)).await);
        let e = read("U2", "x", None, false, Steps::none(), Duration::from_secs(1)).await.unwrap_err();
        assert_eq!(e.to_string(), "No accessibility session is running for U2.");
    };
    with_dirs(dirs_in(root.path()), shell::with_spawner(f, run)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_runner_that_dies_at_start_reports_its_log() {
    let root = tempfile::tempdir().unwrap();
    let f = fake(root.path(), "die");
    let e =
        with_dirs(dirs_in(root.path()), shell::with_spawner(f, ensure("U3", Path::new("/r"), &shot_runner::no_log)))
            .await
            .unwrap_err()
            .to_string();
    assert!(
        e.starts_with("The accessibility session ended before it was ready: ")
            || e.starts_with("xcodebuild exited at once; see "),
        "{e}"
    );
    if e.starts_with("The accessibility session ended") {
        assert!(e.ends_with("Testing failed: no device"), "{e}");
    }
}

/// Cancelling a shot while the session starts stops that xcodebuild: a
/// cancelled shot leaves no runner behind.
#[cfg(unix)]
#[tokio::test]
async fn cancelling_a_start_stops_the_runner() {
    let root = tempfile::tempdir().unwrap();
    let f = fake(root.path(), "slow");
    let dirs = dirs_in(root.path());
    let r = tokio::time::timeout(
        Duration::from_millis(700),
        with_dirs(dirs.clone(), shell::with_spawner(f, ensure("U4", Path::new("/r"), &shot_runner::no_log))),
    )
    .await;
    assert!(r.is_err(), "still waiting for the heartbeat when cancelled");
    let started = with_dirs(dirs, async { info(&folder("U4")) }).await.expect("the runner had started");
    assert!(wait_until(|| !is_running(&started)).await, "the half-started runner was stopped");
}
