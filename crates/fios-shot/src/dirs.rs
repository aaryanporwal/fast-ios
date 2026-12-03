//! Where the shot layer keeps files: the runner cache and the host temp
//! folder (session folders, one-off read folders, default screenshot
//! folder).
//!
//! Tests point both somewhere else with [`with_dirs`], a task-local like
//! `fios_host::clock::with_clock`, because the environment cannot be
//! changed safely from a test.

use std::future::Future;
use std::path::PathBuf;

/// Overrides for [`cache_folder`] and [`temp_dir`].
#[derive(Debug, Clone)]
pub struct Dirs {
    pub cache: PathBuf,
    pub temp: PathBuf,
}

tokio::task_local! {
    static DIRS: Dirs;
}

/// Runs `fut` with `dirs` answering [`cache_folder`] and [`temp_dir`].
pub async fn with_dirs<F: Future>(dirs: Dirs, fut: F) -> F::Output {
    DIRS.scope(dirs, fut).await
}

/// `~/Library/Caches/fast-ios` (holds the screen-tree runner);
/// `FASTIOS_CACHE_DIR` moves it.
///
/// Same rule as Swift's `Leftovers.cacheFolder`. Leftovers is being ported
/// into fios-sim; this local copy keeps fios-shot independent of it.
pub fn cache_folder() -> PathBuf {
    if let Ok(d) = DIRS.try_with(|d| d.cache.clone()) {
        return d;
    }
    match std::env::var("FASTIOS_CACHE_DIR") {
        Ok(dir) if !dir.is_empty() => fios_host::paths::expand_tilde(&dir),
        _ => fios_host::paths::home().join("Library/Caches/fast-ios"),
    }
}

/// The host's temp folder, as Foundation's `FileManager.temporaryDirectory`
/// gives it: `$TMPDIR` (the per-user `/var/folders/…/T/` on macOS), else the
/// system default.
pub fn temp_dir() -> PathBuf {
    if let Ok(d) = DIRS.try_with(|d| d.temp.clone()) {
        return d;
    }
    std::env::temp_dir()
}
