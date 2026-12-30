//! Keeps one XCTest runner alive per simulator, so only the first `shot`
//! pays for `xcodebuild` starting a test session (about 10 to 25 s); later
//! shots send a request file and get the tree back in about a second.
//!
//! The session is a detached `xcodebuild test-without-building` running
//! `testSession` (its own process group, so it outlives the fast-ios call).
//! It ends by itself after `FASTIOS_SHOT_IDLE` seconds (default 300) with no
//! request, when the simulator shuts down, or on [`stop`]. While it runs it
//! costs one xcodebuild process on the Mac and the test runner app in the
//! simulator.
//!
//! The protocol, shared with the runner in `runner/AXSnapshotTests.swift`,
//! lives in `$TMPDIR/fast-ios-shot-sessions/<udid>/`:
//! - `session.json`: `{"pid", "startTime", "xctestrun"}` of the xcodebuild;
//! - `heartbeat`: rewritten by the runner every loop (its existence means
//!   ready);
//! - `req-<id>.json`: one request `{"bundleId", "out", "waitText",
//!   "timeout", "acceptOpen", "steps", "pictures"}` (the last two only when
//!   there are steps), written as `tmp-<id>` and renamed;
//! - `out-<id>.json`: the answer (the runner writes `.partial`, then
//!   renames), or `{"error": "…"}`;
//! - `stop`: asks the runner to end after the current read;
//! - `lock`: one starter at a time.
//!
//! The session is started through `fios_host::shell::run` like every other
//! process: a `/bin/sh` wrapper starts xcodebuild in the background, in
//! the wrapper's own process group, with SIGHUP ignored (and SIGINT and
//! SIGQUIT, as for any background job of a non-interactive shell), prints
//! its pid and exits. So neither Ctrl-C nor the end of the calling shell
//! stops the runner, as with the Swift version's `POSIX_SPAWN_SETSID`.
//! (`nohup` is not used: on macOS it fails with "can't detach from
//! console" inside tmux.) A start that is cancelled before the runner is ready
//! stops that xcodebuild again, so a cancelled shot leaves nothing behind.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_core::FiosError;
use fios_core::model::ProcessRef;
use fios_host::shell::{self, Cmd};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::shot_runner::{self, Log, Output, Steps, XCRUN, runner_error};
use crate::steps::Step;
use crate::{dirs, timed_process};

/// `session.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub pid: i32,
    pub start_time: f64,
    pub xctestrun: String,
}

/// `FASTIOS_SHOT_IDLE`, default 300 seconds.
pub fn idle_seconds() -> i64 {
    std::env::var("FASTIOS_SHOT_IDLE").ok().and_then(|v| v.parse().ok()).unwrap_or(300)
}

/// `$TMPDIR/fast-ios-shot-sessions/<udid>`: the test runner in the
/// simulator reads and writes the host's temp folder directly.
pub fn folder(udid: &str) -> PathBuf {
    dirs::temp_dir().join("fast-ios-shot-sessions").join(udid)
}

/// The session described in `dir`, if any.
pub fn info(dir: &Path) -> Option<Info> {
    fios_host::fsx::read_json(&dir.join("session.json"))
}

/// True while the session's xcodebuild runs (same pid and start time).
pub fn is_running(info: &Info) -> bool {
    alive(&ProcessRef { pid: info.pid, start_time: info.start_time, name: String::new() })
}

fn alive(p: &ProcessRef) -> bool {
    // The start-time check comes first and the exit check reads the process
    // table again afterwards, so a process reaped in between is seen as
    // gone: once this says false for a process it never says true again.
    let same_process = fios_host::process::is_alive(p);
    same_process && !exited_after(p.pid)
}

/// Whether the process has exited by now: its entry is gone, or it is a
/// zombie nobody has reaped yet. On macOS the session's xcodebuild is
/// reaped by launchd at once and the start-time check is enough; on Linux
/// (tests) init may reap late or never, so look at the state too.
#[cfg(target_os = "linux")]
fn exited_after(pid: i32) -> bool {
    exited_from_stat(std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().as_deref())
}

#[cfg(not(target_os = "linux"))]
fn exited_after(_pid: i32) -> bool {
    false
}

/// Decides from `/proc/<pid>/stat` read after the start-time check. A
/// missing entry means the process exited and was reaped since then: it is
/// gone, not "not a zombie". (Reading a missing entry as alive made
/// `is_running` flip from false back to true when init reaped the zombie
/// between the two reads, which a CI runner with a prompt reaper hit.)
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn exited_from_stat(stat: Option<&str>) -> bool {
    match stat {
        None => true,
        Some(s) => {
            s.rsplit_once(')').is_none_or(|(_, rest)| matches!(rest.trim_start().chars().next(), Some('Z' | 'X' | 'x')))
        }
    }
}

fn heartbeat_exists(dir: &Path) -> bool {
    dir.join("heartbeat").exists()
}

/// True when a session for this simulator is running and ready.
pub fn is_live(udid: &str) -> bool {
    let dir = folder(udid);
    match info(&dir) {
        Some(i) => is_running(&i) && heartbeat_exists(&dir),
        None => false,
    }
}

fn terminate(pid: i32) {
    fios_host::sys::kill(pid, fios_host::sys::SIGTERM);
}

/// The detached start: `$1` is the log, the rest is the tool. Prints the
/// tool's pid.
pub const DETACHED_SCRIPT: &str = r#"log="$1"; shift; trap '' HUP; "$@" >"$log" 2>&1 </dev/null & echo $!"#;

/// `/bin/sh -c '<DETACHED_SCRIPT>' sh <log> <program> <args…>`
pub fn detached_cmd(program: &str, args: &[String], env: &BTreeMap<String, String>, log: &Path) -> Cmd {
    let mut cmd = Cmd::new("/bin/sh")
        .args(["-c", DETACHED_SCRIPT, "sh"])
        .arg(log.to_string_lossy())
        .arg(program)
        .args(args.iter().cloned());
    for (k, v) in env {
        cmd = cmd.env(k, v);
    }
    cmd
}

/// For fakes: the log path and the tool's argv when `cmd` is a
/// [`detached_cmd`].
pub fn unwrap_detached(cmd: &Cmd) -> Option<(String, Vec<String>)> {
    if cmd.program != "/bin/sh" || cmd.args.len() < 5 || cmd.args[1] != DETACHED_SCRIPT {
        return None;
    }
    Some((cmd.args[3].clone(), cmd.args[4..].to_vec()))
}

/// Starts `program args` detached with its output in `log`; returns its pid.
async fn spawn_detached(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    log: &Path,
) -> Result<i32, FiosError> {
    let result = shell::run(detached_cmd(program, args, env, log)).await?;
    result.text().trim().parse().map_err(|_| runner_error(format!("Cannot start xcodebuild: {}", result.stderr.trim())))
}

/// Stops a session that was started but never became ready, when the
/// start is cancelled or fails.
struct StartGuard {
    process: Option<ProcessRef>,
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        if let Some(p) = self.process.take()
            && alive(&p)
        {
            terminate(p.pid);
        }
    }
}

/// Starts a session unless one is running with this runner. Returns true
/// when this call started it.
pub async fn ensure(udid: &str, xctestrun: &Path, log: Log<'_>) -> Result<bool, FiosError> {
    let dir = folder(udid);
    prune_dead(udid);
    std::fs::create_dir_all(&dir)?;
    // One starter at a time per simulator. flock blocks, so wait for it off
    // the runtime thread.
    let lock_path = dir.join("lock");
    let _lock = tokio::task::spawn_blocking(move || fios_host::fsx::lock(&lock_path))
        .await
        .map_err(|e| FiosError::internal(e.to_string()))?
        .map_err(|_| runner_error(format!("Cannot open the session lock in {}.", dir.display())))?;

    let xctestrun_path = xctestrun.to_string_lossy().into_owned();
    if let Some(current) = info(&dir)
        && is_running(&current)
    {
        if current.xctestrun == xctestrun_path && heartbeat_exists(&dir) {
            return Ok(false);
        }
        terminate(current.pid); // a different runner (new Xcode), or stuck before it was ready
    }
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            if e.file_name() == "lock" {
                continue;
            }
            let p = e.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }

    log("Starting the accessibility session (once per simulator; later shots reuse it)…");
    let env = BTreeMap::from([
        ("TEST_RUNNER_FASTIOS_SESSION_DIR".to_string(), dir.to_string_lossy().into_owned()),
        ("TEST_RUNNER_FASTIOS_IDLE".to_string(), idle_seconds().to_string()),
    ]);
    let args = shot_runner::test_args(xctestrun, udid, "testSession", &dir);
    let pid = spawn_detached(XCRUN, &args, &env, &dir.join("xcodebuild.log")).await?;
    let Some(process) = fios_host::process::of(pid) else {
        return Err(runner_error(format!("xcodebuild exited at once; see {}/xcodebuild.log", dir.display())));
    };
    let mut guard = StartGuard { process: Some(process.clone()) };
    let info = Info { pid, start_time: process.start_time, xctestrun: xctestrun_path };
    std::fs::write(dir.join("session.json"), fios_core::json::to_string(&info)?)?;

    let deadline = Instant::now() + Duration::from_secs(180);
    while !heartbeat_exists(&dir) {
        if !is_running(&info) {
            return Err(runner_error(format!("The accessibility session ended before it was ready: {}", tail(&dir))));
        }
        if Instant::now() >= deadline {
            return Err(runner_error(format!("The accessibility session was not ready after 180 s: {}", tail(&dir))));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    guard.process = None;
    Ok(true)
}

/// A request to the session runner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub bundle_id: String,
    pub out: String,
    pub wait_text: String,
    pub timeout: f64,
    pub accept_open: bool,
    /// Taps, swipes and holds, in order, before the wait.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// Folder for the pictures of holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pictures: Option<String>,
}

/// Removes a cancelled or finished request's files.
struct RequestFiles {
    request: PathBuf,
    out: PathBuf,
}

impl Drop for RequestFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.out);
        let _ = std::fs::remove_file(&self.request);
    }
}

/// Sends one read to the running session and waits for the answer.
pub async fn read(
    udid: &str,
    bundle_id: &str,
    wait_text: Option<&str>,
    accept_open_prompt: bool,
    steps: Steps<'_>,
    timeout: Duration,
) -> Result<Output, FiosError> {
    let dir = folder(udid);
    let Some(info) = info(&dir).filter(is_running) else {
        return Err(runner_error(format!("No accessibility session is running for {udid}.")));
    };
    let id = format!("{}-{}", fios_host::clock::now().timestamp_millis(), shot_runner::new_uuid());
    let out = dir.join(format!("out-{id}.json"));
    let request = Request {
        bundle_id: bundle_id.to_string(),
        out: out.to_string_lossy().into_owned(),
        wait_text: wait_text.unwrap_or("").to_string(),
        timeout: timeout.as_secs() as f64,
        accept_open: accept_open_prompt,
        steps: steps.steps.to_vec(),
        pictures: (!steps.steps.is_empty()).then(|| steps.pictures.to_string_lossy().into_owned()),
    };
    // Written under another name, then renamed: the runner only picks up req-*.json.
    let temp = dir.join(format!("tmp-{id}"));
    let queued = dir.join(format!("req-{id}.json"));
    std::fs::write(&temp, fios_core::json::to_string(&request)?)?;
    if std::fs::rename(&temp, &queued).is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(runner_error(format!("Cannot queue the request in {}.", dir.display())));
    }
    let _files = RequestFiles { request: queued, out: out.clone() };

    let deadline = Instant::now() + shot_runner::steps_time(timeout, steps.steps) + Duration::from_secs(30);
    loop {
        if let Ok(answer) = std::fs::read(&out) {
            if let Ok(serde_json::Value::Object(obj)) = serde_json::from_slice::<serde_json::Value>(&answer)
                && let Some(serde_json::Value::String(error)) = obj.get("error")
            {
                return Err(runner_error(format!("The accessibility runner failed: {error}")));
            }
            return shot_runner::decode_output(&answer);
        }
        if !is_running(&info) {
            return Err(runner_error(format!("The accessibility session ended during the read: {}", tail(&dir))));
        }
        if Instant::now() >= deadline {
            // A session that does not answer is stuck; end it so the next shot starts fresh.
            terminate(info.pid);
            return Err(runner_error("The accessibility session did not answer in time; it was stopped."));
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Asks the session to end (it finishes the current read first).
pub fn stop(udid: &str) {
    let _ = std::fs::write(folder(udid).join("stop"), b"");
}

/// Removes session folders of other simulators whose xcodebuild is gone
/// and that were last touched over an hour ago (deleted simulators).
pub fn prune_dead(udid: &str) {
    let dir = folder(udid);
    let Some(root) = dir.parent() else { return };
    let Ok(entries) = std::fs::read_dir(root) else { return };
    let now = std::time::SystemTime::now();
    for e in entries.flatten() {
        if e.file_name() == udid {
            continue;
        }
        let path = e.path();
        if info(&path).is_some_and(|i| is_running(&i)) {
            continue;
        }
        let touched = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if now.duration_since(touched).map(|d| d.as_secs() > 3600).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// Stops the session and waits until its xcodebuild has exited.
pub async fn stop_and_wait(udid: &str, timeout: Duration) {
    let Some(info) = info(&folder(udid)).filter(is_running) else { return };
    stop(udid);
    let deadline = Instant::now() + timeout;
    while is_running(&info) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if is_running(&info) {
        terminate(info.pid);
    }
    while is_running(&info) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The last 6 lines of the session's xcodebuild log.
pub fn tail(dir: &Path) -> String {
    let text =
        std::fs::read(dir.join("xcodebuild.log")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    timed_process::tail_lines(&text, 6)
}

#[cfg(test)]
mod tests;
