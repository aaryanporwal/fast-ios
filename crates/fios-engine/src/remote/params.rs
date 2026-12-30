//! MCP tool arguments to daemon requests.
//!
//! Each function checks the arguments with the same engine functions
//! direct mode calls (`lease_request`, `run_request`, `shot::options`,
//! `pool`'s checks), so a bad argument fails here with direct mode's code
//! and message, in the same order, before anything reaches the daemon.
//! Then it turns duration strings into whole seconds (the protocol never
//! carries "30m") and relative paths into absolute ones (the daemon does
//! not share this process's current folder).

use std::path::Path;

use fios_cache::CacheInput;
use fios_core::FiosError;
use fios_core::units::parse_duration;
use fios_lease::commands::{LeaseInput, lease_request, memory_wait, policy_for};
use fios_mcp::args::*;
use fios_proto::request::*;

type Result<T> = std::result::Result<T, FiosError>;

/// Whole seconds, rounded up; nothing below zero.
pub(crate) fn whole_seconds(s: f64) -> u64 {
    if s.is_finite() && s > 0.0 { s.ceil() as u64 } else { 0 }
}

fn non_negative(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn small(v: i64) -> u32 {
    u32::try_from(v.max(0)).unwrap_or(u32::MAX)
}

/// The current folder, as the daemon should see it.
pub(crate) fn current_folder() -> Option<String> {
    std::env::current_dir().ok().map(|d| d.display().to_string())
}

/// `path` against the current folder when it is relative. Absolute paths,
/// `~` paths and the empty string stay as they are.
pub(crate) fn absolute(path: &str) -> String {
    if path.is_empty() || path.starts_with('~') || Path::new(path).is_absolute() {
        return path.to_string();
    }
    match std::env::current_dir() {
        Ok(dir) => fios_host::paths::standardize(&dir.join(path)).display().to_string(),
        Err(_) => path.to_string(),
    }
}

/// A bundle id or a .app path (heal's `app`): only a path is made absolute.
pub(crate) fn app_or_bundle_id(app: &str) -> String {
    let path_like = app.contains('/') || app.ends_with(".app") || app == "." || app == "..";
    if path_like { absolute(app) } else { app.to_string() }
}

fn cache_input(c: &CacheArgs) -> CacheInput {
    CacheInput {
        build: c.build.clone(),
        built_app: c.built_app.clone(),
        configuration: c.configuration.clone(),
        variant: c.variant.clone(),
        build_timeout: c.build_timeout.clone(),
    }
}

/// Already checked by `cache_request` (through `run_request` or
/// `shot::options`).
fn cache_params(c: &CacheArgs) -> AppCacheParams {
    AppCacheParams {
        build: c.build.clone(),
        built_app: c.built_app.clone(),
        configuration: c.configuration.clone(),
        variant: c.variant.clone(),
        build_timeout_seconds: c.build_timeout.as_deref().and_then(parse_duration).map(whole_seconds),
    }
}

pub(crate) fn status(device_set: Option<String>) -> Request {
    Request::Status(StatusParams { device_set, refresh: false })
}

pub(crate) fn slim(a: SlimArgs, device_set: Option<String>) -> Request {
    Request::Slim(SlimParams {
        simulator: a.simulator,
        app: a.app.as_deref().map(absolute),
        full: a.full,
        strict: a.strict,
        boot: a.boot,
        keep: a.keep,
        restart: false,
        device_set,
    })
}

pub(crate) fn off(a: OffArgs, device_set: Option<String>) -> Request {
    Request::Off(OffParams { simulator: a.simulator, boot: a.boot, device_set })
}

pub(crate) fn measure(a: MeasureArgs, device_set: Option<String>) -> Request {
    Request::Measure(MeasureParams { simulator: Some(a.simulator), detailed: false, device_set })
}

/// A lease without `pid` is bound to this connection: it ends when the MCP
/// server (or the HTTP session) does. With `pid`, it ends with that process.
pub(crate) fn lease(a: LeaseArgs, device_set: Option<String>) -> Result<Request> {
    let app = a.app.as_deref().map(absolute);
    let input = LeaseInput {
        app: app.clone(),
        keep: a.keep.clone(),
        full: a.full,
        runtime: a.runtime.clone(),
        device_type: a.device_type.clone(),
        ttl: a.ttl.clone(),
        owner: a.owner.clone(),
        pid: a.pid,
        wait_for_memory: a.wait_for_memory.clone(),
        timeout: a.timeout.clone(),
        need_mb: a.need_mb,
        reserve_mb: a.reserve_mb,
        max_pressure: a.max_pressure.clone(),
        allow_existing: a.allow_existing,
        udid: a.udid.clone(),
        environment: a.environment.clone(),
    };
    let checked = lease_request(&input)?;
    let wait = memory_wait(a.wait_for_memory.as_deref(), a.timeout.as_deref())?;
    let bind = match a.pid {
        Some(pid) => LeaseBind::Process { pid: i32::try_from(pid).unwrap_or(i32::MAX), start_time: None },
        None => LeaseBind::Connection,
    };
    Ok(Request::LeaseAcquire(LeaseAcquireParams {
        app,
        full: a.full,
        keep: a.keep,
        runtime: a.runtime,
        device_type: a.device_type,
        ttl_seconds: a.ttl.is_some().then(|| whole_seconds(checked.ttl)),
        owner: a.owner,
        bind,
        wait_seconds: wait.map(whole_seconds),
        need_mb: a.need_mb,
        reserve_mb: a.reserve_mb,
        max_pressure: a.max_pressure,
        allow_existing: a.allow_existing,
        udid: a.udid,
        environment: a.environment,
        device_set,
    }))
}

pub(crate) fn release(a: ReleaseArgs, device_set: Option<String>) -> Request {
    Request::LeaseRelease(LeaseReleaseParams { udid: a.udid, shutdown: a.shutdown, device_set })
}

pub(crate) fn leases(device_set: Option<String>) -> Request {
    Request::Leases(DeviceSetParams { device_set })
}

pub(crate) fn heal(a: HealArgs, device_set: Option<String>) -> Result<Request> {
    if !(1..=1800).contains(&a.seconds) {
        return Err(FiosError::invalid("seconds must be 1 to 1800."));
    }
    Ok(Request::Heal(HealParams {
        simulator: a.simulator,
        app: Some(app_or_bundle_id(&a.app)),
        seconds: Some(non_negative(a.seconds)),
        cooldown_seconds: a.cooldown.map(non_negative),
        max_repairs: a.max_repairs.map(small),
        device_set,
    }))
}

pub(crate) fn repairs(a: RepairsArgs) -> Request {
    Request::Repairs(RepairsParams { udid: a.udid, app: a.bundle_id, limit: a.limit.map(small) })
}

pub(crate) fn shot(a: ShotArgs, device_set: Option<String>) -> Result<Request> {
    let app = absolute(&a.app);
    let out = a.out.as_deref().map(absolute);
    let input = fios_shot::shot::ShotInput {
        app: app.clone(),
        udid: a.udid.clone(),
        url: a.url.clone(),
        wait: a.wait.clone(),
        timeout: a.timeout,
        out: out.clone(),
        no_tree: a.no_tree,
        no_session: a.no_session,
        max_width: a.max_width,
        scale: a.scale,
        grant: a.grant.clone(),
        cache: cache_input(&a.cache),
        tree_diff: false,
        no_relaunch: a.no_relaunch,
        tap: a.tap.clone(),
        steps: a.steps.clone(),
        fresh: a.fresh,
        clean_status_bar: a.clean_status_bar,
        jpeg: a.jpeg,
        frame: a.frame,
    };
    fios_shot::shot::options(&input)?;
    // A number is the settle timeout; anything else is text to wait for.
    let (settle_seconds, wait_for) = match a.wait.as_deref() {
        None => (None, None),
        Some(w) => match fios_shot::output::parse_wait(w).text {
            Some(text) => (None, Some(text)),
            None => (w.parse::<f64>().ok(), None),
        },
    };
    Ok(Request::Shot(ShotParams {
        app: Some(app),
        udid: a.udid,
        url: a.url,
        out,
        no_tree: a.no_tree,
        settle_seconds,
        wait_for,
        timeout_seconds: a.timeout,
        no_session: a.no_session,
        max_width: a.max_width,
        scale: a.scale,
        grant: a.grant,
        no_relaunch: a.no_relaunch,
        tap: a.tap,
        steps: a.steps,
        fresh: a.fresh,
        clean_status_bar: a.clean_status_bar,
        jpeg: a.jpeg,
        frame: a.frame,
        device_set,
        cache: cache_params(&a.cache),
    }))
}

/// `run` binds the lease it takes to this connection, like `lease`.
pub(crate) fn run(a: RunArgs, device_set: Option<String>) -> Result<Request> {
    let app = a.app.as_deref().map(absolute);
    let folder = match a.folder.as_deref() {
        Some(f) => Some(absolute(f)),
        None if app.is_none() => current_folder(),
        None => None,
    };
    let input = fios_ops::run::RunInput {
        app: app.clone(),
        folder: folder.clone(),
        url: a.url.clone(),
        keep: a.keep.clone(),
        grant: a.grant.clone(),
        runtime: a.runtime.clone(),
        device_type: a.device_type.clone(),
        ttl: a.ttl.clone(),
        simulator: a.simulator.clone(),
        no_launch: a.no_launch,
        max_pressure: a.max_pressure.clone(),
        wait_for_memory: a.wait_for_memory.clone(),
        timeout: a.timeout.clone(),
        cache: cache_input(&a.cache),
        environment: a.environment.clone(),
    };
    fios_ops::run::run_request(&input)?;
    let wait = memory_wait(a.wait_for_memory.as_deref(), a.timeout.as_deref())?;
    Ok(Request::Run(RunParams {
        app,
        folder,
        url: a.url,
        simulator: a.simulator,
        runtime: a.runtime,
        device_type: a.device_type,
        ttl_seconds: a.ttl.as_deref().and_then(parse_duration).map(whole_seconds),
        owner: None,
        bind: LeaseBind::Connection,
        no_launch: a.no_launch,
        grant: a.grant,
        keep: a.keep,
        max_pressure: a.max_pressure,
        wait_seconds: wait.map(whole_seconds),
        environment: a.environment,
        device_set,
        cache: cache_params(&a.cache),
    }))
}

/// `pool` with its size: direct mode's checks in direct mode's order.
pub(crate) fn pool(a: PoolArgs, device_set: Option<String>) -> Result<Request> {
    if !(0..=8).contains(&a.size) {
        return Err(FiosError::invalid("size must be 0 to 8."));
    }
    let app = a.app.as_deref().map(absolute);
    fios_sim::commands::resolve_profile(app.as_deref(), &[], a.full, false)?;
    policy_for(a.max_pressure.as_deref())?;
    let wait_seconds = match &a.timeout {
        None => None,
        Some(t) => Some(whole_seconds(
            parse_duration(t)
                .ok_or_else(|| FiosError::invalid(format!("timeout must look like 60s or 5m; got {t}.")))?,
        )),
    };
    let idle_minutes = match &a.idle {
        None => None,
        Some(s) => match parse_duration(s) {
            Some(v) if v >= 60.0 => Some(u32::try_from((v / 60.0) as i64).unwrap_or(u32::MAX)),
            _ => return Err(FiosError::invalid(format!("idle must be at least 1m, such as 30m or 2h; got {s}."))),
        },
    };
    Ok(Request::PoolSet(PoolSetParams {
        size: Some(small(a.size)),
        idle_minutes,
        app,
        full: a.full,
        runtime: a.runtime,
        device_type: a.device_type,
        max_pressure: a.max_pressure,
        wait_seconds,
        device_set,
    }))
}
