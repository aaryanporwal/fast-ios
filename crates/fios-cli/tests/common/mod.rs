//! Runs the built `fast-ios` program. Every run gets its own state folder
//! and a test LaunchAgent label, so nothing here can touch real state or the
//! real helper.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const TEST_LABEL: &str = "dev.fast-ios.cli-test";

pub struct Run {
    pub status: i32,
    pub out: String,
    pub err: String,
    pub out_bytes: Vec<u8>,
    pub err_bytes: Vec<u8>,
    pub elapsed: Duration,
}

pub fn temp() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("fast-ios-test-").tempdir().expect("temp dir")
}

/// Runs `fast-ios args…` with `state` as its state folder and `env` added.
pub fn run_in(args: &[&str], state: &Path, env: &[(&str, &str)]) -> Run {
    let mut cmd = assert_cmd::Command::cargo_bin("fast-ios").expect("fast-ios is built");
    cmd.args(args);
    for k in ["NO_COLOR", "FORCE_COLOR", "CLICOLOR", "CLICOLOR_FORCE", "FASTIOS_DEVICE_SET", "COLORTERM"] {
        cmd.env_remove(k);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("FASTIOS_STATE_DIR", state);
    cmd.env("FASTIOS_AGENT_LABEL", TEST_LABEL);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.write_stdin("");
    cmd.timeout(Duration::from_secs(60));
    let start = Instant::now();
    let out = cmd.output().expect("fast-ios ran");
    Run {
        status: out.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&out.stdout).into_owned(),
        err: String::from_utf8_lossy(&out.stderr).into_owned(),
        out_bytes: out.stdout,
        err_bytes: out.stderr,
        elapsed: start.elapsed(),
    }
}

/// Runs with a fresh state folder in which the welcome was already shown.
pub fn run(args: &[&str]) -> Run {
    run_env(args, &[])
}

pub fn run_env(args: &[&str], env: &[(&str, &str)]) -> Run {
    let dir = temp();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("welcomed"), b"").unwrap();
    run_in(args, &state, env)
}

/// Every command `fast-ios help` lists.
pub fn commands() -> Vec<String> {
    let help = run(&["help"]);
    help.out
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("  ")?;
            let word = rest.split(' ').next()?;
            word.chars().next().filter(char::is_ascii_alphabetic).map(|_| word.to_string())
        })
        .collect()
}

/// The repository root.
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Escape codes removed. Backticks are set aside too: in colour, a
/// `command` is shown in the accent colour instead of between backticks.
pub fn strip(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for d in chars.by_ref() {
                if d == 'm' {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out.replace('`', "")
}

pub fn words(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('`', "")
}

pub const ESC: u8 = 0x1b;
