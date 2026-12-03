//! The app cache: built simulator apps keyed by a fingerprint of the
//! project's inputs (`fios_inspect::fingerprint`), so an agent whose native
//! code is unchanged skips the compile. The folder layout and the manifest
//! are the Swift ones (`<cache>/apps/<fingerprint>/manifest.json` next to
//! the `.app`, dates as ISO 8601 with milliseconds), so caches written by
//! the Swift releases still hit.
//!
//! # Modules (Swift source in brackets)
//!
//! - [`store`] (AppCache.swift): [`CachedApp`], [`AppCacheSummary`],
//!   `list() -> Vec<CachedApp>`, `load(fp)`, `app_path(&m)`,
//!   `lookup(&AppFingerprint) -> Option<CachedApp>` (marks it used),
//!   `has_entries(project_id)`, `validate(app, &fp)`,
//!   `configuration_from_path(path)`, `architectures(exe)` (read from the
//!   Mach-O header in-process; Swift ran `lipo -archs`),
//!   `add(app, &fp, project_name, variant, build_seconds) -> Result<CachedApp>`,
//!   `evict(keeping, cap) -> Vec<CachedApp>`, `clear(fingerprint) ->
//!   Result<Vec<CachedApp>>`, `ago(date)`, `ago_at(date, now)`, `iso(date)`.
//! - [`build`] (AppCache+Build.swift): [`BuildHolder`], [`ObtainOutcome`],
//!   [`ObtainRequest`], `obtain(&fp, &ObtainRequest, log, build) ->
//!   Result<ObtainOutcome>` (single flight on `.locks/<fingerprint>.lock`),
//!   [`AppCacheRequest`], [`AppCacheResolution`], `is_project_folder(path)`,
//!   `resolve(folder, &AppCacheRequest, log) ->
//!   Result<Option<AppCacheResolution>>`, `run_build(command, root,
//!   built_app, configuration) -> Result<(PathBuf, f64)>`,
//!   `find_build(folder) -> Result<(PathBuf, String)>` (Swift's
//!   `AppRunner.findBuild`, here so `run`, `shot` and the cache share it
//!   without a crate cycle).
//! - [`apps`] (MCPTools+Apps.swift): [`AppsOutput`] (`apps --json`),
//!   [`AppsWhy`] (`explain`, `plain`), [`AppsInput`] and `apps(&AppsInput)
//!   -> Result<AppsOutput>`, [`CacheInput`] and `cache_request(&CacheInput)
//!   -> Result<AppCacheRequest>` (the `build`, `builtApp`, `configuration`,
//!   `variant`, `buildTimeout` arguments of `run` and `shot`).
//!
//! Errors: what Swift threw as `AppCacheError` is `FiosError::Internal`
//! (code `internal`, as Swift classified it); a missing local build is
//! `FiosError::App`.
//!
//! # Folder
//!
//! [`folder`] is `$FASTIOS_CACHE_DIR/apps`, else
//! `~/Library/Caches/fast-ios/apps`. A test (or `bench build`, which uses a
//! throwaway cache) points it elsewhere with [`with_cache_dir`] for one task
//! or [`override_cache_dir`] for the process; both stand for
//! `FASTIOS_CACHE_DIR`, so `apps` is appended.
#![forbid(unsafe_code)]

pub mod apps;
pub mod build;
pub mod store;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::path::PathBuf;
use std::sync::RwLock;

pub use apps::{AppsInput, AppsOutput, AppsWhy, CacheInput};
pub use build::{AppCacheRequest, AppCacheResolution, BuildHolder, ObtainOutcome, ObtainRequest};
pub use fios_sim::Log;
pub use store::{AppCacheSummary, CachedApp};

static CACHE_DIR_OVERRIDE: RwLock<Option<PathBuf>> = RwLock::new(None);

tokio::task_local! {
    static CACHE_DIR: PathBuf;
}

/// Stands for `FASTIOS_CACHE_DIR` for the whole process (None goes back to
/// the environment). Tests use it: they cannot set the variable.
pub fn override_cache_dir(dir: Option<PathBuf>) {
    *CACHE_DIR_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = dir;
}

/// Runs `fut` with `dir` standing for `FASTIOS_CACHE_DIR` (Swift's
/// `bench build` set the variable for the run).
pub async fn with_cache_dir<F: Future>(dir: PathBuf, fut: F) -> F::Output {
    CACHE_DIR.scope(dir, fut).await
}

/// The cache root in effect, without `apps`: the task's, the process
/// override, or `FASTIOS_CACHE_DIR`. None for the default folder.
pub fn cache_dir() -> Option<PathBuf> {
    if let Ok(dir) = CACHE_DIR.try_with(Clone::clone) {
        return Some(dir);
    }
    if let Some(dir) = CACHE_DIR_OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(dir);
    }
    match std::env::var("FASTIOS_CACHE_DIR") {
        Ok(dir) if !dir.is_empty() => Some(fios_host::paths::expand_tilde(&dir)),
        _ => None,
    }
}

/// `~/Library/Caches/fast-ios/apps`, or `$FASTIOS_CACHE_DIR/apps`.
pub fn folder() -> PathBuf {
    match cache_dir() {
        Some(dir) => dir.join("apps"),
        None => fios_host::paths::home().join("Library/Caches/fast-ios/apps"),
    }
}

/// Size cap in bytes: `FASTIOS_APP_CACHE_GB` (default 10).
pub fn max_bytes() -> i64 {
    let gb = std::env::var("FASTIOS_APP_CACHE_GB").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(10.0);
    (gb * 1_073_741_824.0) as i64
}
