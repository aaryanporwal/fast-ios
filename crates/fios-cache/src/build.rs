//! Single-flight builds and how `run` and `shot` use the cache for a project
//! folder (Swift's AppCache+Build.swift, and `AppRunner.findBuild`).

use std::fs;
use std::future::Future;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fios_core::json::date;
use fios_core::units::{duration, fmt1};
use fios_core::{Date, FiosError};
use fios_host::shell::{Cmd, run};
use fios_host::{clock, fsx, sys};
use fios_inspect::fingerprint::{self, AppFingerprint, FingerprintOptions, Kind, shell_quote};
use serde::{Deserialize, Serialize};

use crate::store::{self, AppCacheSummary, CachedApp, absolute, app_path, configuration_from_path, iso, lookup};
use crate::{Log, folder};

/// Who holds a build lock, written into the lock file for the agents that wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildHolder {
    pub pid: i32,
    #[serde(with = "date::iso_millis")]
    pub started_at: Date,
    pub command: String,
}

/// What a caller of [`obtain`] got.
#[derive(Debug, Clone, PartialEq)]
pub enum ObtainOutcome {
    /// Already stored.
    Hit(CachedApp),
    /// This call built and stored it.
    Built(CachedApp),
    /// Another process built it while this one waited (seconds).
    Waited(CachedApp, f64),
}

impl ObtainOutcome {
    pub fn app(&self) -> &CachedApp {
        match self {
            Self::Hit(m) | Self::Built(m) | Self::Waited(m, _) => m,
        }
    }
}

/// The settings of one [`obtain`].
#[derive(Debug, Clone, PartialEq)]
pub struct ObtainRequest {
    pub project_name: String,
    pub variant: Option<String>,
    /// The build command, written into the lock for the agents that wait.
    pub command: String,
    /// How long a waiter waits for another build, in seconds (20 min).
    pub timeout: f64,
    /// How often a waiter looks again, in seconds (0.5).
    pub poll: f64,
}

impl ObtainRequest {
    pub fn new(project_name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            project_name: project_name.into(),
            variant: None,
            command: command.into(),
            timeout: 20.0 * 60.0,
            poll: 0.5,
        }
    }
}

/// The stored app for `fp`, building it with `build` on a miss. `build`
/// returns the .app it produced and how long it took; tests pass fakes.
///
/// Single flight: one process builds a fingerprint at a time. The others
/// wait for its result, then reuse it. The lock is a `flock` on
/// `.locks/<fingerprint>.lock`, which the kernel releases when the builder
/// exits, so a crashed builder never blocks the others: the next waiter
/// takes the lock and builds. After `timeout` a waiter gives up with an
/// error that says who is building. Cancelling the call drops the lock.
pub async fn obtain<F, Fut>(
    fp: &AppFingerprint,
    req: &ObtainRequest,
    log: Log<'_>,
    build: F,
) -> Result<ObtainOutcome, FiosError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(PathBuf, f64), FiosError>>,
{
    if let Some(hit) = lookup(fp) {
        return Ok(ObtainOutcome::Hit(hit));
    }
    let locks = folder().join(".locks");
    fs::create_dir_all(&locks)?;
    let lock_path = locks.join(format!("{}.lock", fp.hash));
    let start = Instant::now();
    let mut told_waiting = false;
    let mut build = Some(build);
    loop {
        let guard = fsx::try_lock(&lock_path).map_err(|e| {
            FiosError::internal(format!(
                "Cannot open the build lock {} ({e}). Check that the folder is writable.",
                lock_path.display()
            ))
        })?;
        if let Some(guard) = guard {
            // Someone may have finished between our lookup and the lock.
            if let Some(hit) = lookup(fp) {
                let waited = start.elapsed().as_secs_f64();
                return Ok(if told_waiting { ObtainOutcome::Waited(hit, waited) } else { ObtainOutcome::Hit(hit) });
            }
            let holder = BuildHolder { pid: sys::getpid(), started_at: clock::now(), command: req.command.clone() };
            if let Ok(text) = fios_core::json::to_string_pretty(&holder) {
                let _ = guard.file().set_len(0);
                let _ = guard.file().write_all_at(text.as_bytes(), 0);
            }
            if told_waiting {
                log("The other build stopped without storing an app; building it here.");
            }
            let Some(build) = build.take() else {
                return Err(FiosError::internal("The app cache tried to build twice in one call."));
            };
            let (app, seconds) = build().await?;
            let stored = store::add(&app, fp, &req.project_name, req.variant.as_deref(), Some(seconds))?;
            let _ = guard.file().set_len(0);
            return Ok(ObtainOutcome::Built(stored));
        }
        let holder: Option<BuildHolder> = fs::read(&lock_path).ok().and_then(|d| serde_json::from_slice(&d).ok());
        let waited = start.elapsed().as_secs_f64();
        if !told_waiting {
            told_waiting = true;
            let who = match &holder {
                Some(h) => format!(
                    "Another agent (process {}) started building this app {} s ago",
                    h.pid,
                    (clock::now() - h.started_at).num_milliseconds() / 1000
                ),
                None => "Another agent is building this app".into(),
            };
            log(&format!("{who}; waiting for it (up to {}) instead of building it twice.", duration(req.timeout)));
        }
        if waited >= req.timeout {
            let who = match &holder {
                Some(h) => format!("process {}, running `{}`", h.pid, h.command),
                None => "another process".into(),
            };
            return Err(FiosError::internal(format!(
                "Waited {} for {who} to build this app, and it is still building. Nothing was installed. Next: run the same command again later, or pass a longer --build-timeout.",
                duration(req.timeout)
            )));
        }
        tokio::time::sleep(Duration::from_secs_f64(req.poll.max(0.0))).await;
        if let Some(hit) = lookup(fp) {
            return Ok(ObtainOutcome::Waited(hit, start.elapsed().as_secs_f64()));
        }
    }
}

/// How `run` and `shot` use the app cache for a project folder.
#[derive(Debug, Clone, PartialEq)]
pub struct AppCacheRequest {
    /// Shell command that builds the app, run in the project folder on a miss.
    pub build: Option<String>,
    /// Where the build puts the .app, relative to the project folder. When
    /// None, the newest simulator build in the project is used.
    pub built_app: Option<String>,
    pub options: FingerprintOptions,
    /// Seconds to wait for another agent's build (20 min).
    pub timeout: f64,
}

impl Default for AppCacheRequest {
    fn default() -> Self {
        Self { build: None, built_app: None, options: FingerprintOptions::default(), timeout: 20.0 * 60.0 }
    }
}

/// What [`resolve`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct AppCacheResolution {
    /// None on a miss with no --build: the caller looks for a local build.
    pub app: Option<PathBuf>,
    /// For `RunOutput.appSource`.
    pub source: String,
    pub summary: AppCacheSummary,
}

/// A folder `run` treats as a project (so the cache may apply): not an .app,
/// and it has an Xcode project, a Swift package, a package.json or `ios`.
pub fn is_project_folder(path: &str) -> bool {
    let url = absolute(path);
    if url.extension().is_some_and(|e| e == "app") || !url.is_dir() {
        return false;
    }
    let Ok(dir) = fs::read_dir(&url) else { return false };
    dir.filter_map(Result::ok).filter_map(|e| e.file_name().to_str().map(String::from)).any(|n| {
        n.ends_with(".xcodeproj")
            || n.ends_with(".xcworkspace")
            || n == "Package.swift"
            || n == "package.json"
            || n == "ios"
    })
}

fn what(kind: Kind) -> &'static str {
    if kind == Kind::Expo { "native code" } else { "source files" }
}

/// The app to install for the project in `folder`: a stored one on a hit, a
/// fresh build on a miss when `request.build` is set. Returns None when the
/// cache does not apply (nothing stored for this project and no --build),
/// and a resolution with no app on a miss without --build; then the caller
/// falls back to finding a local build. Fails when the project cannot be
/// cached (`NotCacheable`, code `internal`).
pub async fn resolve(
    folder: &str,
    request: &AppCacheRequest,
    log: Log<'_>,
) -> Result<Option<AppCacheResolution>, FiosError> {
    if request.build.is_none() && !store::has_entries(&fingerprint::project_id(folder).await) {
        return Ok(None);
    }
    let t0 = Instant::now();
    let fp = fingerprint::compute(folder, &request.options).await?;
    let fp_seconds = t0.elapsed().as_secs_f64();
    let what = what(fp.kind);
    let root = absolute(folder);
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(hit) = lookup(&fp) {
        return Ok(Some(resolution(ObtainOutcome::Hit(hit), &fp, fp_seconds, log)));
    }
    let Some(command) = request.build.clone() else {
        let message = format!(
            "No stored app matches this project (fingerprint {}): its {what} changed since the last stored build. Store a build with `fast-ios apps add <app> --project {folder}`, or pass --build \"<command>\" to build and store it. `fast-ios apps why {folder}` shows what changed.",
            fp.short()
        );
        log(&message);
        return Ok(Some(AppCacheResolution {
            app: None,
            source: String::new(),
            summary: AppCacheSummary {
                status: "miss".into(),
                fingerprint: fp.hash.clone(),
                kind: fp.kind.as_str().into(),
                built_at: None,
                saved_seconds: None,
                message,
            },
        }));
    };
    let built_app = request.built_app.clone();
    let configuration = request.options.configuration.clone();
    let short = fp.short().to_string();
    let builder = || async {
        log(&format!("No stored app for fingerprint {short}; building it with `{command}`…"));
        run_build(&command, &root, built_app.as_deref(), &configuration).await
    };
    let mut req = ObtainRequest::new(name, command.clone());
    req.variant = request.options.variant.clone();
    req.timeout = request.timeout;
    let outcome = obtain(&fp, &req, log, builder).await?;
    Ok(Some(resolution(outcome, &fp, fp_seconds, log)))
}

fn saved(build_seconds: Option<f64>, minus: f64) -> Option<f64> {
    build_seconds.map(|b| ((b - minus).max(0.0) * 10.0).round() / 10.0)
}

/// The summary and log line for an outcome.
pub fn resolution(outcome: ObtainOutcome, fp: &AppFingerprint, fp_seconds: f64, log: Log<'_>) -> AppCacheResolution {
    let what = what(fp.kind);
    let short = fp.short();
    let summary = |status: &str, m: &CachedApp, saved_seconds: Option<f64>, message: String| AppCacheSummary {
        status: status.into(),
        fingerprint: fp.hash.clone(),
        kind: fp.kind.as_str().into(),
        built_at: Some(iso(&m.built_at)),
        saved_seconds,
        message,
    };
    match outcome {
        ObtainOutcome::Hit(m) => {
            let skipped =
                m.build_seconds.map(|b| format!(" Skipped a compile that took {} s.", fmt1(b))).unwrap_or_default();
            let message = format!("Reused the app built {}: {what} unchanged.{skipped}", store::ago(&m.built_at));
            log(&message);
            AppCacheResolution {
                app: Some(app_path(&m)),
                source: format!("app cache, fingerprint {short}"),
                summary: summary("hit", &m, saved(m.build_seconds, fp_seconds), message),
            }
        }
        ObtainOutcome::Built(m) => {
            let message = format!(
                "Built and stored the app in {} s; the next run with the same {what} reuses it.",
                fmt1(m.build_seconds.unwrap_or(0.0))
            );
            log(&message);
            AppCacheResolution {
                app: Some(app_path(&m)),
                source: format!("built with --build, stored as {short}"),
                summary: summary("built", &m, None, message),
            }
        }
        ObtainOutcome::Waited(m, seconds) => {
            let message =
                format!("Another agent built this app while this one waited {} s; reusing it.", fmt1(seconds));
            log(&message);
            AppCacheResolution {
                app: Some(app_path(&m)),
                source: format!("app cache, built by another agent, fingerprint {short}"),
                summary: summary("waited", &m, saved(m.build_seconds, seconds), message),
            }
        }
    }
}

/// Runs the build command in `root` with `/bin/sh -c`, and finds the app.
/// Output goes to `.logs/build-<time>-<pid>.log`; a failure shows its last
/// lines.
pub async fn run_build(
    command: &str,
    root: &Path,
    built_app: Option<&str>,
    configuration: &str,
) -> Result<(PathBuf, f64), FiosError> {
    let logs = folder().join(".logs");
    fs::create_dir_all(&logs)?;
    let log_path = logs.join(format!("build-{}-{}.log", clock::now().timestamp(), sys::getpid()));
    let start = Instant::now();
    let script = format!(
        "cd {} && {command} > {} 2>&1",
        shell_quote(&root.to_string_lossy()),
        shell_quote(&log_path.to_string_lossy())
    );
    let r = run(Cmd::new("/bin/sh").args(["-c", &script]).unchecked()).await?;
    let seconds = (start.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    if r.status != 0 {
        let text = fs::read_to_string(&log_path).unwrap_or_default();
        let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(15)..].join("\n");
        return Err(FiosError::internal(format!(
            "The build command failed (exit {}) after {} s, so nothing was stored or installed. Last lines:\n{tail}\nFull log: {}. Next: fix the build, then run again.",
            r.status,
            fmt1(seconds),
            log_path.display()
        )));
    }
    let app = match built_app {
        Some(rel) => {
            let joined = if Path::new(rel).is_absolute() { PathBuf::from(rel) } else { root.join(rel) };
            let app = fios_host::paths::standardize(&joined);
            if !app.exists() {
                return Err(FiosError::internal(format!(
                    "The build finished, but {} does not exist. Check --built-app: it is the .app path the build writes, relative to the project folder.",
                    app.display()
                )));
            }
            app
        }
        None => match find_build(&root.to_string_lossy()) {
            Ok((found, _)) => found,
            Err(_) => {
                return Err(FiosError::internal(
                    "The build finished, but fast-ios found no simulator .app in the project (ios/build, build, DerivedData). Pass --built-app <path to the .app> to say where the build writes it.",
                ));
            }
        },
    };
    if let Some(c) = configuration_from_path(&app.to_string_lossy())
        && c != configuration
    {
        return Err(FiosError::internal(format!(
            "The build produced a {c} app ({}), but the configuration is {configuration}. Pass --configuration {c}, or make the build command build {configuration}.",
            app.display()
        )));
    }
    Ok((app, seconds))
}

/// The newest simulator build for the project in `folder`: under
/// `ios/build`, `build`, `DerivedData`, `ios/DerivedData`, or the Xcode
/// DerivedData folder whose workspace lives in it. Returns the app and why
/// it was picked (Swift's `AppRunner.findBuild`).
pub fn find_build(folder: &str) -> Result<(PathBuf, String), FiosError> {
    let root = absolute(folder);
    if root.extension().is_some_and(|e| e == "app") {
        return Ok((root, "the folder is an app".into()));
    }
    let mut candidates: Vec<(PathBuf, String)> = Vec::new();
    for sub in ["ios/build", "build", "DerivedData", "ios/DerivedData"] {
        let dir = root.join(sub);
        if dir.exists()
            && let Ok(app) = fios_inspect::locate_app(&dir.to_string_lossy())
        {
            candidates.push((app, format!("newest simulator build in {sub}/")));
        }
    }
    let derived = fios_host::paths::home().join("Library/Developer/Xcode/DerivedData");
    let prefix = format!("{}/", root.display());
    for entry in fs::read_dir(&derived).into_iter().flatten().filter_map(Result::ok) {
        let entry = entry.path();
        let Some(dict) =
            plist::from_file::<_, plist::Value>(entry.join("info.plist")).ok().and_then(plist::Value::into_dictionary)
        else {
            continue;
        };
        let Some(workspace) = dict.get("WorkspacePath").and_then(plist::Value::as_string) else { continue };
        if !workspace.starts_with(&prefix) {
            continue;
        }
        let products = entry.join("Build/Products");
        if let Ok(app) = fios_inspect::locate_app(&products.to_string_lossy()) {
            let name = Path::new(workspace).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            candidates.push((app, format!("newest simulator build in DerivedData for {name}")));
        }
    }
    let date = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    // Like Swift's `max(by:)`: the first of equal dates wins.
    let mut best: Option<(PathBuf, String)> = None;
    for c in candidates {
        if best.as_ref().is_none_or(|b| date(&c.0) > date(&b.0)) {
            best = Some(c);
        }
    }
    best.ok_or_else(|| {
        FiosError::app(format!(
            "No simulator build found for {}. Build the app for the simulator first (Xcode: Product > Build with an iOS Simulator destination; `xcodebuild -scheme <scheme> -destination 'generic/platform=iOS Simulator' build`; Expo: `npx expo run:ios`), run fast-ios from the project folder, or pass --app <path to .app>.",
            root.display()
        ))
    })
}
