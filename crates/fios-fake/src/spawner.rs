//! The fake Mac as a `fios_host::shell::Spawner`, plus the handle tests use
//! to set it up, break it and inspect it.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use fios_core::{Date, FiosError};
use fios_host::clock::Clock;
use fios_host::shell::{BoxFuture, Cmd, ShellResult, Spawner};
use rand::{RngExt, SeedableRng};
use rand_pcg::Pcg64;
use serde::Serialize;

use crate::catalog::{self, DeviceTypeSpec, JobSpec, RuntimeSpec};
use crate::clock::ManualClock;
use crate::faults::{Action, Matcher, RandomFaults, Target, Trigger};
use crate::timings::Timings;
use crate::world::{self, DeviceInfo, HostAgent, Paths, ToolError, World, WorldSnapshot};

/// One tool run the fake answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    pub seq: u64,
    /// "simctl", "xcodebuild", "launchctl", "ps", … (after unwrapping xcrun).
    pub tool: String,
    /// The program as spawned, such as "/usr/bin/xcrun".
    pub program: String,
    /// The arguments as spawned.
    pub args: Vec<String>,
    #[serde(with = "fios_core::json::date::iso_millis")]
    pub at: Date,
    /// None while it runs, or when the caller dropped it (cancelled).
    pub status: Option<i32>,
    pub timed_out: bool,
}

impl Call {
    /// `program arg1 arg2`.
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_str()).chain(self.args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
    }

    /// The arguments after the tool name and simctl's `--set <path>`.
    pub fn tool_args(&self) -> Vec<String> {
        Invocation::parse(&self.program, &self.args).args
    }
}

pub(crate) struct Shared {
    pub world: Mutex<World>,
    pub clock: Arc<dyn Clock>,
    pub seed: u64,
    _root: Option<tempfile::TempDir>,
}

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Builds a [`FakeMac`].
pub struct FakeMacBuilder {
    seed: u64,
    clock: Option<Arc<dyn Clock>>,
    timings: Timings,
    jobs: Vec<JobSpec>,
    runtimes: Vec<RuntimeSpec>,
    device_types: Vec<DeviceTypeSpec>,
    root: Option<PathBuf>,
    random: RandomFaults,
}

impl FakeMacBuilder {
    /// The seed for UDIDs, pids and random faults.
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// The clock `fios_host::clock::now()` answers with inside
    /// [`FakeMac::scope`]. Default: a [`ManualClock`] at
    /// [`crate::clock::epoch`].
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    pub fn timings(mut self, t: Timings) -> Self {
        self.timings = t;
        self
    }

    pub fn jobs(mut self, jobs: Vec<JobSpec>) -> Self {
        self.jobs = jobs;
        self
    }

    pub fn runtimes(mut self, runtimes: Vec<RuntimeSpec>) -> Self {
        self.runtimes = runtimes;
        self
    }

    pub fn device_types(mut self, types: Vec<DeviceTypeSpec>) -> Self {
        self.device_types = types;
        self
    }

    /// Keep the fake's files here instead of a temporary folder that is
    /// removed with the fake.
    pub fn root(mut self, dir: impl Into<PathBuf>) -> Self {
        self.root = Some(dir.into());
        self
    }

    pub fn random_faults(mut self, r: RandomFaults) -> Self {
        self.random = r;
        self
    }

    pub fn build(self) -> FakeMac {
        let (tmp, root) = match self.root {
            Some(r) => (None, r),
            None => {
                let t =
                    tempfile::Builder::new().prefix("fios-fake-").tempdir().expect("temporary folder for the fake Mac");
                let p = t.path().to_path_buf();
                (Some(t), p)
            }
        };
        let paths = Paths::new(&root);
        for dir in [&paths.default_set, &paths.xctest_set, &paths.var_tmp, &paths.runtimes] {
            std::fs::create_dir_all(dir).expect("fake Mac folders");
        }
        world::write_runtime_roots(&paths, &self.runtimes, &self.jobs);
        let clock = self.clock.unwrap_or_else(|| Arc::new(ManualClock::at_epoch()));
        let mut sets = BTreeMap::new();
        sets.insert(paths.default_set.clone(), BTreeMap::new());
        sets.insert(paths.xctest_set.clone(), BTreeMap::new());
        let world = World {
            rng: Pcg64::seed_from_u64(self.seed),
            next_pid: 1000,
            paths,
            runtimes: self.runtimes,
            device_types: self.device_types,
            jobs: self.jobs,
            sets,
            agents: BTreeMap::new(),
            calls: Vec::new(),
            triggers: Vec::new(),
            timings: self.timings,
            random: self.random,
            clock: clock.clone(),
            boot_failures: BTreeMap::new(),
            boot_hangs: BTreeMap::new(),
            next_call: 0,
        };
        FakeMac { shared: Arc::new(Shared { world: Mutex::new(world), clock, seed: self.seed, _root: tmp }) }
    }
}

/// A deterministic fake Mac. Cheap to clone: clones share one Mac.
///
/// ```ignore
/// let mac = FakeMac::new();
/// let udid = mac.add_device("iPhone 18 Pro", "iPhone 18 Pro", None);
/// mac.scope(async {
///     let out = fios_host::shell::xcrun(["simctl", "boot", &udid]).await?;
///     // …the code under test spawns simctl, launchctl, xcodebuild…
/// }).await;
/// ```
#[derive(Clone)]
pub struct FakeMac {
    pub(crate) shared: Arc<Shared>,
}

impl Default for FakeMac {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeMac {
    pub fn builder() -> FakeMacBuilder {
        FakeMacBuilder {
            seed: 0,
            clock: None,
            timings: Timings::default(),
            jobs: catalog::default_jobs(),
            runtimes: catalog::default_runtimes(),
            device_types: catalog::default_device_types(),
            root: None,
            random: RandomFaults::default(),
        }
    }

    /// Seed 0, default runtimes and jobs, realistic timings.
    pub fn new() -> Self {
        Self::builder().build()
    }

    pub fn seed(&self) -> u64 {
        self.shared.seed
    }

    /// The `Spawner` to install with `fios_host::shell::with_spawner`.
    pub fn spawner(&self) -> Arc<dyn Spawner> {
        Arc::new(FakeSpawner { shared: self.shared.clone() })
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        self.shared.clock.clone()
    }

    /// Runs `fut` with this Mac answering every `fios_host::shell::run`
    /// and its clock answering `fios_host::clock::now`. Task-locals do not
    /// cross `tokio::spawn`: a task spawned inside must be scoped again.
    pub async fn scope<F: Future>(&self, fut: F) -> F::Output {
        fios_host::clock::with_clock(self.clock(), fios_host::shell::with_spawner(self.spawner(), fut)).await
    }

    pub(crate) fn world(&self) -> MutexGuard<'_, World> {
        self.shared.lock()
    }

    // MARK: paths

    pub fn root(&self) -> PathBuf {
        self.world().paths.root.clone()
    }
    /// What `~` is on the fake Mac.
    pub fn home(&self) -> PathBuf {
        self.world().paths.home.clone()
    }
    /// `~/Library/Developer/CoreSimulator/Devices`.
    pub fn default_set(&self) -> PathBuf {
        self.world().paths.default_set.clone()
    }
    /// `~/Library/Developer/XCTestDevices`.
    pub fn xctest_set(&self) -> PathBuf {
        self.world().paths.xctest_set.clone()
    }
    /// The fake `/private/var/tmp`.
    pub fn var_tmp(&self) -> PathBuf {
        self.world().paths.var_tmp.clone()
    }
    /// `<var tmp>/com.apple.CoreSimulator.SimDevice.<UDID>/disabled.plist`.
    pub fn disabled_plist_path(&self, udid: &str) -> PathBuf {
        self.world().paths.disabled_plist(udid)
    }
    pub fn runtime_root(&self, runtime: &str) -> PathBuf {
        self.world().paths.runtime_root(runtime)
    }
    /// A new empty folder under the fake's root, usable as a custom device
    /// set (`--set`).
    pub fn new_set_folder(&self, name: &str) -> PathBuf {
        let p = self.root().join("sets").join(name);
        std::fs::create_dir_all(&p).expect("device set folder");
        p
    }

    // MARK: the outside world (a person, Xcode, macOS)

    /// Creates a simulator in the default set (or `set`), as `simctl
    /// create` would. `device_type` and `runtime` take identifiers or names.
    pub fn add_device(&self, name: &str, device_type: &str, runtime: Option<&str>) -> String {
        self.try_add_device(None, name, device_type, runtime).expect("add_device")
    }

    pub fn try_add_device(
        &self,
        set: Option<&Path>,
        name: &str,
        device_type: &str,
        runtime: Option<&str>,
    ) -> Result<String, ToolError> {
        self.world().create(set, name, device_type, runtime)
    }

    /// Boots a simulator wherever it lives (no simctl call is recorded).
    pub fn boot(&self, udid: &str) -> Result<(), ToolError> {
        let mut w = self.world();
        let set = w.find(udid).ok_or_else(|| ToolError::invalid_device(udid))?;
        w.boot(&set, udid)
    }

    pub fn shutdown(&self, udid: &str) -> Result<(), ToolError> {
        let mut w = self.world();
        let set = w.find(udid).ok_or_else(|| ToolError::invalid_device(udid))?;
        w.shutdown(&set, udid)
    }

    pub fn delete(&self, udid: &str) -> Result<(), ToolError> {
        let mut w = self.world();
        let set = w.find(udid).ok_or_else(|| ToolError::invalid_device(udid))?;
        w.delete(&set, udid)
    }

    pub fn clone_device(&self, udid: &str, name: &str, dest: Option<&Path>) -> Result<String, ToolError> {
        let mut w = self.world();
        let set = w.find(udid).ok_or_else(|| ToolError::invalid_device(udid))?;
        w.clone_device(Some(&set), udid, name, dest)
    }

    /// Empties /private/var/tmp: every simulator's overrides are gone.
    pub fn wipe_var_tmp(&self) {
        self.world().wipe_var_tmp();
    }

    /// A Mac restart.
    pub fn reboot_mac(&self) {
        self.world().reboot_mac();
    }

    /// Writes a simulator's disabled.plist directly (what fast-ios does to
    /// a stopped simulator).
    pub fn write_disabled(&self, udid: &str, entries: &BTreeMap<String, bool>) {
        let path = self.disabled_plist_path(udid);
        world::write_overrides(&path, entries);
    }

    /// Lines the next `log stream` in this simulator prints.
    pub fn push_log_lines(&self, udid: &str, lines: &[&str]) {
        let mut w = self.world();
        if let Some(set) = w.find(udid)
            && let Ok(d) = w.device_mut(&set, udid)
        {
            d.log_lines.extend(lines.iter().map(|s| s.to_string()));
        }
    }

    /// Installs an app in a simulator directly.
    pub fn install_app(&self, udid: &str, bundle_id: &str, executable: &str) -> Result<(), ToolError> {
        let mut w = self.world();
        let set = w.find(udid).ok_or_else(|| ToolError::invalid_device(udid))?;
        let d = w.device_mut(&set, udid)?;
        d.apps.insert(
            bundle_id.into(),
            world::App {
                bundle_id: bundle_id.into(),
                executable: executable.into(),
                name: executable.into(),
                source: format!("/fake/{executable}.app"),
            },
        );
        Ok(())
    }

    // MARK: faults

    pub fn add_trigger(&self, t: Trigger) {
        self.world().triggers.push(t);
    }

    /// Starts a trigger on runs that match: `mac.on(Matcher::simctl("boot")).fail(149, "…")`.
    pub fn on(&self, matcher: Matcher) -> TriggerBuilder<'_> {
        TriggerBuilder { mac: self, matcher, skip: 0, times: Some(1) }
    }

    pub fn clear_triggers(&self) {
        self.world().triggers.clear();
    }

    /// The next `n` boots of `udid` ("*": of any simulator) fail.
    pub fn fail_boots(&self, udid: &str, n: u32) {
        *self.world().boot_failures.entry(udid.into()).or_default() += n;
    }

    /// The next `n` boots of `udid` ("*": any) never finish: `bootstatus`
    /// hangs until its timeout.
    pub fn hang_boots(&self, udid: &str, n: u32) {
        *self.world().boot_hangs.entry(udid.into()).or_default() += n;
    }

    pub fn set_random_faults(&self, r: RandomFaults) {
        self.world().random = r;
    }

    pub fn set_timings(&self, t: Timings) {
        self.world().timings = t;
    }

    pub fn timings(&self) -> Timings {
        self.world().timings.clone()
    }

    // MARK: inspection

    pub fn devices(&self) -> Vec<DeviceInfo> {
        self.snapshot().devices
    }

    pub fn device(&self, udid: &str) -> Option<DeviceInfo> {
        self.snapshot().devices.into_iter().find(|d| d.udid.eq_ignore_ascii_case(udid))
    }

    /// The simulator's disabled.plist as it is on disk now.
    pub fn disabled_on_disk(&self, udid: &str) -> BTreeMap<String, bool> {
        world::read_overrides(&self.disabled_plist_path(udid))
    }

    pub fn snapshot(&self) -> WorldSnapshot {
        self.world().snapshot()
    }

    pub fn calls(&self) -> Vec<Call> {
        self.world().calls.clone()
    }

    pub fn calls_matching(&self, m: &Matcher) -> Vec<Call> {
        self.calls().into_iter().filter(|c| m.matches(&c.tool, &c.tool_args())).collect()
    }

    pub fn clear_calls(&self) {
        self.world().calls.clear();
    }

    /// Host LaunchAgents launchd has loaded.
    pub fn host_agents(&self) -> Vec<HostAgent> {
        self.world().agents.values().cloned().collect()
    }

    /// A deterministic digest of the observable world (devices, overrides
    /// on disk, agents) and the call log: two runs with the same seed and
    /// steps have the same digest.
    pub fn digest(&self) -> String {
        use sha2::Digest;
        let snapshot = self.snapshot();
        let calls: Vec<(String, Vec<String>, Option<i32>)> =
            self.calls().into_iter().map(|c| (c.tool, normalize_args(&c.args, &self.root()), c.status)).collect();
        let text = serde_json::to_string(&(normalize_snapshot(snapshot, &self.root()), calls)).unwrap_or_default();
        hex::encode(sha2::Sha256::digest(text.as_bytes()))
    }
}

fn normalize_args(args: &[String], root: &Path) -> Vec<String> {
    let root = root.to_string_lossy();
    args.iter().map(|a| a.replace(root.as_ref(), "<root>")).collect()
}

fn normalize_snapshot(mut s: WorldSnapshot, root: &Path) -> WorldSnapshot {
    let root = root.to_string_lossy();
    for d in &mut s.devices {
        d.device_set = d.device_set.replace(root.as_ref(), "<root>");
    }
    s
}

/// Builds a [`Trigger`] from [`FakeMac::on`].
pub struct TriggerBuilder<'a> {
    mac: &'a FakeMac,
    matcher: Matcher,
    skip: u32,
    times: Option<u32>,
}

impl TriggerBuilder<'_> {
    /// Let `n` matching runs through first.
    pub fn after(mut self, n: u32) -> Self {
        self.skip = n;
        self
    }
    /// Fire `n` times (default once).
    pub fn times(mut self, n: u32) -> Self {
        self.times = Some(n);
        self
    }
    /// Fire on every matching run.
    pub fn always(mut self) -> Self {
        self.times = None;
        self
    }
    pub fn then(self, action: Action) {
        let mut t = Trigger::new(self.matcher, action).skip(self.skip);
        t.times = self.times;
        self.mac.add_trigger(t);
    }
    pub fn fail(self, status: i32, stderr: &str) {
        self.then(Action::Fail { status, stderr: stderr.into() })
    }
    pub fn respond(self, status: i32, stdout: &str) {
        self.then(Action::Respond { status, stdout: stdout.into(), stderr: String::new() })
    }
    pub fn delay(self, d: Duration) {
        self.then(Action::Delay(d))
    }
    pub fn hang(self) {
        self.then(Action::Hang)
    }
    pub fn delete_target_first(self) {
        self.then(Action::DeleteDevice(Target::Command))
    }
    pub fn delete_target_during(self) {
        self.then(Action::DeleteDeviceAfter(Target::Command))
    }
    pub fn wipe_var_tmp_first(self) {
        self.then(Action::WipeVarTmp)
    }
    pub fn reboot_mac_first(self) {
        self.then(Action::RebootMac)
    }
}

// MARK: running a tool

/// A spawned command, unwrapped: `xcrun simctl --set X boot U` is tool
/// "simctl", set X, args ["boot", "U"].
#[derive(Debug, Clone)]
pub(crate) struct Invocation {
    pub tool: String,
    pub set: Option<PathBuf>,
    pub args: Vec<String>,
}

impl Invocation {
    pub fn parse(program: &str, args: &[String]) -> Self {
        let base = program.rsplit('/').next().unwrap_or(program).to_string();
        let (tool, mut rest) = if base == "xcrun" {
            let mut rest: Vec<String> = args.to_vec();
            // xcrun's own flags (`--sdk x`, `-v`) come before the tool.
            while let Some(first) = rest.first() {
                if first == "--sdk" || first == "--toolchain" {
                    rest.drain(..2.min(rest.len()));
                } else if first.starts_with('-') {
                    rest.remove(0);
                } else {
                    break;
                }
            }
            if rest.is_empty() {
                ("xcrun".to_string(), rest)
            } else {
                let t = rest.remove(0);
                (t.rsplit('/').next().unwrap_or(&t).to_string(), rest)
            }
        } else {
            (base, args.to_vec())
        };
        let mut set = None;
        if tool == "simctl"
            && let Some(i) = rest.iter().position(|a| a == "--set")
            && i + 1 < rest.len()
        {
            set = Some(PathBuf::from(&rest[i + 1]));
            rest.drain(i..i + 2);
        }
        Self { tool, set, args: rest }
    }
}

/// What a tool run produced.
#[derive(Debug, Clone, Default)]
pub(crate) struct Out {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Out {
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self { status: 0, stdout: stdout.into(), stderr: String::new() }
    }
    pub fn empty() -> Self {
        Self::default()
    }
    pub fn status(status: i32, stdout: impl Into<Vec<u8>>, stderr: impl Into<String>) -> Self {
        Self { status, stdout: stdout.into(), stderr: stderr.into() }
    }
}

impl From<ToolError> for Out {
    fn from(e: ToolError) -> Self {
        Self { status: e.status, stdout: Vec::new(), stderr: e.stderr }
    }
}

impl<T: Into<Out>> From<Result<T, ToolError>> for Out {
    fn from(r: Result<T, ToolError>) -> Self {
        match r {
            Ok(o) => o.into(),
            Err(e) => e.into(),
        }
    }
}

struct FakeSpawner {
    shared: Arc<Shared>,
}

impl Spawner for FakeSpawner {
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
        Box::pin(exec(self.shared.clone(), cmd))
    }
}

/// Marks the call as cancelled unless it finished.
struct CallGuard {
    shared: Arc<Shared>,
    seq: u64,
    done: bool,
}

impl CallGuard {
    fn finish(&mut self, status: i32, timed_out: bool) {
        self.done = true;
        let mut w = self.shared.lock();
        if let Some(c) = w.calls.iter_mut().rev().find(|c| c.seq == self.seq) {
            c.status = Some(status);
            c.timed_out = timed_out;
        }
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if !self.done {
            tracing::debug!(seq = self.seq, "fake tool run dropped before it finished");
        }
    }
}

async fn exec(shared: Arc<Shared>, cmd: Cmd) -> Result<ShellResult, FiosError> {
    let inv = Invocation::parse(&cmd.program, &cmd.args);
    let seq = {
        let mut w = shared.lock();
        w.next_call += 1;
        let seq = w.next_call;
        let at = w.now();
        w.calls.push(Call {
            seq,
            tool: inv.tool.clone(),
            program: cmd.program.clone(),
            args: cmd.args.clone(),
            at,
            status: None,
            timed_out: false,
        });
        seq
    };
    let mut guard = CallGuard { shared: shared.clone(), seq, done: false };
    let work = run(shared.clone(), inv, cmd.stdin.clone());
    let (out, timed_out) = match cmd.timeout {
        Some(limit) => match tokio::time::timeout(limit, work).await {
            Ok(out) => (out, false),
            // The real spawner sends SIGTERM to the group: 128 + 15.
            Err(_) => (Out::status(143, Vec::new(), String::new()), true),
        },
        None => (work.await, false),
    };
    guard.finish(out.status, timed_out);
    Ok(ShellResult { status: out.status, stdout: out.stdout, stderr: out.stderr, timed_out })
}

async fn run(shared: Arc<Shared>, inv: Invocation, stdin: Option<Vec<u8>>) -> Out {
    // Scripted faults, then random slowness, both decided before the tool runs.
    let (actions, slow) = {
        let mut w = shared.lock();
        let mut actions = Vec::new();
        for t in w.triggers.iter_mut() {
            if t.matcher.matches(&inv.tool, &inv.args) && t.hit() {
                actions.push(t.action.clone());
            }
        }
        w.triggers.retain(|t| !t.exhausted());
        let chance = w.random.slow.min(1.0);
        let slow = if chance > 0.0 && w.rng.random_bool(chance) {
            let max = w.random.slow_max.as_millis().max(1) as u64;
            Some(Duration::from_millis(w.rng.random_range(0..max)))
        } else {
            None
        };
        (actions, slow)
    };
    let mut after = Vec::new();
    for action in actions {
        match action {
            Action::Fail { status, stderr } => {
                let mut stderr = stderr;
                if !stderr.is_empty() && !stderr.ends_with('\n') {
                    stderr.push('\n');
                }
                return Out::status(status, Vec::new(), stderr);
            }
            Action::Respond { status, stdout, stderr } => return Out::status(status, stdout.into_bytes(), stderr),
            Action::Delay(d) => tokio::time::sleep(d).await,
            Action::Hang => std::future::pending::<()>().await,
            Action::DeleteDevice(t) => apply_to_target(&shared, &inv, &t, |w, set, u| w.delete(set, u).map(|_| ())),
            Action::ShutdownDevice(t) => apply_to_target(&shared, &inv, &t, |w, set, u| w.shutdown(set, u)),
            Action::DeleteDeviceAfter(t) => after.push(t),
            Action::WipeVarTmp => shared.lock().wipe_var_tmp(),
            Action::RebootMac => shared.lock().reboot_mac(),
        }
    }
    if let Some(d) = slow {
        tokio::time::sleep(d).await;
    }
    let out = match inv.tool.as_str() {
        "simctl" => crate::simctl::run(&shared, inv.set.clone(), inv.args.clone()).await,
        "xcodebuild" => crate::xcodebuild::run(&shared, inv.args.clone()).await,
        "launchctl" => crate::host::launchctl(&shared, &inv.args),
        "ps" => crate::host::ps(&shared, &inv.args),
        "pgrep" => crate::host::pgrep(&shared, &inv.args),
        "top" => crate::host::top(&shared, &inv.args),
        "footprint" => crate::host::footprint(&shared, &inv.args),
        "id" => crate::host::id(&inv.args),
        "true" => Out::empty(),
        "false" => Out::status(1, Vec::new(), String::new()),
        "cat" => Out::ok(stdin.unwrap_or_default()),
        other => Out::status(127, Vec::new(), format!("fake Mac: {other}: command not found\n")),
    };
    for t in after {
        apply_to_target(&shared, &inv, &t, |w, set, u| w.delete(set, u).map(|_| ()));
    }
    out
}

fn apply_to_target(
    shared: &Shared,
    inv: &Invocation,
    target: &Target,
    f: impl FnOnce(&mut World, &Path, &str) -> Result<(), ToolError>,
) {
    let mut w = shared.lock();
    let udid = match target {
        Target::Udid(u) => Some(u.clone()),
        Target::Command => command_udid(&inv.args),
        Target::First => {
            let set = w.paths.default_set.clone();
            w.devices(&set).next().map(|d| d.udid.clone())
        }
    };
    let Some(udid) = udid else { return };
    let Some(set) = w.find(&udid) else { return };
    let real = w.devices(&set).find(|d| d.udid.eq_ignore_ascii_case(&udid)).map(|d| d.udid.clone());
    if let Some(real) = real {
        let _ = f(&mut w, &set, &real);
    }
}

/// The first UDID among the arguments: `boot <UDID>`, `id=<UDID>`.
pub(crate) fn command_udid(args: &[String]) -> Option<String> {
    for a in args {
        for part in a.split([',', '=', ' ']) {
            if fios_host::process::is_uuid(part) {
                return Some(part.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn invocation_unwraps_xcrun_and_set() {
        let i = Invocation::parse("/usr/bin/xcrun", &s(&["simctl", "--set", "/x", "boot", "U"]));
        assert_eq!(i.tool, "simctl");
        assert_eq!(i.set.as_deref(), Some(Path::new("/x")));
        assert_eq!(i.args, s(&["boot", "U"]));
        let i = Invocation::parse("/usr/bin/xcrun", &s(&["--sdk", "iphonesimulator", "xcodebuild", "-version"]));
        assert_eq!(i.tool, "xcodebuild");
        assert_eq!(i.args, s(&["-version"]));
        let i = Invocation::parse("/bin/launchctl", &s(&["print", "gui/501/x"]));
        assert_eq!(i.tool, "launchctl");
    }

    #[test]
    fn finds_the_command_udid() {
        let u = "0A1B2C3D-1111-2222-3333-444455556666";
        assert_eq!(command_udid(&s(&["boot", u])).as_deref(), Some(u));
        assert_eq!(command_udid(&s(&["-destination", &format!("platform=iOS Simulator,id={u}")])).as_deref(), Some(u));
        assert_eq!(command_udid(&s(&["list"])), None);
    }
}
