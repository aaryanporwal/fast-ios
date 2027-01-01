//! `fast-ios run`: lease a simulator, slim it for the app, install, launch
//! (Swift's `AppRunner` in RunApp.swift).
//!
//! - [`RunRequest`] and [`run`]`(&RunRequest, log) -> Result<RunOutput>`.
//! - [`RunInput`] and [`run_request`]: the MCP `run` arguments, checked
//!   before anything runs.
//! - The local build search is `fios_cache::build::find_build` (Swift's
//!   `AppRunner.findBuild`).

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use fios_cache::apps::{CacheInput, cache_request};
use fios_cache::{AppCacheRequest, AppCacheSummary};
use fios_core::json::date;
use fios_core::model::AdmissionPolicy;
use fios_core::output::ProfileSummary;
use fios_core::sim_health::{BootFailure, Replacement};
use fios_core::units::{parse_duration, tenths};
use fios_core::{FiosError, keep_names, profile};
use fios_lease::LeaseRequest;
use fios_lease::commands::{memory_wait, policy_for};
use fios_lease::manager;
use fios_sim::sim_health::BootFailureContext;
use fios_sim::{Log, learned, privacy, simctl, slimmer};
use serde::Serialize;

#[cfg(test)]
mod tests;

/// `run --json`.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunOutput {
    pub schema_version: i64,
    pub udid: String,
    pub name: String,
    /// The .app that was installed.
    pub app: String,
    /// How the app was chosen: "--app", or why it was picked automatically.
    pub app_source: String,
    pub bundle_identifier: Option<String>,
    pub profile: ProfileSummary,
    /// "leased" (from the fast-ios pool) or "given" (--simulator).
    pub simulator_source: String,
    /// When the lease ends unless released earlier (null for --simulator).
    pub lease_expires_at: Option<String>,
    pub launched: bool,
    /// True when the leased simulator was cloned from a slim template.
    pub cloned: bool,
    /// Simulators that failed to boot and were retired before this one.
    pub replaced: Vec<Replacement>,
    pub pid: Option<i64>,
    pub url: Option<String>,
    /// Whether the app came from the app cache; null when the cache was not used.
    pub app_cache: Option<AppCacheSummary>,
    /// Permissions granted before launch with simctl privacy.
    pub granted: Vec<String>,
    pub seconds: RunTimings,
    pub log: Vec<String>,
    /// The app environment the simulator is recorded as signed in to.
    pub environment: Option<String>,
    /// True when it was already signed in to the requested environment.
    pub environment_matched: bool,
}

/// Seconds, to one decimal.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct RunTimings {
    /// Part of `simulator` spent waiting for memory or the lease queue.
    pub waited: f64,
    /// Getting a slim, booted simulator, waiting included.
    pub simulator: f64,
    pub install: f64,
    pub launch: f64,
    pub total: f64,
}

/// What `run` does.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    pub app: Option<String>,
    /// Folder to search for a build when `app` is None.
    pub folder: String,
    pub url: Option<String>,
    pub keep: Vec<String>,
    /// simctl privacy services to grant before launch (already validated).
    pub grant: Vec<String>,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    /// Seconds (30 min).
    pub ttl: f64,
    /// Use this simulator instead of leasing one. It must be one you created.
    pub simulator: Option<String>,
    pub launch: bool,
    /// Retire a leased simulator that refuses the launch and try once more.
    pub retry_on_bad_simulator: bool,
    /// When a new boot may start.
    pub policy: AdmissionPolicy,
    /// Seconds to wait while the Mac is short of memory. 0: refuse at once.
    pub memory_wait: f64,
    /// Prefer a simulator signed in to this app environment.
    pub environment: Option<String>,
    /// The app cache, for a project folder.
    pub cache: AppCacheRequest,
    /// Who a leased simulator is shown as held by. None: the caller's
    /// process, "claude[64076]".
    pub owner: Option<String>,
}

impl Default for RunRequest {
    fn default() -> Self {
        Self {
            app: None,
            folder: std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| ".".into()),
            url: None,
            keep: Vec::new(),
            grant: Vec::new(),
            runtime: None,
            device_type: None,
            ttl: 30.0 * 60.0,
            simulator: None,
            launch: true,
            retry_on_bad_simulator: true,
            policy: AdmissionPolicy::default(),
            memory_wait: manager::default_memory_wait(),
            environment: None,
            cache: AppCacheRequest::default(),
            owner: None,
        }
    }
}

/// The `run` tool's arguments (the MCP `run` arguments without `deviceSet`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunInput {
    pub app: Option<String>,
    pub folder: Option<String>,
    pub url: Option<String>,
    pub keep: Vec<String>,
    pub grant: Vec<String>,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    /// "30m", "2h", "90s".
    pub ttl: Option<String>,
    pub simulator: Option<String>,
    pub no_launch: bool,
    pub max_pressure: Option<String>,
    pub wait_for_memory: Option<String>,
    /// Old name of `wait_for_memory`.
    pub timeout: Option<String>,
    pub cache: CacheInput,
    pub environment: Option<String>,
}

/// Builds the request, with Swift's messages for bad arguments.
pub fn run_request(a: &RunInput) -> Result<RunRequest, FiosError> {
    let mut r = RunRequest { app: a.app.clone(), url: a.url.clone(), keep: a.keep.clone(), ..Default::default() };
    if let Some(f) = &a.folder {
        r.folder = f.clone();
    }
    r.runtime = a.runtime.clone();
    r.device_type = a.device_type.clone();
    if let Some(ttl) = &a.ttl {
        r.ttl = parse_duration(ttl)
            .ok_or_else(|| FiosError::invalid(format!("ttl must look like 90s, 30m or 2h; got {ttl}.")))?;
    }
    r.simulator = a.simulator.clone();
    r.launch = !a.no_launch;
    if a.max_pressure.is_some() {
        r.policy = policy_for(a.max_pressure.as_deref())?;
    }
    if let Some(v) = memory_wait(a.wait_for_memory.as_deref(), a.timeout.as_deref())? {
        r.memory_wait = v;
    }
    r.environment = fios_lease::commands::environment_name(a.environment.as_deref());
    r.grant = privacy::validate(&a.grant)?;
    r.cache = cache_request(&a.cache)?;
    Ok(r)
}

fn seconds(from: Instant, to: Instant) -> f64 {
    tenths(to.duration_since(from).as_secs_f64())
}

/// Runs the app. Progress goes to `log` and into the output's `log`.
pub async fn run(r: &RunRequest, log: Log<'_>) -> Result<RunOutput, FiosError> {
    Box::pin(run_once(r, log)).await
}

async fn run_once(r: &RunRequest, log: Log<'_>) -> Result<RunOutput, FiosError> {
    let collected = Mutex::new(Vec::<String>::new());
    let both = |l: &str| {
        collected.lock().unwrap_or_else(|e| e.into_inner()).push(l.to_string());
        log(l);
    };
    let start = Instant::now();
    keep_names::validate(&r.keep)?;

    // A project folder (the current one, or --app <folder>) may use the app cache.
    let project: Option<String> = match &r.app {
        Some(app) => fios_cache::build::is_project_folder(app).then(|| app.clone()),
        None => Some(r.folder.clone()),
    };
    let cached = match &project {
        Some(p) => fios_cache::build::resolve(p, &r.cache, &both).await?,
        None => None,
    };
    let (app_path, app_source): (PathBuf, String) = match cached.as_ref().and_then(|c| c.app.clone().map(|a| (a, c))) {
        Some((app, c)) => (app, c.source.clone()),
        None => {
            let found = match &r.app {
                Some(app) => (fios_inspect::locate_app(app)?, "--app".to_string()),
                None => fios_cache::build::find_build(&r.folder)?,
            };
            if r.app.is_none() || project.is_some() {
                both(&format!("Using {} ({}).", found.0.display(), found.1));
            }
            found
        }
    };
    let facts = fios_inspect::inspect(&app_path)?;
    let (slim_profile, _) = profile::derive(&facts, &r.keep, false, &learned::for_app(&facts));

    let (udid, name, simulator_source);
    let mut expires: Option<String> = None;
    let mut waited = 0.0;
    let mut cloned = false;
    let mut replaced: Vec<Replacement> = Vec::new();
    let mut environment = None;
    let mut environment_matched = false;
    if let Some(selector) = &r.simulator {
        let device = simctl::resolve(selector).await?;
        // Sharing a simulator another agent holds is how runs collide.
        if let Some(l) = fios_lease::store::read_only().get(&device.udid) {
            both(&format!(
                "Warning: {} is leased by {}; installing on it can collide with that agent's work. `fast-ios lease --udid {}` waits for it instead.",
                device.name, l.owner, device.udid
            ));
        }
        fios_lease::store::note_stopped_lease(Some(&device.udid), &both);
        both(&format!("Making {} light for {}…", device.name, facts.app_name()));
        slimmer::slim(&device, &slim_profile, true, &both).await?;
        (udid, name, simulator_source) = (device.udid.clone(), device.name.clone(), "given");
    } else {
        let mut req = LeaseRequest::new(slim_profile.clone());
        req.runtime = r.runtime.clone();
        req.device_type = r.device_type.clone();
        req.ttl = r.ttl;
        req.policy = r.policy.clone();
        req.memory_wait = r.memory_wait;
        req.owner = r.owner.clone();
        req.environment = r.environment.clone();
        let lease = manager::lease(&req, &both).await.map_err(FiosError::from)?;
        environment = lease.environment.clone();
        environment_matched = lease.environment_matched;
        (udid, name, simulator_source) = (lease.udid.clone(), lease.name.clone(), "leased");
        waited = lease.waited_seconds;
        cloned = lease.cloned;
        replaced = lease.replaced.clone();
        expires = Some(date::format(&lease.expires_at));
    }
    let t_sim = Instant::now();

    both(&format!("Installing {} on {name}…", facts.app_name()));
    simctl::simctl(["install", udid.as_str(), &app_path.to_string_lossy()]).await?;
    if !r.grant.is_empty()
        && let Some(bundle) = &facts.bundle_identifier
    {
        both(&format!("Granting {} to {bundle}…", r.grant.join(", ")));
        privacy::grant(&r.grant, bundle, &udid).await?;
    }
    let t_install = Instant::now();

    let mut pid: Option<i64> = None;
    let mut launched = false;
    match (&facts.bundle_identifier, r.launch) {
        (Some(bundle), true) => {
            // `simctl launch` prints "<bundle id>: <pid>".
            let out = match simctl::simctl(["launch", udid.as_str(), bundle.as_str()]).await {
                Ok(out) => out.text(),
                Err(FiosError::CommandFailed { stderr, .. })
                    if simulator_source == "leased" && r.retry_on_bad_simulator =>
                {
                    // A leased simulator whose launchd refuses the launch is
                    // broken: retire it and run once more on another one.
                    let failure = BootFailureContext {
                        udid: udid.clone(),
                        adopted: manager::is_adopted(&udid),
                        failure: BootFailure::NotResponding(stderr.trim().to_string()),
                    };
                    let gone = manager::retire(&failure, &both).await;
                    let again = RunRequest { retry_on_bad_simulator: false, ..r.clone() };
                    let mut second = run(&again, log).await?;
                    let mut all = replaced;
                    all.push(gone);
                    all.append(&mut second.replaced);
                    second.replaced = all;
                    return Ok(second);
                }
                Err(e) => return Err(e),
            };
            pid = out.rsplit(':').next().and_then(|p| p.trim().parse::<i64>().ok());
            launched = true;
        }
        (None, true) => both("The app has no CFBundleIdentifier; installed but not launched."),
        _ => {}
    }
    if let Some(url) = &r.url {
        simctl::simctl(["openurl", udid.as_str(), url.as_str()]).await?;
    }
    let end = Instant::now();
    let log_lines = collected.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(RunOutput {
        schema_version: fios_core::SCHEMA_VERSION,
        udid,
        name,
        app: app_path.to_string_lossy().into_owned(),
        app_source,
        bundle_identifier: facts.bundle_identifier.clone(),
        profile: ProfileSummary::from(&slim_profile),
        simulator_source: simulator_source.into(),
        lease_expires_at: expires,
        launched,
        cloned,
        replaced,
        pid,
        url: r.url.clone(),
        app_cache: cached.map(|c| c.summary),
        granted: if facts.bundle_identifier.is_none() { Vec::new() } else { privacy::expand(&r.grant) },
        seconds: RunTimings {
            waited,
            simulator: seconds(start, t_sim),
            install: seconds(t_sim, t_install),
            launch: seconds(t_install, end),
            total: seconds(start, end),
        },
        log: log_lines,
        environment,
        environment_matched,
    })
}
