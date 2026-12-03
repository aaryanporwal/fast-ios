//! File helpers: atomic writes and advisory locks. Several agents call
//! fast-ios at once, so shared files are locked, written to a temporary
//! file and renamed into place.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

use fios_core::FiosError;

/// Writes `bytes` to `path` atomically (temp file in the same folder, then
/// rename), creating the folder.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FiosError> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all().ok();
    tmp.persist(path).map_err(|e| FiosError::Io(e.error))?;
    Ok(())
}

/// Serializes `value` with Swift-compatible pretty JSON and writes it atomically.
pub fn write_json_pretty<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), FiosError> {
    let text = fios_core::json::to_string_pretty(value)?;
    write_atomic(path, text.as_bytes())
}

/// Reads and parses JSON; None when the file is missing or unreadable
/// (callers fall back to defaults, like the Swift code).
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let data = fs::read(path).ok()?;
    serde_json::from_slice(&data).ok()
}

/// Holds an exclusive flock(2) on `lock_path` while `body` runs. The lock is
/// released when the guard drops, also on panic.
pub fn with_lock<T>(lock_path: &Path, body: impl FnOnce() -> Result<T, FiosError>) -> Result<T, FiosError> {
    let _guard = lock(lock_path)?;
    body()
}

/// An exclusive lock, released on drop.
pub struct LockGuard {
    file: File,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Blocks until the exclusive lock on `lock_path` is held.
pub fn lock(lock_path: &Path) -> Result<LockGuard, FiosError> {
    if let Some(dir) = lock_path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lock_path)?;
    file.lock().map_err(|e| FiosError::internal(format!("Cannot lock {}: {e}", lock_path.display())))?;
    Ok(LockGuard { file })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_and_lock() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a/b.json");
        write_json_pretty(&p, &serde_json::json!({"b": 1, "a": 2})).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "{\n  \"a\" : 2,\n  \"b\" : 1\n}");
        let v: serde_json::Value = read_json(&p).unwrap();
        assert_eq!(v["a"], 2);
        let n = with_lock(&dir.path().join("x.lock"), || Ok(5)).unwrap();
        assert_eq!(n, 5);
    }
}
