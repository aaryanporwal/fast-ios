//! Everything fast-ios leaves on a Mac, for `fast-ios off` (which lists what
//! is left) and `fast-ios uninstall` (which removes it).

use std::path::{Path, PathBuf};

use crate::agent_ids::{AgentPaths, MENU_BAR_PROCESS};
use crate::state_store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LeftoverKind {
    Helper,
    State,
    Cache,
    Log,
    App,
    CommandLink,
    MenuBarRunning,
}

impl LeftoverKind {
    /// The Swift raw value: "helper", "state", "cache", "log", "app",
    /// "commandLink", "menuBarRunning".
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Helper => "helper",
            Self::State => "state",
            Self::Cache => "cache",
            Self::Log => "log",
            Self::App => "app",
            Self::CommandLink => "commandLink",
            Self::MenuBarRunning => "menuBarRunning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub kind: LeftoverKind,
    /// Empty for [`LeftoverKind::MenuBarRunning`].
    pub path: String,
    /// Plain words: what it is.
    pub what: String,
    /// `uninstall` deletes it; otherwise `how_to_remove` says what to do.
    pub removable: bool,
    pub how_to_remove: Option<String>,
}

impl Leftover {
    fn removable(kind: LeftoverKind, path: &Path, what: impl Into<String>) -> Self {
        Self { kind, path: path.display().to_string(), what: what.into(), removable: true, how_to_remove: None }
    }
}

/// `~/Library/Caches/fast-ios` (the screen-tree runner). `FASTIOS_CACHE_DIR`
/// moves it, for tests.
pub fn cache_folder() -> PathBuf {
    match std::env::var("FASTIOS_CACHE_DIR") {
        Ok(dir) if !dir.is_empty() => fios_host::paths::expand_tilde(&dir),
        _ => fios_host::paths::home().join("Library/Caches/fast-ios"),
    }
}

/// Folders where the menu-bar app links the command (`FASTIOS_BIN_DIR` for tests).
pub fn link_folders() -> Vec<PathBuf> {
    if let Ok(dir) = std::env::var("FASTIOS_BIN_DIR") {
        return vec![PathBuf::from(dir)];
    }
    vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        fios_host::paths::home().join(".local/bin"),
    ]
}

/// The app, where the installer puts it (`FASTIOS_APP_PATH` for tests).
pub fn app_path() -> PathBuf {
    PathBuf::from(std::env::var("FASTIOS_APP_PATH").unwrap_or_else(|_| "/Applications/fast-ios.app".into()))
}

/// The places [`find`] looks, apart from the helper's own files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub state_folder: PathBuf,
    pub cache_folder: PathBuf,
    pub link_folders: Vec<PathBuf>,
    pub app_path: PathBuf,
}

impl Places {
    /// The real places, with the test overrides above.
    pub fn from_environment() -> Self {
        Self {
            state_folder: state_store::path().parent().map(Path::to_path_buf).unwrap_or_default(),
            cache_folder: cache_folder(),
            link_folders: link_folders(),
            app_path: app_path(),
        }
    }
}

/// What exists now. Read-only.
pub fn find(agent: &AgentPaths) -> Vec<Leftover> {
    find_in(agent, &Places::from_environment(), menu_bar_app_running())
}

/// [`find`] with the places and the menu-bar check given.
pub fn find_in(agent: &AgentPaths, places: &Places, menu_bar_running: bool) -> Vec<Leftover> {
    let mut out = Vec::new();
    let plist = agent.plist_path();
    if plist.exists() {
        out.push(Leftover::removable(LeftoverKind::Helper, &plist, format!("the background helper {}", agent.label)));
    }
    if places.state_folder.exists() {
        out.push(Leftover::removable(
            LeftoverKind::State,
            &places.state_folder,
            "fast-ios's settings, leases and measurements",
        ));
    }
    if places.cache_folder.exists() {
        out.push(Leftover::removable(
            LeftoverKind::Cache,
            &places.cache_folder,
            "the screen-tree runner that `shot` built",
        ));
    }
    if agent.log_file.exists() {
        out.push(Leftover::removable(LeftoverKind::Log, &agent.log_file, "the helper's log"));
    }
    for folder in &places.link_folders {
        let link = folder.join("fast-ios");
        let Ok(dest) = std::fs::read_link(&link) else { continue };
        let path = link.display().to_string();
        out.push(Leftover {
            kind: LeftoverKind::CommandLink,
            what: format!("the `fast-ios` command link (to {})", dest.display()),
            removable: false,
            how_to_remove: Some(format!("rm '{path}'")),
            path,
        });
    }
    if places.app_path.exists() {
        let path = places.app_path.display().to_string();
        out.push(Leftover {
            kind: LeftoverKind::App,
            what: "the fast-ios app".into(),
            removable: false,
            how_to_remove: Some(format!(
                "Quit it, then drag {path} to the Trash. Remove it from System Settings > General > Login Items if it is listed."
            )),
            path,
        });
    }
    if menu_bar_running {
        out.push(Leftover {
            kind: LeftoverKind::MenuBarRunning,
            path: String::new(),
            what: "the fast-ios menu-bar app, still running".into(),
            removable: false,
            how_to_remove: Some("Quit it from its menu (the tiger icon) > Quit.".into()),
        });
    }
    out
}

/// True when the menu-bar app ([`MENU_BAR_PROCESS`]) is running.
pub fn menu_bar_app_running() -> bool {
    fios_host::process::all().iter().any(|e| e.name == MENU_BAR_PROCESS)
}

/// What [`remove_files`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removal {
    pub removed: Vec<Leftover>,
    /// Each leftover that could not be removed, with the reason.
    pub failed: Vec<(Leftover, String)>,
}

/// Deletes every removable leftover except the helper (`off` removes it
/// first).
pub fn remove_files(items: &[Leftover]) -> Removal {
    let mut out = Removal::default();
    for item in items.iter().filter(|i| i.removable && i.kind != LeftoverKind::Helper) {
        let path = Path::new(&item.path);
        let result = match std::fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
            Ok(_) => std::fs::remove_file(path),
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => out.removed.push(item.clone()),
            Err(e) => out.failed.push((item.clone(), e.to_string())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_removes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let la = root.join("LaunchAgents");
        std::fs::create_dir_all(&la).unwrap();
        let agent = AgentPaths::new("dev.fast-ios.test", Some(la.clone()), Some(root.join("fast-ios.log")));
        std::fs::write(agent.plist_path(), "x").unwrap();
        std::fs::write(&agent.log_file, "log").unwrap();
        let places = Places {
            state_folder: root.join("state"),
            cache_folder: root.join("cache"),
            link_folders: vec![root.join("bin")],
            app_path: root.join("fast-ios.app"),
        };
        std::fs::create_dir_all(places.state_folder.join("sub")).unwrap();
        std::fs::create_dir_all(&places.link_folders[0]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/somewhere/fast-ios", places.link_folders[0].join("fast-ios")).unwrap();
        std::fs::create_dir_all(&places.app_path).unwrap();

        let found = find_in(&agent, &places, true);
        let kinds: Vec<&str> = found.iter().map(|l| l.kind.as_str()).collect();
        #[cfg(unix)]
        assert_eq!(kinds, ["helper", "state", "log", "commandLink", "app", "menuBarRunning"]);
        assert_eq!(found[0].what, "the background helper dev.fast-ios.test");
        #[cfg(unix)]
        {
            let link = &found[3];
            assert_eq!(link.what, "the `fast-ios` command link (to /somewhere/fast-ios)");
            assert_eq!(link.how_to_remove.as_deref(), Some(format!("rm '{}'", link.path).as_str()));
        }

        let r = remove_files(&found);
        let removed: Vec<&str> = r.removed.iter().map(|l| l.kind.as_str()).collect();
        assert_eq!(removed, ["state", "log"]);
        assert!(r.failed.is_empty());
        assert!(agent.plist_path().exists(), "the helper is left for `off`");
        assert!(!places.state_folder.exists());
        assert!(!agent.log_file.exists());
        assert!(places.app_path.exists());
    }
}
