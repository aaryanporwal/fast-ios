//! Makes new simulators light before their first boot.
//!
//! A file-system watch (FSEvents on macOS, through `notify`) on
//! ~/Library/Developer reports when a CoreSimulator device-set folder
//! (`CoreSimulator/Devices`, `XCTestDevices`) changes. Each new device
//! folder is read straight from its `device.plist` and, while it is still
//! shut down, reported as a [`NewDevice`]; the caller writes the profile's
//! overrides into its launchd store, so its first boot starts none of those
//! services. Existing simulators are never touched.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fios_core::FiosError;
use notify::Watcher as _;
use tokio::sync::mpsc;

/// A device folder that appeared in a watched set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDevice {
    pub udid: String,
    pub folder: PathBuf,
    /// `device.plist` says Shutdown (state 1).
    pub is_shutdown: bool,
}

/// Watches device-set folders for new simulators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSetWatcher {
    pub set_folders: Vec<PathBuf>,
}

impl Default for DeviceSetWatcher {
    fn default() -> Self {
        Self::new(default_set_folders())
    }
}

/// `~/Library/Developer/CoreSimulator/Devices` and `~/Library/Developer/XCTestDevices`.
pub fn default_set_folders() -> Vec<PathBuf> {
    vec![fios_host::paths::default_device_set(), fios_host::paths::xctest_device_set()]
}

impl DeviceSetWatcher {
    pub fn new(set_folders: Vec<PathBuf>) -> Self {
        Self { set_folders: set_folders.iter().map(|f| fios_host::paths::standardize(f)).collect() }
    }

    /// The watcher for one custom set (the helper's `--set`), or the
    /// default folders.
    pub fn for_device_set(set: Option<&str>) -> Self {
        match set {
            Some(s) => Self::new(vec![PathBuf::from(s)]),
            None => Self::default(),
        }
    }

    /// The folder the file-system watch covers: the deepest folder above
    /// every set folder.
    pub fn watch_root(&self) -> PathBuf {
        self.set_folders
            .iter()
            .map(|f| f.parent().map(Path::to_path_buf).unwrap_or_else(|| f.clone()))
            .reduce(|a, b| common_ancestor(&a, &b))
            .unwrap_or_else(fios_host::paths::home)
    }

    /// What each set folder holds now, for [`Scan::handle`].
    pub fn scan(&self) -> Scan {
        Scan {
            known: self.set_folders.iter().map(|f| (f.clone(), device_folders(f))).collect(),
            set_folders: self.set_folders.clone(),
        }
    }

    /// Runs until the future is dropped, calling `on_new` for each new
    /// device. Fails only when the file-system watch cannot start.
    pub async fn run<F, Fut>(&self, mut on_new: F) -> Result<(), FiosError>
    where
        F: FnMut(NewDevice) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let mut scan = self.scan();
        let (_watch, mut changes) = folder_events(&self.watch_root())?;
        while let Some(paths) = changes.recv().await {
            for device in scan.handle(&paths).await {
                on_new(device).await;
            }
        }
        Ok(())
    }
}

/// The device folders known in each set folder.
#[derive(Debug, Clone)]
pub struct Scan {
    set_folders: Vec<PathBuf>,
    known: BTreeMap<PathBuf, BTreeSet<String>>,
}

impl Scan {
    /// One batch of changed paths: every set folder that is, or lies under,
    /// a changed path (it was just created, or events were coalesced) is
    /// read again; each new device folder whose device.plist appears is
    /// returned.
    pub async fn handle(&mut self, touched: &[PathBuf]) -> Vec<NewDevice> {
        let touched: BTreeSet<PathBuf> = touched.iter().map(|p| comparable(p)).collect();
        let affected: Vec<PathBuf> = self
            .set_folders
            .iter()
            .filter(|f| {
                let f = comparable(f);
                touched.iter().any(|t| f.starts_with(t) || t.starts_with(&f))
            })
            .cloned()
            .collect();
        let mut out = Vec::new();
        for folder in affected {
            let now = device_folders(&folder);
            let known = self.known.get(&folder).cloned().unwrap_or_default();
            for udid in now.difference(&known) {
                let device_folder = folder.join(udid);
                if let Some(state) = wait_for_device_plist(&device_folder).await {
                    out.push(NewDevice { udid: udid.clone(), folder: device_folder, is_shutdown: state == 1 });
                }
            }
            self.known.insert(folder, now);
        }
        out
    }
}

/// A path as FSEvents and our own folders can both be compared:
/// standardized, and without macOS's `/private` in front of `/var` and
/// `/tmp` (FSEvents reports the real path, temp folders come as the link).
fn comparable(p: &Path) -> PathBuf {
    let p = fios_host::paths::standardize(p);
    for linked in ["/private/var", "/private/tmp", "/private/etc"] {
        if let Ok(rest) = p.strip_prefix(linked) {
            return Path::new(&linked["/private".len()..]).join(rest);
        }
    }
    p
}

/// The names in `folder` that are UUIDs.
pub fn device_folders(folder: &Path) -> BTreeSet<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return BTreeSet::new() };
    entries
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| fios_host::process::is_uuid(n))
        .collect()
}

/// `simctl create` writes device.plist just after the folder. Returns its
/// `state` (1 = Shutdown), or None if it never appeared (2 s).
pub async fn wait_for_device_plist(folder: &Path) -> Option<i64> {
    let plist = folder.join("device.plist");
    for _ in 0..200 {
        if let Some(state) = plist::Value::from_file(&plist)
            .ok()
            .and_then(|v| v.as_dictionary().and_then(|d| d.get("state")).and_then(plist::Value::as_signed_integer))
        {
            return Some(state);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    None
}

/// The deepest folder holding both `a` and `b`.
pub fn common_ancestor(a: &Path, b: &Path) -> PathBuf {
    a.components().zip(b.components()).take_while(|(x, y)| x == y).map(|(x, _)| x.as_os_str()).collect()
}

/// Folder-level change events under `root`, delivered as batches of paths.
/// The watch lasts as long as the returned watcher is kept. When `root`
/// does not exist yet, the nearest folder above it is watched.
pub fn folder_events(
    root: &Path,
) -> Result<(notify::RecommendedWatcher, mpsc::UnboundedReceiver<Vec<PathBuf>>), FiosError> {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res
            && !event.paths.is_empty()
        {
            let _ = tx.send(event.paths);
        }
    })
    .map_err(|e| FiosError::internal(format!("Cannot watch for new simulators: {e}")))?;
    let mut target = root.to_path_buf();
    while !target.exists() {
        match target.parent() {
            Some(p) => target = p.to_path_buf(),
            None => break,
        }
    }
    watcher
        .watch(&target, notify::RecursiveMode::Recursive)
        .map_err(|e| FiosError::internal(format!("Cannot watch {} for new simulators: {e}", target.display())))?;
    Ok((watcher, rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_prefix_and_paths_inside_a_set_compare() {
        assert_eq!(comparable(Path::new("/private/var/folders/x/Devices")), PathBuf::from("/var/folders/x/Devices"));
        assert_eq!(comparable(Path::new("/private/tmp/a")), PathBuf::from("/tmp/a"));
        assert_eq!(comparable(Path::new("/Users/u/Devices")), PathBuf::from("/Users/u/Devices"));
    }

    #[tokio::test]
    async fn a_change_inside_the_set_reported_by_its_real_path_is_seen() {
        let tmp = tempfile::tempdir().unwrap();
        let set = tmp.path().join("Devices");
        std::fs::create_dir_all(&set).unwrap();
        let mut scan = DeviceSetWatcher::new(vec![set.clone()]).scan();
        let udid = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEF";
        write_device(&set.join(udid), 1);
        let real = std::fs::canonicalize(&set).unwrap().join(udid).join("device.plist");
        let found = scan.handle(&[real]).await;
        assert_eq!(found.iter().map(|d| d.udid.as_str()).collect::<Vec<_>>(), [udid]);
    }

    fn write_device(folder: &Path, state: i64) {
        std::fs::create_dir_all(folder).unwrap();
        let mut d = plist::Dictionary::new();
        d.insert("state".into(), plist::Value::Integer(state.into()));
        plist::Value::Dictionary(d).to_file_xml(folder.join("device.plist")).unwrap();
    }

    #[test]
    fn watch_root_is_the_common_folder() {
        let w = DeviceSetWatcher::new(vec![
            "/u/Library/Developer/CoreSimulator/Devices".into(),
            "/u/Library/Developer/XCTestDevices".into(),
        ]);
        assert_eq!(w.watch_root(), PathBuf::from("/u/Library/Developer"));
        let one = DeviceSetWatcher::for_device_set(Some("/tmp/sets/a"));
        assert_eq!(one.watch_root(), PathBuf::from("/tmp/sets"));
    }

    /// A new device folder is reported once, with its state; existing ones and non-UUID folders never.
    #[tokio::test]
    async fn reports_new_device_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let set = tmp.path().join("Devices");
        let old = "11111111-2222-3333-4444-555555555555";
        write_device(&set.join(old), 1);
        let w = DeviceSetWatcher::new(vec![set.clone()]);
        let mut scan = w.scan();
        let new = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE";
        let booting = "AAAAAAAA-BBBB-CCCC-DDDD-FFFFFFFFFFFF";
        write_device(&set.join(new), 1);
        write_device(&set.join(booting), 3);
        std::fs::create_dir_all(set.join("device_set.plist.d")).unwrap();
        // An unrelated change does nothing.
        assert!(scan.handle(&[tmp.path().join("elsewhere")]).await.is_empty());
        // A change to a folder above the set counts.
        let found = scan.handle(&[tmp.path().to_path_buf()]).await;
        assert_eq!(
            found,
            [
                NewDevice { udid: new.into(), folder: set.join(new), is_shutdown: true },
                NewDevice { udid: booting.into(), folder: set.join(booting), is_shutdown: false },
            ]
        );
        assert!(scan.handle(std::slice::from_ref(&set)).await.is_empty(), "reported once");
    }

    /// The real file-system watch delivers the change.
    #[tokio::test]
    async fn file_system_events_arrive() {
        let tmp = tempfile::tempdir().unwrap();
        let set = tmp.path().join("Devices");
        std::fs::create_dir_all(&set).unwrap();
        let w = DeviceSetWatcher::new(vec![set.clone()]);
        let udid = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE";
        let seen = std::sync::Mutex::new(Vec::new());
        let run = w.run(|d| {
            seen.lock().unwrap().push(d.udid);
            async {}
        });
        let make = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            write_device(&set.join(udid), 1);
            // FSEvents delivers in batches; give it up to 10 s.
            for _ in 0..1000 {
                if !seen.lock().unwrap().is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            r = run => panic!("watcher stopped: {r:?}"),
            _ = make => {}
        }
        assert_eq!(*seen.lock().unwrap(), [udid]);
    }
}
