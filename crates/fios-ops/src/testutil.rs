//! Test helpers: a scripted Mac behind `fios_host::shell::with_spawner`, and
//! a private state folder and disabled-store root for the test process.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use fios_core::FiosError;
use fios_core::model::SimDevice;
use fios_host::shell::{BoxFuture, Cmd, ShellResult, Spawner, with_spawner};

/// The path `xcrun -f simctl` answers in tests.
pub const SIMCTL: &str = "/Applications/Xcode.app/Contents/Developer/usr/bin/simctl";

type Answer = dyn Fn(&[String]) -> (i32, String) + Send + Sync;

/// Records every command and answers with the closure's `(status, text)`:
/// stdout when the status is 0, stderr otherwise. The closure gets the
/// program first, then the arguments. `xcrun -f simctl` is answered with
/// [`SIMCTL`] and not recorded.
#[derive(Clone)]
pub struct FakeMac {
    calls: Arc<Mutex<Vec<Vec<String>>>>,
    answer: Arc<Answer>,
}

impl FakeMac {
    pub fn new(answer: impl Fn(&[String]) -> (i32, String) + Send + Sync + 'static) -> Self {
        Self { calls: Arc::default(), answer: Arc::new(answer) }
    }

    /// Every command run so far: program, then arguments.
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }

    /// Runs `fut` with this fake answering every tool.
    pub async fn run<F: Future>(&self, fut: F) -> F::Output {
        with_spawner(Arc::new(self.clone()), fut).await
    }
}

impl Spawner for FakeMac {
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
        let mut line = vec![cmd.program.clone()];
        line.extend(cmd.args.iter().cloned());
        let result = if cmd.program == "/usr/bin/xcrun" && cmd.args == ["-f", "simctl"] {
            ShellResult { stdout: format!("{SIMCTL}\n").into_bytes(), ..Default::default() }
        } else {
            self.calls.lock().unwrap().push(line.clone());
            let (status, text) = (self.answer)(&line);
            if status == 0 {
                ShellResult { status, stdout: text.into_bytes(), ..Default::default() }
            } else {
                ShellResult { status, stderr: text, ..Default::default() }
            }
        };
        Box::pin(async move { Ok(result) })
    }
}

/// Points the state folder and the disabled-store root at a temporary
/// folder for the whole test process. Call it first in every test that
/// reads or writes state.
pub fn ready() -> PathBuf {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap());
    let state = dir.path().join("state");
    let tmp = dir.path().join("private-var-tmp");
    fios_host::paths::override_state_dir(Some(state.clone()));
    fios_sim::disabled_store::override_root(Some(tmp));
    state
}

/// A UDID no real simulator has.
pub fn fake_udid() -> String {
    format!("FASTIOS-TEST-{}", uuid::Uuid::new_v4().to_string().to_uppercase())
}

static STATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Serialises async tests that share the state folder.
pub async fn state_lock() -> tokio::sync::MutexGuard<'static, ()> {
    STATE_LOCK.lock().await
}

/// The same, for tests outside a runtime.
pub fn state_lock_blocking() -> tokio::sync::MutexGuard<'static, ()> {
    STATE_LOCK.blocking_lock()
}

pub fn device(udid: &str, state: &str) -> SimDevice {
    SimDevice {
        udid: udid.into(),
        name: "Test iPhone".into(),
        state: state.into(),
        is_available: true,
        runtime_identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
        device_type_identifier: Some("com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro".into()),
    }
}

/// `simctl list devices -j` for `devices`.
pub fn devices_json(devices: &[SimDevice]) -> String {
    let entries: Vec<serde_json::Value> = devices
        .iter()
        .map(|d| {
            serde_json::json!({
                "udid": d.udid, "name": d.name, "state": d.state, "isAvailable": d.is_available,
                "deviceTypeIdentifier": d.device_type_identifier,
            })
        })
        .collect();
    serde_json::json!({ "devices": { "com.apple.CoreSimulator.SimRuntime.iOS-27-0": entries } }).to_string()
}

/// A file in the repository, from this crate's folder.
pub fn repo_file(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel)
}
