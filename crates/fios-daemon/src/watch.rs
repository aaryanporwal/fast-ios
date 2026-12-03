//! New simulators, seen the moment their folder appears (Watcher.swift).
//!
//! CoreSimulator creates `<set>/<UDID>/` and then `device.plist` in it. A
//! simulator that is still shut down can get its overrides written before
//! its first boot, so it starts light. File-system events (FSEvents on
//! macOS, inotify on Linux, through `notify`) wake the daemon; a full
//! rescan after every world refresh catches anything the events missed.
//!
//! Each set folder is watched non-recursively (its children are the device
//! folders; recursing would watch every file inside every simulator). A set
//! folder that does not exist yet is covered by watching its nearest
//! existing ancestor until it appears.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use tokio::sync::mpsc;

/// A device folder that just appeared, before its device.plist was read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Appeared {
    pub device_set: PathBuf,
    pub udid: String,
}

pub struct DeviceSetWatcher {
    sets: Vec<PathBuf>,
    known: BTreeMap<PathBuf, BTreeSet<String>>,
    tx: Option<mpsc::UnboundedSender<Vec<PathBuf>>>,
    watcher: Option<notify::RecommendedWatcher>,
    /// Folders currently watched, and the set each one stands in for.
    armed: BTreeMap<PathBuf, PathBuf>,
}

impl DeviceSetWatcher {
    /// Records the device folders that exist now (they are never treated
    /// as new) and starts watching when `tx` is given.
    pub fn new(sets: Vec<PathBuf>, tx: Option<mpsc::UnboundedSender<Vec<PathBuf>>>) -> Self {
        let sets: Vec<PathBuf> = sets.into_iter().map(|s| fios_host::paths::standardize(&s)).collect();
        let known = sets.iter().map(|s| (s.clone(), device_folders(s))).collect();
        let mut me = Self { sets, known, tx, watcher: None, armed: BTreeMap::new() };
        me.arm();
        me
    }

    pub fn sets(&self) -> &[PathBuf] {
        &self.sets
    }

    /// Starts (or moves) file-system watches so every set is covered. Safe
    /// to call often: only changes what changed.
    pub fn arm(&mut self) {
        let Some(tx) = self.tx.clone() else { return };
        if self.watcher.is_none() {
            let handler = move |res: notify::Result<notify::Event>| {
                if let Ok(ev) = res {
                    let _ = tx.send(ev.paths);
                }
            };
            match notify::recommended_watcher(handler) {
                Ok(w) => self.watcher = Some(w),
                Err(e) => {
                    tracing::warn!("file-system events are not available ({e}); new simulators are found by rescans");
                    self.tx = None;
                    return;
                }
            }
        }
        let Some(watcher) = self.watcher.as_mut() else { return };
        let mut wanted: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
        for set in &self.sets {
            let target = if set.is_dir() {
                Some(set.clone())
            } else {
                set.ancestors().skip(1).find(|a| a.is_dir()).map(Path::to_path_buf)
            };
            if let Some(t) = target {
                wanted.insert(t, set.clone());
            }
        }
        let stale: Vec<PathBuf> = self.armed.keys().filter(|k| !wanted.contains_key(*k)).cloned().collect();
        for path in stale {
            let _ = watcher.unwatch(&path);
            self.armed.remove(&path);
        }
        for (path, set) in wanted {
            if self.armed.contains_key(&path) {
                continue;
            }
            match watcher.watch(&path, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    tracing::debug!(path = %path.display(), set = %set.display(), "watching");
                    self.armed.insert(path, set);
                }
                Err(e) => tracing::warn!(path = %path.display(), "cannot watch: {e}"),
            }
        }
    }

    /// True when file-system events are flowing.
    pub fn is_watching(&self) -> bool {
        self.watcher.is_some() && !self.armed.is_empty()
    }

    /// Device folders that appeared since the last call, in sets that
    /// `touched` concerns (a path in the set, the set itself, or a folder
    /// above it). Empty `touched` rescans every set. Re-arms watches, since
    /// a set folder may just have been created.
    pub fn rescan(&mut self, touched: &[PathBuf]) -> Vec<Appeared> {
        let touched: Vec<PathBuf> = touched.iter().map(|p| fios_host::paths::standardize(p)).collect();
        let affected: Vec<PathBuf> = self
            .sets
            .iter()
            .filter(|set| touched.is_empty() || touched.iter().any(|t| t.starts_with(set) || set.starts_with(t)))
            .cloned()
            .collect();
        let mut out = Vec::new();
        for set in affected {
            let now = device_folders(&set);
            let before = self.known.get(&set).cloned().unwrap_or_default();
            for udid in now.difference(&before) {
                out.push(Appeared { device_set: set.clone(), udid: udid.clone() });
            }
            self.known.insert(set, now);
        }
        self.arm();
        out.sort();
        out
    }
}

/// The UUID-named folders in a device set.
pub fn device_folders(set: &Path) -> BTreeSet<String> {
    let Ok(entries) = std::fs::read_dir(set) else { return BTreeSet::new() };
    entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| fios_host::process::is_uuid(n))
        .collect()
}

/// `device.plist`'s `state` (1 = Shutdown, 3 = Booted), waiting for
/// `simctl create` to write it just after the folder: up to `attempts`
/// reads `interval` apart (Swift: 200 × 10 ms).
pub async fn wait_for_device_plist(folder: &Path, attempts: u32, interval: Duration) -> Option<i64> {
    let plist = folder.join("device.plist");
    for i in 0..attempts.max(1) {
        if let Ok(v) = plist::Value::from_file(&plist)
            && let Some(state) = v.as_dictionary().and_then(|d| d.get("state")).and_then(|s| s.as_signed_integer())
        {
            return Some(state);
        }
        if i + 1 < attempts {
            tokio::time::sleep(interval).await;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const U1: &str = "0A1B2C3D-1111-2222-3333-444455556666";
    const U2: &str = "0A1B2C3D-1111-2222-3333-777788889999";

    #[test]
    fn rescan_reports_only_new_uuid_folders() {
        let dir = tempfile::tempdir().unwrap();
        let set = dir.path().join("Devices");
        std::fs::create_dir_all(set.join(U1)).unwrap();
        let mut w = DeviceSetWatcher::new(vec![set.clone()], None);
        assert!(w.rescan(&[]).is_empty(), "existing folders are not new");
        std::fs::create_dir_all(set.join(U2)).unwrap();
        std::fs::create_dir_all(set.join("not-a-device")).unwrap();
        let new = w.rescan(&[set.join(U2)]);
        assert_eq!(new, vec![Appeared { device_set: set.clone(), udid: U2.into() }]);
        assert!(w.rescan(&[]).is_empty());
        // A path elsewhere does not concern this set.
        std::fs::remove_dir_all(set.join(U2)).unwrap();
        std::fs::create_dir_all(set.join(U2)).unwrap();
        assert!(w.rescan(&[dir.path().join("Other")]).is_empty());
    }

    #[test]
    fn a_set_created_later_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let set = dir.path().join("XCTestDevices");
        let mut w = DeviceSetWatcher::new(vec![set.clone()], None);
        std::fs::create_dir_all(set.join(U1)).unwrap();
        // The event names the parent folder that gained the set folder.
        let new = w.rescan(&[dir.path().to_path_buf()]);
        assert_eq!(new.len(), 1);
    }

    #[tokio::test]
    async fn waits_for_device_plist() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(U1);
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(wait_for_device_plist(&folder, 2, Duration::from_millis(1)).await, None);
        let mut d = plist::Dictionary::new();
        d.insert("state".into(), plist::Value::Integer(1.into()));
        plist::Value::Dictionary(d).to_file_xml(folder.join("device.plist")).unwrap();
        assert_eq!(wait_for_device_plist(&folder, 2, Duration::from_millis(1)).await, Some(1));
    }

    #[tokio::test]
    async fn file_system_events_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let set = dir.path().join("Devices");
        std::fs::create_dir_all(&set).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut w = DeviceSetWatcher::new(vec![set.clone()], Some(tx));
        assert!(w.is_watching());
        std::fs::create_dir_all(set.join(U1)).unwrap();
        let paths = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("an event").unwrap();
        let new = w.rescan(&paths);
        assert_eq!(new.len(), 1, "{paths:?}");
    }
}
