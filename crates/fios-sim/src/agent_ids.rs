//! Names and paths of the background helper (the LaunchAgent that auto mode
//! installs) and the menu-bar app. Auto mode, `off`, `uninstall` and the
//! leftovers list share them.

use std::path::PathBuf;

/// The LaunchAgent label.
pub const DEFAULT_LABEL: &str = "dev.fast-ios.auto";

/// The menu-bar app's process name.
pub const MENU_BAR_PROCESS: &str = "FastIOSBar";

/// Environment variable that replaces [`DEFAULT_LABEL`] (tests).
pub const LABEL_ENV: &str = "FASTIOS_AGENT_LABEL";

/// Environment variable that moves the helper's log (keeps a test helper
/// out of the real log).
pub const LOG_FILE_ENV: &str = "FASTIOS_LOG_FILE";

/// The label from `FASTIOS_AGENT_LABEL`, else [`DEFAULT_LABEL`].
pub fn label() -> String {
    std::env::var(LABEL_ENV).ok().filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_LABEL.to_string())
}

/// `~/Library/Logs/fast-ios.log`.
pub fn default_log_file() -> PathBuf {
    fios_host::paths::home().join("Library/Logs/fast-ios.log")
}

/// `FASTIOS_LOG_FILE` (tilde expanded), else [`default_log_file`].
pub fn log_file() -> PathBuf {
    std::env::var(LOG_FILE_ENV)
        .ok()
        .filter(|s| !s.is_empty())
        .map(|p| fios_host::paths::expand_tilde(&p))
        .unwrap_or_else(default_log_file)
}

/// Where a helper lives: its label, its plist and its log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPaths {
    pub label: String,
    /// `~/Library/LaunchAgents` unless a test moves it.
    pub launch_agents_folder: PathBuf,
    pub log_file: PathBuf,
}

impl AgentPaths {
    pub fn new(label: impl Into<String>, launch_agents_folder: Option<PathBuf>, log_file: Option<PathBuf>) -> Self {
        Self {
            label: label.into(),
            launch_agents_folder: launch_agents_folder.unwrap_or_else(fios_host::paths::launch_agents_dir),
            log_file: log_file.unwrap_or_else(default_log_file),
        }
    }

    /// The CLI's paths: [`label`] and [`log_file`] from the environment.
    pub fn from_environment() -> Self {
        Self::new(label(), None, Some(log_file()))
    }

    /// `<LaunchAgents>/<label>.plist`
    pub fn plist_path(&self) -> PathBuf {
        self.launch_agents_folder.join(format!("{}.plist", self.label))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_beside_the_label() {
        let p = AgentPaths::new("dev.fast-ios.test", Some("/tmp/la".into()), Some("/tmp/x.log".into()));
        assert_eq!(p.plist_path(), PathBuf::from("/tmp/la/dev.fast-ios.test.plist"));
        assert_eq!(p.log_file, PathBuf::from("/tmp/x.log"));
        let d = AgentPaths::new(DEFAULT_LABEL, None, None);
        assert!(d.plist_path().ends_with("Library/LaunchAgents/dev.fast-ios.auto.plist"));
        assert!(d.log_file.ends_with("Library/Logs/fast-ios.log"));
    }
}
