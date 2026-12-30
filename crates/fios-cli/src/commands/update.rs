//! `fast-ios update [--check]`: move to the newest release, the same way this
//! copy was installed (the install script for the app, `brew upgrade` for
//! Homebrew). A copy built from a checkout says how to update it instead.
//! After an update it also moves the Claude Code plugin, when installed, to
//! the same release.

use std::collections::BTreeMap;

use fios_core::{FiosError, Result};

use crate::context::Ctx;
use crate::engine::{self, FORMULA, REPO, UpdateMethod};
use crate::errors::exit;
use crate::{output, style};

/// How to move to the newest release, for this way of installing.
fn next_step(method: &UpdateMethod) -> String {
    match method {
        UpdateMethod::App { .. } | UpdateMethod::Homebrew { .. } => "fast-ios update".into(),
        UpdateMethod::Other => {
            format!("In a checkout, `git pull` and build again; or install the release: {}", engine::install_command())
        }
    }
}

/// Moves the Claude Code plugin, when installed, and says how that went.
async fn plugin_line() -> Option<String> {
    match engine::update_claude_plugin().await? {
        Ok(()) => {
            Some("Updated the fast-ios plugin for Claude Code; it loads in your next Claude Code session.".into())
        }
        Err(e) => Some(format!(
            "{} {e}. Run `claude plugin update fast-ios@fast-ios` to try again.",
            style::out().bad("Could not update the Claude Code plugin:")
        )),
    }
}

/// `fast-ios _after-update`: Sparkle replaced the app and opened it; do what
/// the install script does besides. The helper still runs the old version.
pub async fn after(ctx: &Ctx) -> Result<i32> {
    let config = engine::auto_config(ctx);
    if helper_runs(&config.plist_path, &config.executable_path) {
        let target = format!("gui/{}/{}", fios_host::sys::getuid(), config.label);
        let args = ["kickstart".to_string(), "-k".into(), target];
        let status = engine::run_visible("/bin/launchctl", &args, &BTreeMap::new(), ctx.json).await?;
        if status != 0 {
            output::line("The background helper still runs the old version. Run `fast-ios on` to move it.");
        }
    }
    if let Some(line) = plugin_line().await {
        output::line(line);
    }
    Ok(exit::OK)
}

/// The helper installed at `plist` starts this copy of the command.
fn helper_runs(plist: &str, executable: &str) -> bool {
    let program = plist::Value::from_file(plist).ok().and_then(|v| {
        v.as_dictionary()?.get("ProgramArguments")?.as_array()?.first()?.as_string().map(std::path::PathBuf::from)
    });
    program.is_some_and(|p| p.canonicalize().unwrap_or(p) == std::path::Path::new(executable))
}

pub async fn run(ctx: &Ctx, check_only: bool) -> Result<i32> {
    let config = engine::auto_config(ctx);
    let method = UpdateMethod::of(&config.executable_path);
    let current = crate::VERSION;
    let latest = engine::latest_version().await?;
    let available = engine::is_newer(&latest, current);
    let json = ctx.json;

    let emit = |updated: bool, now: Option<&str>| {
        if json {
            output::json(&serde_json::json!({
                "schemaVersion": fios_core::SCHEMA_VERSION, "current": current, "latest": latest,
                "updateAvailable": available, "installedWith": method.id(), "updated": updated, "version": now,
            }));
        }
    };
    let say = |line: String| {
        if !json {
            output::line(line);
        }
    };
    let st = style::out();

    if !available {
        say(format!("fast-ios {current} is the newest release. Nothing to update."));
        emit(false, Some(current));
        return Ok(exit::OK);
    }
    if check_only {
        say(format!("fast-ios {latest} is out; you have {current}."));
        say(format!("{} {}", st.bold("Next:"), st.code(&next_step(&method))));
        emit(false, Some(current));
        return Ok(exit::OK);
    }

    let new_command = match &method {
        UpdateMethod::Other => {
            return Err(FiosError::internal(format!(
                "fast-ios {latest} is out, but this fast-ios ({current}) runs from {}, not from the app or Homebrew, so it cannot update itself. {}",
                config.executable_path,
                next_step(&method)
            )));
        }
        UpdateMethod::App { folder } => {
            say(format!("Updating fast-ios {current} to {latest} with the install script…"));
            // The script quits the menu-bar app; open it again only if it was open.
            let reopen = engine::menu_bar_app_running().await;
            let env: BTreeMap<String, String> = [
                ("FASTIOS_SCRIPT", engine::INSTALL_SCRIPT_URL.to_string()),
                ("FASTIOS_SCRIPT_FALLBACK", fios_ops::self_update::INSTALL_SCRIPT_FALLBACK_URL.to_string()),
                ("FASTIOS_APP_DIR", folder.clone()),
                ("FASTIOS_OPEN", if reopen { "1" } else { "0" }.to_string()),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
            let script = vec!["-c".to_string(), fios_ops::self_update::RUN_INSTALL_SCRIPT.to_string()];
            let status = engine::run_visible("/bin/bash", &script, &env, json).await?;
            if status != 0 {
                return Err(FiosError::internal(format!(
                    "The install script stopped (exit {status}); fast-ios is still {current}. Run it yourself to see why: {}",
                    engine::install_command()
                )));
            }
            config.executable_path.clone()
        }
        UpdateMethod::Homebrew { prefix } => {
            say(format!("Updating fast-ios {current} to {latest} with Homebrew…"));
            let brew = format!("{prefix}/bin/brew");
            let status =
                engine::run_visible(&brew, &["upgrade".into(), FORMULA.into()], &BTreeMap::new(), json).await?;
            if status != 0 {
                return Err(FiosError::internal(format!(
                    "`brew upgrade {FORMULA}` stopped (exit {status}); fast-ios is still {current}. Run `brew update`, then `fast-ios update` again."
                )));
            }
            let new_command = format!("{prefix}/opt/fast-ios/bin/fast-ios");
            // `fast-ios on` recorded the old version's own path for the
            // background helper, and Homebrew deletes that folder. Point the
            // helper at the new version.
            if std::path::Path::new(&config.plist_path).exists() {
                let on = engine::run_visible(&new_command, &["on".into()], &BTreeMap::new(), true).await?;
                if on != 0 {
                    say(format!(
                        "{} Run `fast-ios on` to move it.",
                        st.bad("The background helper still runs the old version.")
                    ));
                }
            }
            if engine::menu_bar_app_running().await {
                say(format!(
                    "Quit the menu-bar app and open it again ({prefix}/opt/fast-ios/fast-ios.app) to use the new version."
                ));
            }
            new_command
        }
    };

    match engine::installed_version(&new_command).await {
        Some(now) if !engine::is_newer(&latest, &now) => {
            // The Claude Code plugin ships in the same release; keep it in step.
            if let Some(line) = plugin_line().await {
                say(line);
            }
            say(format!(
                "{} What changed: https://github.com/{REPO}/releases/tag/v{now}",
                st.good(&format!("fast-ios is now {now}."))
            ));
            emit(true, Some(&now));
            Ok(exit::OK)
        }
        now => Err(FiosError::internal(format!(
            "The update finished, but {new_command} reports {} instead of {latest}. Check with `fast-ios --version` in a new Terminal window.",
            now.as_deref().unwrap_or("no version")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_helper_of_this_copy_is_restarted() {
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().canonicalize().unwrap().join("fast-ios");
        std::fs::write(&cli, "").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&cli, &link).unwrap();
        let plist = dir.path().join("a.plist");
        let mut job = plist::Dictionary::new();
        let program = plist::Value::Array(vec![link.to_string_lossy().into_owned().into(), "daemon".into()]);
        job.insert("ProgramArguments".into(), program);
        plist::Value::Dictionary(job).to_file_xml(&plist).unwrap();
        let plist = plist.to_string_lossy();
        assert!(helper_runs(&plist, &cli.to_string_lossy()), "through its link");
        assert!(!helper_runs(&plist, "/opt/homebrew/Cellar/fast-ios/1.0.0/bin/fast-ios"));
        assert!(!helper_runs("/nope.plist", &cli.to_string_lossy()));
    }
}
