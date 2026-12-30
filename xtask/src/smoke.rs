//! `cargo xtask smoke`: the built app opens, works and quits.
//!
//! Starts the menu bar app from target/bundle/fast-ios.app with
//! `--self-test`, which clicks the tiger, goes through onboarding, uses the
//! panel and quits (crates/fios-bar/src/self_test.rs), then starts it once
//! more as on a new Mac and checks it stays up. Last, an older copy updates
//! itself to the built zip (smoke_update.rs). A crash, a step that never
//! finishes, or a hang fails the task, and with it the release.
//!
//! It runs on canned data with a home and state folder of its own and leaves
//! the installed app alone. Two things reach the real account: Sparkle keeps
//! a few preferences under the app's bundle id, and macOS opens the updated
//! copy as a normal app for the moment until this stops it. It needs the
//! screen for about a minute: windows open in front of what you are doing,
//! and the screen must stay unlocked.

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::util::{Result, fail, usage};
use crate::{bundle, smoke_update};

/// The whole click-through; each step has a shorter limit of its own.
const SELF_TEST_LIMIT: Duration = Duration::from_secs(180);
/// How long a plain launch must stay up.
const PLAIN_LAUNCH: Duration = Duration::from_secs(8);

pub fn run(args: &[String]) -> Result {
    let mut bin = bundle::app_path().join("Contents/MacOS/FastIOSBar");
    let mut update = true;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--no-update" => update = false,
            "--bin" => bin = PathBuf::from(it.next().ok_or_else(|| usage("--bin needs a path"))?),
            other => return Err(usage(format!("smoke has no option `{other}`"))),
        }
    }
    if !bin.is_file() {
        return Err(fail(format!("no {}. Run `cargo xtask bundle` first, or pass --bin.", bin.display())));
    }
    let home = Home::new()?;

    println!("smoke: the app clicks through onboarding and the panel, then quits");
    let mut app = App::start(&bin, &["--self-test"], &home.0)?;
    let status = app.wait(SELF_TEST_LIMIT)?;
    let lines = app.output();
    verdict(status, &lines).map_err(|e| fail(format!("{e}{}\n{}", locked_screen_note(), tail(&lines))))?;

    println!("smoke: a plain first launch stays up for {}s", PLAIN_LAUNCH.as_secs());
    let mut app = App::start(&bin, &[], &home.0)?;
    if let Some(status) = app.wait(PLAIN_LAUNCH)? {
        return Err(fail(format!("the app quit by itself ({status})\n{}", tail(&app.output()))));
    }
    drop(app);
    if update {
        smoke_update::run(&home)?;
    }
    println!("smoke: passed");
    Ok(())
}

/// What the self test's end says. `None` is a run that did not end.
fn verdict(status: Option<ExitStatus>, lines: &[String]) -> std::result::Result<(), String> {
    let last = lines.iter().rev().find_map(|l| l.strip_prefix("fastiosbar self-test: ")).unwrap_or("starting");
    let Some(status) = status else {
        return Err(format!("the app hung at \"{last}\""));
    };
    if let Some(why) = lines.iter().find_map(|l| l.strip_prefix("fastiosbar self-test failed: ")) {
        return Err(format!("the self test failed at \"{last}\": {why}"));
    }
    if !status.success() {
        return Err(format!("the app crashed at \"{last}\" ({status})"));
    }
    // An app that quits early, or one without --self-test, also exits with 0.
    if !lines.iter().any(|l| l == "fastiosbar self-test passed") {
        return Err(format!("the app quit at \"{last}\", before the self test ended"));
    }
    Ok(())
}

/// macOS draws no windows behind the lock screen, so every step then times out.
fn locked_screen_note() -> &'static str {
    if !cfg!(target_os = "macos") {
        return "";
    }
    let out = Command::new("/usr/sbin/ioreg").args(["-n", "Root", "-d1"]).output();
    if out.is_ok_and(|o| says_locked(&String::from_utf8_lossy(&o.stdout))) {
        "\nThe screen is locked, and windows are not drawn then. Unlock it and run this again."
    } else {
        ""
    }
}

fn says_locked(ioreg: &str) -> bool {
    ioreg.lines().any(|l| l.contains("\"IOConsoleLocked\" = Yes"))
}

pub fn tail(lines: &[String]) -> String {
    let from = lines.len().saturating_sub(40);
    lines[from..].iter().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
}

/// An empty home folder, removed at the end.
pub struct Home(pub PathBuf);

impl Home {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("fast-ios-smoke-{}", std::process::id()));
        fs::create_dir_all(dir.join("state")).map_err(|e| fail(format!("cannot create {}: {e}", dir.display())))?;
        Ok(Self(dir))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The running app; killed when dropped.
pub struct App {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
    reader: Option<thread::JoinHandle<()>>,
}

impl App {
    pub fn start(bin: &Path, args: &[&str], home: &Path) -> Result<Self> {
        let mut child = Command::new(bin)
            .args(args)
            .env("HOME", home)
            .env("FASTIOS_STATE_DIR", home.join("state"))
            .env("FASTIOS_CACHE_DIR", home.join("cache"))
            .env("FASTIOS_NO_ANALYTICS", "1")
            .env("RUST_BACKTRACE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| fail(format!("could not start {}: {e}", bin.display())))?;
        let lines = Arc::new(Mutex::new(Vec::new()));
        let reader = child.stderr.take().map(|stderr| {
            let lines = lines.clone();
            thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
                    if line.starts_with("fastiosbar self-test") {
                        println!("  {line}");
                    }
                    lines.lock().unwrap_or_else(|e| e.into_inner()).push(line);
                }
            })
        });
        Ok(Self { child, lines, reader })
    }

    /// Waits for the app to end; `None` when it is still up after `limit`.
    pub fn wait(&mut self, limit: Duration) -> Result<Option<ExitStatus>> {
        let start = Instant::now();
        while start.elapsed() < limit {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    // Its last lines may still be on their way.
                    if let Some(reader) = self.reader.take() {
                        let _ = reader.join();
                    }
                    return Ok(Some(status));
                }
                Ok(None) => thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(fail(format!("lost the app: {e}"))),
            }
        }
        Ok(None)
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn output(&self) -> Vec<String> {
        self.lines.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt as _;

    use super::*;

    fn lines(l: &[&str]) -> Vec<String> {
        l.iter().map(|l| (*l).to_owned()).collect()
    }

    #[test]
    fn passes_only_after_the_whole_script() {
        let ok = Some(ExitStatus::from_raw(0));
        let done = lines(&["fastiosbar self-test: quit", "fastiosbar self-test passed"]);
        assert_eq!(verdict(ok, &done), Ok(()));
        // 1.1.1 and older ignore the flag; quitting early is no pass either.
        assert!(verdict(ok, &lines(&[])).is_err());
        assert!(verdict(ok, &lines(&["fastiosbar self-test: quit"])).unwrap_err().contains("before"));
    }

    #[test]
    fn a_crash_names_the_step() {
        let abort = Some(ExitStatus::from_raw(6));
        let l = lines(&["fastiosbar self-test: the tiger opens and closes the panel", "thread panicked"]);
        assert!(verdict(abort, &l).unwrap_err().contains("crashed at \"the tiger opens"));
        // Also when it crashes while quitting.
        assert!(verdict(abort, &lines(&["fastiosbar self-test passed"])).is_err());
        assert!(verdict(None, &l).unwrap_err().contains("hung"));
    }

    #[test]
    fn reads_the_lock_state() {
        assert!(says_locked("    |   \"IOConsoleLocked\" = Yes\n"));
        assert!(!says_locked("    |   \"IOConsoleLocked\" = No\n"));
        assert!(!says_locked(""));
    }

    #[test]
    fn a_failed_step_says_why() {
        let one = Some(ExitStatus::from_raw(1 << 8));
        let l = lines(&["fastiosbar self-test: quit", "fastiosbar self-test failed: waited 20s for the question"]);
        assert!(verdict(one, &l).unwrap_err().contains("waited 20s"));
    }
}
