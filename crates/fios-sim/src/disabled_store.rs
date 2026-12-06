//! The simulator's launchd disable overrides on disk.
//!
//! launchd_sim is a host process, so the overrides live beside the device's
//! launchd.log in a per-UDID host folder, not in the device's data folder:
//! `/private/var/tmp/com.apple.CoreSimulator.SimDevice.<UDID>/disabled.plist`.
//! launchd_sim reads it when it starts and rewrites it on every
//! `launchctl disable`/`enable`. The shape is a flat dict of label -> bool.
//! (Path and shape from simslim's disabled_store.go.)
//!
//! Write only while the device is shut down: a running launchd_sim keeps its
//! own copy in memory and may write it back. The merge itself is
//! `fios_core::disabled_store`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::RwLock;

use fios_core::FiosError;
use fios_core::catalog;
pub use fios_core::disabled_store::Change;
use plist::{Dictionary, Value};

static ROOT_OVERRIDE: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Moves the root (`/private/var/tmp`) for the whole process; None goes back
/// to the real one. For tests and the fake Mac.
pub fn override_root(root: Option<PathBuf>) {
    *ROOT_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = root;
}

/// `/private/var/tmp`, unless overridden.
pub fn root() -> PathBuf {
    ROOT_OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| PathBuf::from("/private/var/tmp"))
}

/// `<root>/com.apple.CoreSimulator.SimDevice.<udid>`
pub fn folder(udid: &str) -> PathBuf {
    root().join(format!("com.apple.CoreSimulator.SimDevice.{udid}"))
}

/// `<folder>/disabled.plist`
pub fn path(udid: &str) -> PathBuf {
    folder(udid).join("disabled.plist")
}

/// The whole file as a dictionary. A device that never booted has no file:
/// nothing is disabled, so that is an empty dictionary, not an error.
pub fn read_dictionary(udid: &str) -> Result<Dictionary, FiosError> {
    let p = path(udid);
    if !p.exists() {
        return Ok(Dictionary::new());
    }
    let value: Value = plist::from_file(&p).map_err(|e| FiosError::internal(format!("{}: {e}", p.display())))?;
    Ok(value.into_dictionary().unwrap_or_default())
}

/// Every boolean entry verbatim, including the explicit `false` entries the
/// runtime writes for itself.
pub fn read(udid: &str) -> Result<BTreeMap<String, bool>, FiosError> {
    Ok(fios_core::disabled_store::entries(&read_dictionary(udid)?))
}

/// The labels set to `true`; empty when the file cannot be read.
pub fn disabled_labels(udid: &str) -> BTreeSet<String> {
    read_dictionary(udid).map(|d| fios_core::disabled_store::disabled_labels(&d)).unwrap_or_default()
}

/// Writes the store atomically (temp file in the same folder, then
/// rename(2)) so launchd_sim can never read a half-written file. The folder
/// is created with mode 0700, the file has mode 0644.
pub fn write(udid: &str, dict: &Dictionary) -> Result<(), FiosError> {
    let dir = folder(udid);
    create_private_dir(&dir)?;
    let mut data = Vec::new();
    Value::Dictionary(dict.clone())
        .to_writer_xml(&mut data)
        .map_err(|e| FiosError::internal(format!("Cannot encode disabled.plist: {e}")))?;
    let temp = dir.join(format!("disabled.plist.{}", uuid::Uuid::new_v4().to_string().to_uppercase()));
    let result = (|| -> std::io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o644);
        }
        let mut file = options.open(&temp)?;
        file.write_all(&data)?;
        file.sync_all().ok();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(0o644))?;
        }
        fs::rename(&temp, path(udid))
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&temp);
        return Err(FiosError::Io(e));
    }
    Ok(())
}

/// [`write`] from label -> bool entries.
pub fn write_entries(udid: &str, entries: &BTreeMap<String, bool>) -> Result<(), FiosError> {
    write(udid, &fios_core::disabled_store::dictionary(entries))
}

fn create_private_dir(dir: &std::path::Path) -> Result<(), FiosError> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    Ok(())
}

/// Makes the managed labels match `disable` (see
/// `fios_core::disabled_store::merge`). Entries outside `managed` are never
/// touched. Writes nothing when nothing changes.
pub fn apply_managed(udid: &str, disable: &BTreeSet<String>, managed: &BTreeSet<String>) -> Result<Change, FiosError> {
    let mut dict = read_dictionary(udid)?;
    let change = fios_core::disabled_store::merge(&mut dict, disable, managed);
    if !change.is_empty() {
        write(udid, &dict)?;
    }
    Ok(change)
}

/// [`apply_managed`] over every label fast-ios manages.
pub fn apply(udid: &str, disable: &BTreeSet<String>) -> Result<Change, FiosError> {
    apply_managed(udid, disable, catalog::managed())
}

/// True when [`apply`] would change the store (Swift's
/// `Slimmer.pendingChange`).
pub fn pending_change(udid: &str, disable: &BTreeSet<String>) -> Result<bool, FiosError> {
    Ok(fios_core::disabled_store::pending(&read_dictionary(udid)?, disable, catalog::managed()))
}

/// Removes the folder (a simulator fast-ios deleted).
pub fn remove(udid: &str) {
    let _ = fs::remove_dir_all(folder(udid));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{fake_udid, ready};

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn entries(items: &[(&str, bool)]) -> BTreeMap<String, bool> {
        items.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    /// A simulator that never booted has an empty store, not an error.
    #[test]
    fn missing_store_is_empty() {
        ready();
        let udid = fake_udid();
        assert!(read(&udid).unwrap().is_empty());
        assert!(disabled_labels(&udid).is_empty());
    }

    /// write then read returns every entry, false ones too.
    #[test]
    fn round_trip() {
        ready();
        let udid = fake_udid();
        let e =
            entries(&[("com.apple.assetsd", true), ("com.apple.contactsd", true), ("com.apple.runtime.own", false)]);
        write_entries(&udid, &e).unwrap();
        assert_eq!(read(&udid).unwrap(), e);
        assert_eq!(disabled_labels(&udid), set(&["com.apple.assetsd", "com.apple.contactsd"]));
        remove(&udid);
    }

    /// write leaves no temp file and sets mode 0644.
    #[cfg(unix)]
    #[test]
    fn write_is_clean() {
        use std::os::unix::fs::PermissionsExt;
        ready();
        let udid = fake_udid();
        write_entries(&udid, &entries(&[("a", true)])).unwrap();
        write_entries(&udid, &entries(&[("b", true)])).unwrap();
        let files: Vec<String> = fs::read_dir(folder(&udid))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, ["disabled.plist"]);
        assert_eq!(fs::metadata(path(&udid)).unwrap().permissions().mode() & 0o777, 0o644);
        assert_eq!(fs::metadata(folder(&udid)).unwrap().permissions().mode() & 0o777, 0o700);
        remove(&udid);
    }

    /// Concurrent writers never expose a half-written file to a reader.
    #[test]
    fn atomic_under_concurrency() {
        ready();
        let udid = fake_udid();
        let make = |n: usize| -> BTreeMap<String, bool> {
            (0..400).map(|i| (format!("com.example.writer{n}.label{i}"), true)).collect()
        };
        write_entries(&udid, &make(0)).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        let bad = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    match read(&udid) {
                        Ok(r) if r.len() == 400 => {}
                        _ => {
                            bad.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            });
            let writers: Vec<_> = (1..=6)
                .map(|w| {
                    let udid = udid.clone();
                    s.spawn(move || {
                        for _ in 0..40 {
                            let _ = write_entries(&udid, &make(w));
                        }
                    })
                })
                .collect();
            for w in writers {
                w.join().unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        assert_eq!(bad.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(read(&udid).unwrap().len(), 400);
        remove(&udid);
    }

    /// apply disables, re-enables, and never touches labels it does not manage.
    #[test]
    fn apply_changes_only_managed_labels() {
        ready();
        let udid = fake_udid();
        let managed = set(&["com.apple.assetsd", "com.apple.contactsd", "com.apple.healthd"]);
        write_entries(
            &udid,
            &entries(&[("com.apple.healthd", true), ("com.vendor.other", true), ("com.apple.own", false)]),
        )
        .unwrap();
        let change =
            apply_managed(&udid, &set(&["com.apple.assetsd", "com.apple.contactsd", "not.managed"]), &managed).unwrap();
        assert_eq!(change.disabled, ["com.apple.assetsd", "com.apple.contactsd"]);
        assert_eq!(change.reenabled, ["com.apple.healthd"]);
        assert_eq!(
            read(&udid).unwrap(),
            entries(&[
                ("com.apple.assetsd", true),
                ("com.apple.contactsd", true),
                ("com.vendor.other", true),
                ("com.apple.own", false)
            ])
        );
        remove(&udid);
    }

    /// apply writes nothing when nothing changes.
    #[cfg(unix)]
    #[test]
    fn apply_is_idempotent() {
        use std::os::unix::fs::MetadataExt;
        ready();
        let udid = fake_udid();
        let managed = set(&["com.apple.assetsd"]);
        apply_managed(&udid, &set(&["com.apple.assetsd"]), &managed).unwrap();
        let before = fs::metadata(path(&udid)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let change = apply_managed(&udid, &set(&["com.apple.assetsd"]), &managed).unwrap();
        assert!(change.is_empty());
        let after = fs::metadata(path(&udid)).unwrap();
        assert_eq!(before.ino(), after.ino());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        remove(&udid);
    }

    /// apply refuses to write a protected label, and lifts one an older tool left.
    #[test]
    fn store_never_disables_protected() {
        ready();
        let udid = fake_udid();
        write_entries(&udid, &entries(&[("com.apple.backboardd", true)])).unwrap();
        let mut want: BTreeSet<String> = fios_core::never_disable::labels().keys().cloned().collect();
        want.insert("com.apple.assetsd".into());
        let change = apply(&udid, &want).unwrap();
        assert_eq!(change.disabled, ["com.apple.assetsd"]);
        assert_eq!(change.reenabled, ["com.apple.backboardd"]);
        assert!(disabled_labels(&udid).iter().all(|l| !fios_core::never_disable::is_protected(l)));
        remove(&udid);
    }

    /// slim reboots a booted simulator only when the store would change.
    #[test]
    fn pending_change_rules() {
        ready();
        let udid = fake_udid();
        let want = set(&["com.apple.assetsd", "com.apple.contactsd"]);
        assert!(pending_change(&udid, &want).unwrap(), "empty store: change pending");
        apply(&udid, &want).unwrap();
        assert!(!pending_change(&udid, &want).unwrap(), "already applied: no reboot");
        assert!(pending_change(&udid, &set(&["com.apple.assetsd"])).unwrap(), "contactsd must be re-enabled");
        let mut with_protected = want.clone();
        with_protected.insert("com.apple.backboardd".into());
        assert!(!pending_change(&udid, &with_protected).unwrap(), "a protected label is dropped, not a change");
        remove(&udid);
    }
}
