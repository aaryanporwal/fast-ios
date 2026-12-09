//! Running host tools (xcrun, simctl, launchctl, xcodebuild, codesign).
//!
//! Every tool runs in its own process group with `kill_on_drop`, and the
//! group is killed when the future is dropped. Cancelling the future is
//! cancelling the work: Ctrl-C during `shot`, an MCP client cancelling a
//! `run`, or a timeout all take xcodebuild's own children down too.
//!
//! All spawning goes through [`run`], which uses the task's current
//! [`Spawner`]. Production code uses the real one; tests install a fake with
//! [`with_spawner`] (fios-fake), so no test ever spawns xcrun.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use fios_core::FiosError;

/// What to run.
#[derive(Debug, Clone, Default)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    /// Added to (or overriding) the inherited environment.
    pub env: BTreeMap<String, String>,
    /// Kill the tool (SIGTERM, then SIGKILL 2 s later) after this long and
    /// fail with [`FiosError::Timeout`].
    pub timeout: Option<Duration>,
    /// Fail with [`FiosError::CommandFailed`] when the tool exits non-zero.
    /// True by default through [`Cmd::new`].
    pub check: bool,
    /// Bytes written to the tool's stdin, then closed. None: /dev/null.
    pub stdin: Option<Vec<u8>>,
    pub cwd: Option<String>,
}

impl Cmd {
    pub fn new(program: impl Into<String>) -> Self {
        Self { program: program.into(), check: true, ..Default::default() }
    }
    pub fn arg(mut self, a: impl Into<String>) -> Self {
        self.args.push(a.into());
        self
    }
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }
    pub fn env(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.env.insert(k.into(), v.into());
        self
    }
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = Some(d);
        self
    }
    /// Do not fail on a non-zero exit; inspect [`ShellResult::status`].
    pub fn unchecked(mut self) -> Self {
        self.check = false;
        self
    }
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }
    pub fn cwd(mut self, dir: impl Into<String>) -> Self {
        self.cwd = Some(dir.into());
        self
    }
    /// `program arg1 arg2`, for messages.
    pub fn display(&self) -> String {
        std::iter::once(self.program.as_str()).chain(self.args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
    }
}

#[derive(Debug, Clone, Default)]
pub struct ShellResult {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// True when the tool was killed by the timeout (only seen with `unchecked`).
    pub timed_out: bool,
}

impl ShellResult {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    pub fn ok(&self) -> bool {
        self.status == 0 && !self.timed_out
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Runs a tool. Implemented by [`RealSpawner`] and by fakes.
pub trait Spawner: Send + Sync + 'static {
    /// Runs `cmd` to completion. Must honour `timeout`; must not apply
    /// `check` (that is done by [`run`]).
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>>;

    /// Runs `cmd` and sends its stdout to `out` as it arrives, in chunks
    /// (not split at lines). The result's `stdout` is empty. A fake that
    /// does not override this runs [`Spawner::spawn`] and sends the whole
    /// stdout as one chunk, so scripted output replays through the same
    /// path. Dropping the future kills the tool.
    fn spawn_stream(
        &self,
        cmd: Cmd,
        out: tokio::sync::mpsc::Sender<Vec<u8>>,
    ) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
        Box::pin(async move {
            let mut result = self.spawn(cmd).await?;
            let stdout = std::mem::take(&mut result.stdout);
            if !stdout.is_empty() {
                let _ = out.send(stdout).await;
            }
            Ok(result)
        })
    }
}

tokio::task_local! {
    static SPAWNER: Arc<dyn Spawner>;
}

/// The spawner for the current task: a fake inside [`with_spawner`], the
/// real one otherwise.
pub fn current() -> Arc<dyn Spawner> {
    SPAWNER.try_with(Arc::clone).unwrap_or_else(|_| Arc::new(RealSpawner))
}

/// True inside [`with_spawner`]: a test's fake Mac answers, so code that
/// acts on the real host outside [`run`] (signals, notifications) holds back.
pub fn is_faked() -> bool {
    SPAWNER.try_with(|_| ()).is_ok()
}

/// Runs `fut` with `spawner` answering every [`run`] inside it.
pub async fn with_spawner<F: Future>(spawner: Arc<dyn Spawner>, fut: F) -> F::Output {
    SPAWNER.scope(spawner, fut).await
}

/// Runs a tool through the current spawner.
pub async fn run(cmd: Cmd) -> Result<ShellResult, FiosError> {
    let check = cmd.check;
    let timeout = cmd.timeout;
    let display = cmd.display();
    let result = current().spawn(cmd).await?;
    finish(result, check, timeout, display)
}

/// Runs a long-lived tool (`log stream`) through the current spawner,
/// sending its stdout to `out` in chunks as it arrives. `check` and
/// `timeout` apply as in [`run`]. Dropping the future kills the tool, and
/// a closed receiver makes the real spawner stop it.
pub async fn stream(cmd: Cmd, out: tokio::sync::mpsc::Sender<Vec<u8>>) -> Result<ShellResult, FiosError> {
    let check = cmd.check;
    let timeout = cmd.timeout;
    let display = cmd.display();
    let result = current().spawn_stream(cmd, out).await?;
    finish(result, check, timeout, display)
}

fn finish(
    result: ShellResult,
    check: bool,
    timeout: Option<Duration>,
    display: String,
) -> Result<ShellResult, FiosError> {
    if result.timed_out {
        if check {
            return Err(FiosError::Timeout { command: display, seconds: timeout.map(|d| d.as_secs()).unwrap_or(0) });
        }
        return Ok(result);
    }
    if check && result.status != 0 {
        return Err(FiosError::CommandFailed { command: display, status: result.status, stderr: result.stderr });
    }
    Ok(result)
}

/// `/usr/bin/xcrun <args>`, checked.
pub async fn xcrun<I, S>(args: I) -> Result<ShellResult, FiosError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    run(Cmd::new("/usr/bin/xcrun").args(args)).await
}

/// Spawns real processes with tokio.
pub struct RealSpawner;

impl Spawner for RealSpawner {
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
        Box::pin(spawn_real(cmd))
    }

    fn spawn_stream(
        &self,
        cmd: Cmd,
        out: tokio::sync::mpsc::Sender<Vec<u8>>,
    ) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
        Box::pin(spawn_real_stream(cmd, out))
    }
}

/// Like [`spawn_real`], but stdout goes to `out` as it arrives. When the
/// receiver is closed the tool's group is stopped.
async fn spawn_real_stream(cmd: Cmd, out: tokio::sync::mpsc::Sender<Vec<u8>>) -> Result<ShellResult, FiosError> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    let mut command = tokio::process::Command::new(&cmd.program);
    command
        .args(&cmd.args)
        .envs(&cmd.env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    if let Some(dir) = &cmd.cwd {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(|e| FiosError::CommandFailed {
        command: cmd.display(),
        status: -1,
        stderr: e.to_string(),
    })?;
    let mut guard = GroupGuard { pgid: child.id().map(|p| p as i32) };
    let pgid = guard.pgid;
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut stderr = child.stderr.take().expect("stderr piped");

    let pump = async {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = stdout.read(&mut buf).await?;
            if n == 0 {
                return Ok::<_, std::io::Error>(());
            }
            if out.send(buf[..n].to_vec()).await.is_err() {
                // Nobody listens any more: stop the tool.
                if let Some(pgid) = pgid {
                    crate::sys::kill_group(pgid, crate::sys::SIGTERM);
                }
                return Ok(());
            }
        }
    };
    let work = async {
        let mut e = Vec::new();
        let (rp, re, status) = tokio::join!(pump, stderr.read_to_end(&mut e), child.wait());
        rp?;
        re?;
        Ok::<_, std::io::Error>((status?, e))
    };
    let (status, err, timed_out) = match cmd.timeout {
        None => {
            let (s, e) = work.await?;
            (s, e, false)
        }
        Some(limit) => {
            tokio::pin!(work);
            match tokio::time::timeout(limit, &mut work).await {
                Ok(r) => {
                    let (s, e) = r?;
                    (s, e, false)
                }
                Err(_) => {
                    if let Some(pgid) = pgid {
                        crate::sys::kill_group(pgid, crate::sys::SIGKILL);
                    }
                    let (s, e) = work.await?;
                    (s, e, true)
                }
            }
        }
    };
    guard.disarm();
    Ok(ShellResult {
        status: exit_status_code(&status),
        stdout: Vec::new(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
        timed_out,
    })
}

/// Kills the child's whole process group when dropped before the child was
/// reaped, so a cancelled future leaves nothing behind.
struct GroupGuard {
    pgid: Option<i32>,
}

impl GroupGuard {
    fn disarm(&mut self) {
        self.pgid = None;
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let Some(pgid) = self.pgid {
            crate::sys::kill_group(pgid, crate::sys::SIGKILL);
        }
    }
}

async fn spawn_real(cmd: Cmd) -> Result<ShellResult, FiosError> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut command = tokio::process::Command::new(&cmd.program);
    command
        .args(&cmd.args)
        .envs(&cmd.env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if cmd.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    if let Some(dir) = &cmd.cwd {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(|e| FiosError::CommandFailed {
        command: cmd.display(),
        status: -1,
        stderr: e.to_string(),
    })?;
    let mut guard = GroupGuard { pgid: child.id().map(|p| p as i32) };

    if let Some(bytes) = cmd.stdin.clone()
        && let Some(mut stdin) = child.stdin.take()
    {
        tokio::spawn(async move {
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
        });
    }

    let mut out = child.stdout.take().expect("stdout piped");
    let mut err = child.stderr.take().expect("stderr piped");
    let work = async {
        let mut o = Vec::new();
        let mut e = Vec::new();
        let (ro, re, status) = tokio::join!(out.read_to_end(&mut o), err.read_to_end(&mut e), child.wait());
        ro?;
        re?;
        Ok::<_, std::io::Error>((status?, o, e))
    };

    let (status, stdout, stderr, timed_out) = match cmd.timeout {
        None => {
            let (s, o, e) = work.await?;
            (s, o, e, false)
        }
        Some(limit) => {
            tokio::pin!(work);
            match tokio::time::timeout(limit, &mut work).await {
                Ok(r) => {
                    let (s, o, e) = r?;
                    (s, o, e, false)
                }
                Err(_) => {
                    // SIGTERM the group, give it 2 s, then SIGKILL.
                    if let Some(pgid) = guard.pgid {
                        crate::sys::kill_group(pgid, crate::sys::SIGTERM);
                    }
                    match tokio::time::timeout(Duration::from_secs(2), &mut work).await {
                        Ok(r) => {
                            let (s, o, e) = r?;
                            (s, o, e, true)
                        }
                        Err(_) => {
                            if let Some(pgid) = guard.pgid {
                                crate::sys::kill_group(pgid, crate::sys::SIGKILL);
                            }
                            let (s, o, e) = work.await?;
                            (s, o, e, true)
                        }
                    }
                }
            }
        }
    };
    guard.disarm();
    Ok(ShellResult {
        status: exit_status_code(&status),
        stdout,
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        timed_out,
    })
}

fn exit_status_code(status: &std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    -1
}

/// Starts `program args` in its own process group with stdio on
/// /dev/null and returns at once, without waiting for it: the one way to
/// start work that must outlive the caller (Swift's `posix_spawn` with
/// `POSIX_SPAWN_SETSID`, used for the background template build). A
/// thread reaps it when it exits. Everything else uses [`run`], whose
/// children die with the future.
pub fn spawn_detached(program: &str, args: &[String]) -> bool {
    spawn_detached_with_env(program, args, &[])
}

/// [`spawn_detached`] with extra environment variables (`simctl spawn`
/// passes `SIMCTL_CHILD_*` ones into the simulator).
pub fn spawn_detached_with_env(program: &str, args: &[String], env: &[(String, String)]) -> bool {
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    match command.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_spawn_returns_at_once() {
        let started = std::time::Instant::now();
        assert!(spawn_detached("sleep", &["2".to_string()]));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!spawn_detached("/nonexistent/tool", &[]));
    }

    #[tokio::test]
    async fn runs_and_checks() {
        let r = run(Cmd::new("sh").args(["-c", "printf hi; printf err >&2"])).await.unwrap();
        assert_eq!(r.text(), "hi");
        assert_eq!(r.stderr, "err");
        let e = run(Cmd::new("sh").args(["-c", "exit 3"])).await.unwrap_err();
        assert_eq!(e.code(), "command_failed");
        let r = run(Cmd::new("sh").args(["-c", "exit 3"]).unchecked()).await.unwrap();
        assert_eq!(r.status, 3);
    }

    #[tokio::test]
    async fn timeout_kills_the_group() {
        let started = std::time::Instant::now();
        let e = run(Cmd::new("sh").args(["-c", "sleep 30 & sleep 30"]).timeout(Duration::from_millis(200)))
            .await
            .unwrap_err();
        assert!(matches!(e, FiosError::Timeout { .. }));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn stdin_is_fed() {
        let r = run(Cmd::new("cat").stdin("abc")).await.unwrap();
        assert_eq!(r.text(), "abc");
    }

    #[tokio::test]
    async fn streams_stdout_as_it_arrives() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let run = stream(Cmd::new("sh").args(["-c", "echo a; sleep 0.1; echo b"]), tx);
        let collect = async {
            let mut all = Vec::new();
            while let Some(chunk) = rx.recv().await {
                all.extend(chunk);
            }
            all
        };
        let (r, all) = tokio::join!(run, collect);
        assert!(r.unwrap().stdout.is_empty());
        assert_eq!(all, b"a\nb\n");
    }

    #[tokio::test]
    async fn fake_spawner_streams_its_whole_output() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let r = with_spawner(Arc::new(Echo), stream(Cmd::new("log").arg("stream"), tx)).await.unwrap();
        assert!(r.stdout.is_empty());
        assert_eq!(rx.recv().await.unwrap(), b"log stream");
        assert!(rx.recv().await.is_none());
    }

    struct Echo;
    impl Spawner for Echo {
        fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
            Box::pin(async move { Ok(ShellResult { stdout: cmd.display().into_bytes(), ..Default::default() }) })
        }
    }

    #[tokio::test]
    async fn fake_spawner_is_scoped() {
        let r = with_spawner(Arc::new(Echo), run(Cmd::new("/usr/bin/xcrun").arg("simctl"))).await.unwrap();
        assert_eq!(r.text(), "/usr/bin/xcrun simctl");
    }
}
