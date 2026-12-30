//! `cargo xtask check`: every check that runs before a push
//! (.githooks/pre-push) and in CI on macOS.
//!
//! On macOS it covers the whole workspace, the GPUI crates too; elsewhere the
//! default members (everything but the menu bar app) and the steps that need
//! macOS tools are skipped with a note.

use std::path::{Path, PathBuf};

use crate::util::{self, Result, fail, usage};

const PLUGINS: [&str; 2] =
    ["plugins/fast-ios/.claude-plugin/plugin.json", "plugins/fast-ios-skill/.claude-plugin/plugin.json"];
const DIRECTORY_SKILL: &str = "plugins/fast-ios-skill/skills/fast-ios/SKILL.md";

pub fn run(args: &[String]) -> Result {
    let mut conformance = false;
    for a in args {
        match a.as_str() {
            "--conformance" => conformance = true,
            other => return Err(usage(format!("check has no option `{other}`"))),
        }
    }
    let macos = cfg!(target_os = "macos");

    step("plugin hook (simctl boot and create refused)");
    if macos {
        quiet(util::cmd("bash").arg("tests/simctl-guard-test.sh"))?;
    } else {
        skip("needs /usr/bin/plutil (macOS)");
    }

    step("plugin versions match the app version");
    plugin_versions()?;

    step("the directory plugin's skill is made from the full plugin's");
    directory_skill()?;

    step("the website's app checker is made from the current rules");
    crate::wasm::check()?;

    step("cargo fmt");
    util::run(util::cmd("cargo").args(["fmt", "--all", "--check"]))?;

    // `--workspace` adds the GPUI crates, which build on macOS only.
    let scope: &[&str] = if macos { &["--workspace"] } else { &[] };

    step("clippy, warnings are errors");
    util::run(util::cmd("cargo").arg("clippy").args(scope).args([
        "--all-targets",
        "--locked",
        "--",
        "-D",
        "warnings",
    ]))?;

    step("cargo test");
    // The conformance suite runs in its own step below, against one binary.
    util::run(util::cmd("cargo").arg("test").args(scope).arg("--locked").env_remove("FASTIOS_BIN"))?;

    step("conformance (golden files from the Swift release)");
    let bin = match std::env::var_os("FASTIOS_BIN").filter(|v| !v.is_empty()) {
        Some(b) => Some(PathBuf::from(b)),
        None if conformance => {
            util::run(util::cmd("cargo").args(["build", "--release", "--locked", "-p", "fios-cli"]))?;
            Some(util::root().join("target/release/fast-ios"))
        }
        None => None,
    };
    match bin {
        Some(bin) => conformance_suite(&bin)?,
        None => skip("FASTIOS_BIN is not set; run `cargo xtask check --conformance` to build the CLI and run it"),
    }

    println!("\ncheck: all passed");
    Ok(())
}

fn step(name: &str) {
    println!("\ncheck: {name}");
}

fn skip(why: &str) {
    println!("  skipped: {why}");
}

/// Runs `c`, showing its output only when it fails.
fn quiet(c: &mut std::process::Command) -> Result {
    let out = c.output().map_err(|e| fail(format!("could not start {:?}: {e}", c.get_program())))?;
    if out.status.success() {
        return Ok(());
    }
    print!("{}", String::from_utf8_lossy(&out.stdout));
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    Err(fail(format!("{:?} failed ({})", c.get_args().collect::<Vec<_>>(), out.status)))
}

fn plugin_versions() -> Result {
    let app = util::workspace_version()?;
    for rel in PLUGINS {
        let path = util::root().join(rel);
        let text = std::fs::read_to_string(&path).map_err(|e| fail(format!("cannot read {rel}: {e}")))?;
        let json: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| fail(format!("{rel} is not JSON: {e}")))?;
        let found = json.get("version").and_then(|v| v.as_str()).unwrap_or("");
        if found != app {
            return Err(fail(format!(
                "{rel} has version {found:?}; the app is {app} (Cargo.toml [workspace.package]). Change it to {app}."
            )));
        }
    }
    Ok(())
}

fn directory_skill() -> Result {
    let made = util::output(util::cmd("bash").arg("scripts/directory-skill.sh"))?;
    let committed = std::fs::read_to_string(util::root().join(DIRECTORY_SKILL))
        .map_err(|e| fail(format!("cannot read {DIRECTORY_SKILL}: {e}")))?;
    if made.trim_end() == committed.trim_end() {
        Ok(())
    } else {
        Err(fail(format!("{DIRECTORY_SKILL} is out of date. Run: scripts/directory-skill.sh > {DIRECTORY_SKILL}")))
    }
}

fn conformance_suite(bin: &Path) -> Result {
    let bin = if bin.is_absolute() { bin.to_path_buf() } else { util::root().join(bin) };
    if !bin.is_file() {
        return Err(fail(format!("FASTIOS_BIN={} is not a file", bin.display())));
    }
    util::run(util::cmd("cargo").args(["test", "--locked", "-p", "fios-conformance"]).env("FASTIOS_BIN", &bin))
}
