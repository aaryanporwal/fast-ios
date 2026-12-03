//! Shared helpers: errors, running tools, the workspace root and version.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A failed task: a message for stderr and the exit code.
#[derive(Debug)]
pub struct Error {
    pub message: String,
    pub code: u8,
}

pub type Result<T = ()> = std::result::Result<T, Error>;

pub fn fail(message: impl Into<String>) -> Error {
    Error { message: message.into(), code: 1 }
}

pub fn usage(message: impl Into<String>) -> Error {
    Error { message: format!("{}. See `cargo xtask help`.", message.into()), code: 64 }
}

/// The repository root (the parent of `xtask/`).
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

/// A command that runs in the repository root.
pub fn cmd(program: impl AsRef<OsStr>) -> Command {
    let mut c = Command::new(program);
    c.current_dir(root());
    c
}

/// Runs `c`, inheriting stdio; fails when it exits non-zero.
pub fn run(c: &mut Command) -> Result {
    let shown = describe(c);
    println!("+ {shown}");
    let status = c.status().map_err(|e| fail(format!("could not start `{shown}`: {e}")))?;
    if status.success() { Ok(()) } else { Err(fail(format!("`{shown}` failed ({status})"))) }
}

/// Runs `c` and returns its stdout, trimmed; fails when it exits non-zero.
pub fn output(c: &mut Command) -> Result<String> {
    let shown = describe(c);
    let out = c.output().map_err(|e| fail(format!("could not start `{shown}`: {e}")))?;
    if !out.status.success() {
        return Err(fail(format!(
            "`{shown}` failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Whether `program` can be found on PATH.
pub fn have(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

fn describe(c: &Command) -> String {
    let mut s = c.get_program().to_string_lossy().into_owned();
    for a in c.get_args() {
        let a = a.to_string_lossy();
        s.push(' ');
        if a.contains(' ') {
            s.push('"');
            s.push_str(&a);
            s.push('"');
        } else {
            s.push_str(&a);
        }
    }
    s
}

/// The version in Cargo.toml's `[workspace.package]`: the one place it is set.
pub fn workspace_version() -> Result<String> {
    let path = root().join("Cargo.toml");
    let text = std::fs::read_to_string(&path).map_err(|e| fail(format!("cannot read {}: {e}", path.display())))?;
    parse_workspace_version(&text).ok_or_else(|| fail("no `version` in [workspace.package] of Cargo.toml"))
}

pub fn parse_workspace_version(toml: &str) -> Option<String> {
    let mut in_section = false;
    for line in toml.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[workspace.package]";
            continue;
        }
        if !in_section {
            continue;
        }
        let Some(rest) = line.strip_prefix("version") else { continue };
        let Some(rest) = rest.trim_start().strip_prefix('=') else { continue };
        let value = rest.trim().strip_prefix('"')?;
        return value.split('"').next().map(str::to_owned);
    }
    None
}

/// The build number: FASTIOS_BUILD, else the git commit count, else 1.
pub fn build_number() -> String {
    if let Ok(b) = std::env::var("FASTIOS_BUILD")
        && !b.trim().is_empty()
    {
        return b.trim().to_owned();
    }
    output(cmd("git").args(["rev-list", "--count", "HEAD"]))
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "1".into())
}

/// Notarization credentials from the environment, as notarytool arguments.
/// None when they are not set.
pub fn notary_args() -> Option<Vec<String>> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some(profile) = var("NOTARY_PROFILE") {
        return Some(vec!["--keychain-profile".into(), profile]);
    }
    let (id, team, password) = (var("APPLE_ID")?, var("APPLE_TEAM_ID")?, var("APPLE_APP_PASSWORD")?);
    Some(vec!["--apple-id".into(), id, "--team-id".into(), team, "--password".into(), password])
}

/// Submits `file` (a zip or a DMG) for notarization and waits for the result.
pub fn notarize(file: &Path, creds: &[String]) -> Result {
    // The credentials are passed as arguments but never echoed.
    println!("+ xcrun notarytool submit {} --wait (credentials from the environment)", file.display());
    let status = cmd("xcrun")
        .arg("notarytool")
        .arg("submit")
        .arg(file)
        .arg("--wait")
        .args(creds)
        .status()
        .map_err(|e| fail(format!("could not start notarytool: {e}")))?;
    if status.success() { Ok(()) } else { Err(fail(format!("notarization of {} failed", file.display()))) }
}

/// The codesign identity: SIGN_IDENTITY, or "-" (ad hoc).
pub fn sign_identity() -> String {
    std::env::var("SIGN_IDENTITY").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "-".into())
}

pub fn require_macos(task: &str) -> Result {
    if cfg!(target_os = "macos") { Ok(()) } else { Err(fail(format!("`cargo xtask {task}` runs on macOS only"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_workspace_package_version() {
        let toml = "[workspace]\nmembers = []\n\n[workspace.package]\nedition = \"2024\"\nversion = \"1.2.3\" # x\n\n[package]\nversion = \"9\"\n";
        assert_eq!(parse_workspace_version(toml).as_deref(), Some("1.2.3"));
    }

    #[test]
    fn ignores_versions_outside_the_section() {
        assert_eq!(parse_workspace_version("[package]\nversion = \"1\"\n"), None);
        assert_eq!(parse_workspace_version("[workspace.package]\nversions = \"1\"\n"), None);
    }

    #[test]
    fn the_real_cargo_toml_has_a_version() {
        let v = workspace_version().unwrap();
        assert!(v.split('.').count() == 3, "{v}");
    }
}
