//! Runs a host tool with extra environment and a timeout, writing its
//! merged output to a file (xcodebuild output can be megabytes).
//!
//! The tool runs through `fios_host::shell::run` like every other process:
//! a `/bin/sh` wrapper only redirects stdout and stderr into the log and
//! then `exec`s the tool, so it stays in the process group that `shell::run`
//! kills when the future is dropped or the timeout passes.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use fios_core::FiosError;
use fios_host::shell::{self, Cmd};

/// How the tool ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub status: i32,
    pub timed_out: bool,
    /// The last lines of output, for error messages.
    pub tail: String,
}

/// The wrapper script: `$1` is the log, the rest is the tool and its arguments.
pub const LOGGED_SCRIPT: &str = r#"log="$1"; shift; exec "$@" >"$log" 2>&1"#;

/// `/bin/sh -c '<LOGGED_SCRIPT>' sh <log> <program> <args…>`
pub fn logged_cmd(program: &str, args: &[String], env: &BTreeMap<String, String>, log: &Path) -> Cmd {
    let mut cmd = Cmd::new("/bin/sh")
        .args(["-c", LOGGED_SCRIPT, "sh"])
        .arg(log.to_string_lossy())
        .arg(program)
        .args(args.iter().cloned())
        .unchecked();
    for (k, v) in env {
        cmd = cmd.env(k, v);
    }
    cmd
}

/// For fakes: the log path and the wrapped tool's argv when `cmd` is a
/// [`logged_cmd`].
pub fn unwrap_logged(cmd: &Cmd) -> Option<(String, Vec<String>)> {
    if cmd.program != "/bin/sh" || cmd.args.len() < 5 || cmd.args[1] != LOGGED_SCRIPT {
        return None;
    }
    Some((cmd.args[3].clone(), cmd.args[4..].to_vec()))
}

/// The last `n` non-empty lines of `text` (Swift's `split` drops empty ones).
pub fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Runs `program args` with `env` added, killing it after `timeout`; its
/// merged output goes to `log`. The tail is the last 8 lines.
pub async fn run(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    timeout: Duration,
    log: &Path,
) -> Result<Outcome, FiosError> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(log, b"")?;
    let result = shell::run(logged_cmd(program, args, env, log).timeout(timeout)).await?;
    let text = std::fs::read(log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    Ok(Outcome { status: result.status, timed_out: result.timed_out, tail: tail_lines(&text, 8) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_drops_empty_lines() {
        assert_eq!(tail_lines("a\n\nb\nc\n", 2), "b\nc");
        assert_eq!(tail_lines("", 8), "");
        assert_eq!(tail_lines("x", 8), "x");
    }

    #[test]
    fn wraps_and_unwraps() {
        let env = BTreeMap::from([("A".to_string(), "1".to_string())]);
        let cmd = logged_cmd("/usr/bin/xcrun", &["xcodebuild".into(), "-quiet".into()], &env, Path::new("/l/b.log"));
        assert_eq!(cmd.env["A"], "1");
        assert!(!cmd.check);
        let (log, argv) = unwrap_logged(&cmd).unwrap();
        assert_eq!(log, "/l/b.log");
        assert_eq!(argv, vec!["/usr/bin/xcrun", "xcodebuild", "-quiet"]);
        assert!(unwrap_logged(&Cmd::new("/usr/bin/xcrun")).is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn merges_output_into_the_log_and_reports_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out.log");
        let env = BTreeMap::from([("FIOS_X".to_string(), "x-value".to_string())]);
        let args: Vec<String> =
            vec!["-c".into(), "for i in 1 2 3 4 5 6 7 8 9; do echo line$i; done; echo $FIOS_X >&2; exit 3".into()];
        let o = run("/bin/sh", &args, &env, Duration::from_secs(20), &log).await.unwrap();
        assert_eq!(o.status, 3);
        assert!(!o.timed_out);
        assert_eq!(o.tail, "line3\nline4\nline5\nline6\nline7\nline8\nline9\nx-value");
        assert!(std::fs::read_to_string(&log).unwrap().starts_with("line1\n"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_kills_the_tool() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out.log");
        let started = std::time::Instant::now();
        let o = run(
            "/bin/sh",
            &["-c".into(), "echo started; sleep 30".into()],
            &BTreeMap::new(),
            Duration::from_millis(300),
            &log,
        )
        .await
        .unwrap();
        assert!(o.timed_out);
        assert_eq!(o.tail, "started");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
