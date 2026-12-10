//! Where fast-ios keeps its files.

use std::path::{Path, PathBuf};

/// The user's home folder.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// `~/x` -> `/Users/me/x`.
pub fn expand_tilde(path: &str) -> PathBuf {
    if path == "~" {
        return home();
    }
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(path),
    }
}

static STATE_DIR_OVERRIDE: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// Points [`state_dir`] at `dir` for the whole process (None goes back to
/// `FASTIOS_STATE_DIR` and the default). Tests use it: with edition 2024
/// and `forbid(unsafe_code)` they cannot set the environment variable.
pub fn override_state_dir(dir: Option<PathBuf>) {
    *STATE_DIR_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = dir;
}

/// True when a test pointed the state folder elsewhere with
/// [`override_state_dir`].
pub fn state_dir_overridden() -> bool {
    STATE_DIR_OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// `~/Library/Application Support/fast-ios`, or `FASTIOS_STATE_DIR` when
/// set (the tests and the integration script use it so they never touch
/// real state), or the folder given to [`override_state_dir`]. Holds
/// state.json, leases.json, pool.json, heal files, the daemon socket.
pub fn state_dir() -> PathBuf {
    if let Some(dir) = STATE_DIR_OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return dir;
    }
    match std::env::var("FASTIOS_STATE_DIR") {
        Ok(dir) if !dir.is_empty() => expand_tilde(&dir),
        _ => home().join("Library/Application Support/fast-ios"),
    }
}

/// A file in [`state_dir`].
pub fn state_file(name: &str) -> PathBuf {
    state_dir().join(name)
}

/// `~/Library/Developer/CoreSimulator/Devices`, the default device set.
pub fn default_device_set() -> PathBuf {
    home().join("Library/Developer/CoreSimulator/Devices")
}

/// `~/Library/Developer/XCTestDevices`, where xcodebuild clones simulators.
pub fn xctest_device_set() -> PathBuf {
    home().join("Library/Developer/XCTestDevices")
}

/// `~/Library/LaunchAgents`.
pub fn launch_agents_dir() -> PathBuf {
    home().join("Library/LaunchAgents")
}

/// `~/Library/Logs/fast-ios`.
pub fn logs_dir() -> PathBuf {
    home().join("Library/Logs/fast-ios")
}

/// The daemon's Unix socket.
pub fn daemon_socket() -> PathBuf {
    match std::env::var("FASTIOS_SOCKET") {
        Ok(p) if !p.is_empty() => PathBuf::from(p),
        _ => state_dir().join("fiosd.sock"),
    }
}

/// Collapses `.` and `..` without touching the disk.
pub fn standardize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}
