//! The bar's own preferences: what the menu bar item shows, whether the
//! first-launch setup ran, whether Quit has explained the helper.
//!
//! The Swift app kept these in `UserDefaults` (`menuBarShows`,
//! `onboardingDone`, `quitExplained` in the `dev.fast-ios.app` domain). This
//! app keeps them in `bar.json` in the fast-ios state folder, and on first
//! run copies the Swift values over so an upgrade does not show setup again.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::label::LabelMode;

/// The Swift app's bundle identifier, whose defaults are migrated.
pub const SWIFT_DEFAULTS_DOMAIN: &str = "dev.fast-ios.app";

/// Stored preferences.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// What the menu bar item shows.
    pub menu_bar_shows: LabelMode,
    /// The first-launch setup was finished (or closed after applying).
    pub onboarding_done: bool,
    /// Quit has said once that the helper keeps running.
    pub quit_explained: bool,
    /// The person turned off Options > Check for Updates Automatically.
    pub skip_update_checks: bool,
    /// The person turned off Options > Notify Me About New Versions.
    pub skip_update_notices: bool,
    /// The newest version a notification has told about (or the panel showed).
    pub announced_version: Option<String>,
}

/// The fast-ios state folder: `FASTIOS_STATE_DIR`, else
/// `~/Library/Application Support/fast-ios` (the rule fios-host uses).
pub fn state_dir() -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    match std::env::var("FASTIOS_STATE_DIR") {
        Ok(dir) if !dir.is_empty() => match dir.strip_prefix("~/") {
            Some(rest) => home().join(rest),
            None => PathBuf::from(dir),
        },
        _ => home().join("Library/Application Support/fast-ios"),
    }
}

/// `bar.json` in the state folder.
pub fn default_path() -> PathBuf {
    state_dir().join("bar.json")
}

impl Settings {
    /// Reads `path`; a missing or unreadable file gives the defaults (with
    /// the Swift app's values when `migrate` finds them).
    pub fn load(path: &Path, migrate: impl FnOnce() -> Option<Settings>) -> Settings {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                tracing::warn!("ignoring unreadable {}: {e}", path.display());
                Settings::default()
            }),
            Err(_) => migrate().unwrap_or_default(),
        }
    }

    /// Writes `path` atomically (write a sibling, then rename).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = fios_core::json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text + "\n")?;
        std::fs::rename(&tmp, path)
    }

    /// The Swift app's values, read with `defaults read`. `None` when it
    /// never ran (or off macOS).
    pub fn from_swift_defaults() -> Option<Settings> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let read = |key: &str| -> Option<String> {
            let out = std::process::Command::new("/usr/bin/defaults")
                .args(["read", SWIFT_DEFAULTS_DOMAIN, key])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        Self::from_defaults_values(read("menuBarShows"), read("onboardingDone"), read("quitExplained"))
    }

    /// Builds settings from `defaults read` output; `None` when no key was set.
    pub fn from_defaults_values(
        shows: Option<String>,
        onboarding_done: Option<String>,
        quit_explained: Option<String>,
    ) -> Option<Settings> {
        if shows.is_none() && onboarding_done.is_none() && quit_explained.is_none() {
            return None;
        }
        let flag = |v: Option<String>| v.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let menu_bar_shows = match shows.as_deref() {
            Some("count") => LabelMode::Count,
            Some("using") => LabelMode::Using,
            Some("icon") => LabelMode::Icon,
            _ => LabelMode::Saved,
        };
        Some(Settings {
            menu_bar_shows,
            onboarding_done: flag(onboarding_done),
            quit_explained: flag(quit_explained),
            ..Settings::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fios-bar-settings-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("bar.json")
    }

    #[test]
    fn round_trip() {
        let path = temp("rt");
        let s = Settings {
            menu_bar_shows: LabelMode::Count,
            onboarding_done: true,
            skip_update_checks: true,
            ..Settings::default()
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path, || None), s);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"menuBarShows\" : \"count\""));
    }

    #[test]
    fn missing_file_migrates() {
        let path = temp("missing");
        let migrated = Settings { onboarding_done: true, ..Settings::default() };
        assert_eq!(Settings::load(&path, || Some(migrated.clone())), migrated);
        assert_eq!(Settings::load(&path, || None), Settings::default());
    }

    #[test]
    fn unreadable_file_gives_defaults() {
        let path = temp("bad");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load(&path, || panic!("must not migrate over an existing file")), Settings::default());
    }

    #[test]
    fn partial_file_fills_defaults() {
        let path = temp("partial");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"onboardingDone": true}"#).unwrap();
        let s = Settings::load(&path, || None);
        assert!(s.onboarding_done);
        assert_eq!(s.menu_bar_shows, LabelMode::Saved);
    }

    #[test]
    fn swift_defaults_values() {
        assert_eq!(Settings::from_defaults_values(None, None, None), None);
        let s = Settings::from_defaults_values(Some("icon".into()), Some("1".into()), None).unwrap();
        assert_eq!(s.menu_bar_shows, LabelMode::Icon);
        assert!(s.onboarding_done);
        assert!(!s.quit_explained);
    }
}
