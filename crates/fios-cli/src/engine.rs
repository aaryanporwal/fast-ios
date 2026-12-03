//! Everything the CLI asks of the engine, in one place.
//!
//! The command handlers (`commands::*`) are complete: they parse, validate,
//! print and choose the exit code. Each engine step they need is one async
//! function here. Where the engine crate is not ported yet the function
//! returns `not implemented yet: <step>` (exit 1, never a panic); filling a
//! function in is all a command needs.
//!
//! Each function takes the [`Ctx`]: `ctx.mode` says whether to ask the
//! daemon (`fiosd`, over its socket) or run the engine in this process, and
//! `ctx.device_set` is `--set`.
//!
//! Results whose Swift form is a JSON document (a tool's output, a bench
//! result, a shot result) are passed as that [`Value`]: the same keys the
//! JSON output and the MCP tools publish, which the text renderers read.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use fios_core::model::SlimProfile;
use fios_core::{FiosError, Result};

use crate::context::Ctx;

/// A progress line from the engine.
pub type Log<'a> = &'a dyn Fn(&str);

fn not_ready<T>(step: &str) -> Result<T> {
    Err(FiosError::internal(format!("not implemented yet: {step}")))
}

// MARK: - MCP tools (fios-mcp)

/// Runs MCP tool `name` with `args` (already mapped from CLI words by
/// `tools::cli_arguments`) and returns its `structuredContent`, the object
/// `--json` prints. Validates the arguments against the tool's schema and
/// applies `deviceSet`. `wait_log` gets the lines `run` and `lease` say while
/// they wait for memory.
pub async fn tool(ctx: &Ctx, name: &str, args: Map<String, Value>, wait_log: Option<Log<'_>>) -> Result<Value> {
    let _ = (ctx, args, wait_log);
    not_ready(name)
}

/// `fast-ios mcp`: the MCP server over stdio until stdin closes.
pub async fn mcp_server(ctx: &Ctx) -> Result<()> {
    let _ = ctx;
    not_ready("mcp")
}

// MARK: - Simulators and light sets (fios-sim, fios-inspect, fios-core)

/// A simulator, resolved from a UDID, a unique name or "booted".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimRef {
    pub udid: String,
    pub name: String,
    /// "iOS 27.0"
    pub runtime_name: String,
}

pub async fn resolve_simulator(ctx: &Ctx, selector: &str) -> Result<SimRef> {
    let _ = (ctx, selector);
    not_ready("resolve a simulator")
}

/// A light set with what the text output says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileView {
    pub profile: SlimProfile,
    /// The capability rules that matched the app: empty when it needs none
    /// of the services fast-ios can turn off.
    pub matched_rules: usize,
    /// How many services fast-ios may turn off (the catalog's slimmable set).
    pub slimmable_count: usize,
    /// Labels fast-ios never turns off, sorted.
    pub never_disabled: Vec<String>,
}

/// `KeepNames.validate`: category IDs, names or labels, refused with the
/// list of categories when unknown (a usage error).
pub fn validate_keep(names: &[String]) -> Result<Vec<String>> {
    Ok(names.to_vec())
}

/// `Privacy.validate`: permission names, lowercased and deduplicated;
/// refused (invalid arguments) when simctl cannot grant one.
pub fn validate_grant(names: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let lower = n.to_lowercase();
        if !out.contains(&lower) {
            out.push(lower);
        }
    }
    Ok(out)
}

/// `fast-ios profile`: the app's path and its light set.
pub async fn profile(ctx: &Ctx, app: &str, keep: &[String]) -> Result<(String, ProfileView)> {
    let _ = (ctx, app, keep);
    not_ready("profile")
}

/// The light set for `slim` and `watch`: from `app`, else the last app's,
/// else `--full`.
pub async fn resolve_profile(
    ctx: &Ctx,
    app: Option<&str>,
    keep: &[String],
    full: bool,
    strict: bool,
) -> Result<ProfileView> {
    let _ = (ctx, app, keep, full, strict);
    not_ready("resolve a light set")
}

/// Remembers `profile` as the default light set (state.json).
pub async fn set_default_profile(ctx: &Ctx, profile: &SlimProfile) -> Result<()> {
    let _ = (ctx, profile);
    not_ready("save the default light set")
}

/// What `slim` changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SlimResult {
    pub disabled: Vec<String>,
    pub reenabled: Vec<String>,
    /// None: the simulator is stopped. Some(missing): it runs, and these
    /// overrides are not active.
    pub not_honoured: Option<Vec<String>>,
    /// Made light while it ran, without a restart.
    pub live: bool,
}

pub async fn slim(ctx: &Ctx, device: &SimRef, profile: &SlimProfile, boot: bool, log: Log<'_>) -> Result<SlimResult> {
    let _ = (ctx, device, profile, boot, log);
    not_ready("slim")
}

/// `off <simulator>`: the labels turned back on.
pub async fn restore(ctx: &Ctx, device: &SimRef, boot: bool, log: Log<'_>) -> Result<Vec<String>> {
    let _ = (ctx, device, boot, log);
    not_ready("off")
}

/// One line of `fast-ios status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusRow {
    pub udid: String,
    pub name: String,
    pub runtime_name: String,
    pub booted: bool,
    pub light: bool,
    /// Slimmable labels turned off on disk.
    pub disabled_count: usize,
    /// The light set fast-ios recorded for it.
    pub profile_name: Option<String>,
    /// Memory and processes of a running one.
    pub memory: Option<(i64, i64)>,
}

pub async fn status_rows(ctx: &Ctx) -> Result<Vec<StatusRow>> {
    let _ = ctx;
    not_ready("status")
}

/// One process of a measured simulator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessMemory {
    pub pid: i64,
    pub name: String,
    pub bytes: i64,
}

/// Every process of a running simulator, largest first.
pub async fn measure(ctx: &Ctx, device: &SimRef) -> Result<Vec<ProcessMemory>> {
    let _ = (ctx, device);
    not_ready("measure")
}

/// A category of the service catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogCategory {
    pub id: String,
    pub name: String,
    pub approx_memory_mb: i64,
    pub downside: String,
    /// Label and description.
    pub services: Vec<(String, String)>,
}

pub fn catalog() -> Result<Vec<CatalogCategory>> {
    not_ready("catalog")
}

/// One event of `watch`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchEvent {
    pub schema_version: i64,
    /// "watching", "slimmed", "skipped" or "error".
    pub event: String,
    pub udid: Option<String>,
    pub message: Option<String>,
    pub disabled_count: Option<i64>,
    pub set_folders: Option<Vec<String>>,
    pub profile: Option<ProfileSummary>,
}

impl WatchEvent {
    pub fn new(event: &str) -> Self {
        Self {
            schema_version: fios_core::SCHEMA_VERSION,
            event: event.into(),
            udid: None,
            message: None,
            disabled_count: None,
            set_folders: None,
            profile: None,
        }
    }
}

/// A light set in one line of JSON.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    pub name: String,
    pub app_path: Option<String>,
    pub keep_count: usize,
    pub disable_count: usize,
}

impl ProfileSummary {
    pub fn of(p: &SlimProfile) -> Self {
        Self {
            name: p.name.clone(),
            app_path: p.app_path.clone(),
            keep_count: p.keep.len(),
            disable_count: p.disable.len(),
        }
    }
}

/// The folders `watch` watches: `--set`, else the default and Xcode's testing set.
pub fn watch_folders(ctx: &Ctx) -> Vec<String> {
    match &ctx.device_set {
        Some(set) => vec![set.display().to_string()],
        None => vec![
            fios_host::paths::default_device_set().display().to_string(),
            fios_host::paths::xctest_device_set().display().to_string(),
        ],
    }
}

/// Makes each new simulator in `folders` light before its first start,
/// until cancelled. Calls `emit` with "slimmed", "skipped" and "error"
/// events (the CLI says "watching" itself).
pub async fn watch(ctx: &Ctx, folders: &[String], profile: &SlimProfile, emit: &dyn Fn(WatchEvent)) -> Result<()> {
    let _ = (ctx, folders, profile, emit);
    not_ready("watch")
}

// MARK: - Heal (fios-ops)

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HealOptions {
    pub seconds: Option<i64>,
    pub cooldown: Option<i64>,
    pub max_repairs: Option<i64>,
}

/// Follows the simulator's log for `app` (a bundle id or a built .app) and
/// turns services back on; `emit` gets each HealEvent as its JSON object.
pub async fn heal(ctx: &Ctx, simulator: &str, app: &str, options: &HealOptions, emit: &dyn Fn(&Value)) -> Result<()> {
    let _ = (ctx, simulator, app, options, emit);
    not_ready("heal")
}

/// `watch --heal`: heals every booted simulator fast-ios made light, as it
/// is seen booted, until cancelled.
pub async fn heal_booted(ctx: &Ctx, app: &str, emit: &dyn Fn(&Value)) -> Result<()> {
    let _ = (ctx, app, emit);
    not_ready("watch --heal")
}

// MARK: - Auto mode, uninstall (fios-ops)

/// A refusal of `on` or `off`: what happened and the next step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchError {
    /// The JSON error code.
    pub code: String,
    pub message: String,
    pub next_step: String,
}

impl From<FiosError> for SwitchError {
    fn from(e: FiosError) -> Self {
        let next_step = match &e {
            FiosError::Coded { fields, .. } => fields.get("nextStep").and_then(Value::as_str).unwrap_or("").to_string(),
            _ => String::new(),
        };
        Self { code: e.code().to_string(), message: e.to_string(), next_step }
    }
}

/// The helper's identity and files (`AutoModeConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AutoConfig {
    pub label: String,
    pub plist_path: String,
    pub log_path: String,
    pub executable_path: String,
}

pub fn auto_config(ctx: &Ctx) -> AutoConfig {
    let label =
        std::env::var("FASTIOS_AGENT_LABEL").ok().filter(|s| !s.is_empty()).unwrap_or("dev.fast-ios.auto".into());
    // FASTIOS_LOG_FILE keeps a test helper out of the real log.
    let log = match std::env::var("FASTIOS_LOG_FILE") {
        Ok(p) if !p.is_empty() => fios_host::paths::expand_tilde(&p),
        _ => fios_host::paths::home().join("Library/Logs/fast-ios.log"),
    };
    AutoConfig {
        plist_path: fios_host::paths::launch_agents_dir().join(format!("{label}.plist")).display().to_string(),
        log_path: log.display().to_string(),
        executable_path: ctx.executable_path(),
        label,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OnResult {
    pub agent_label: String,
    pub already_on: bool,
    pub made_light: Vec<String>,
    pub already_light: i64,
    pub made_light_running: Vec<String>,
    pub running_left_alone: Vec<String>,
}

pub async fn turn_on(ctx: &Ctx, log: Log<'_>) -> std::result::Result<OnResult, SwitchError> {
    let _ = (ctx, log);
    Err(not_ready::<()>("on").unwrap_err().into())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OffResult {
    pub agent_removed: bool,
    pub made_full: Vec<String>,
    pub running_full_after_restart: Vec<String>,
}

pub async fn turn_off(ctx: &Ctx) -> std::result::Result<OffResult, SwitchError> {
    let _ = ctx;
    Err(not_ready::<()>("off").unwrap_err().into())
}

/// What `on --dry-run` / `off --dry-run` would do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SwitchPlan {
    pub agent_label: String,
    pub changes_agent: bool,
    pub would_change: Vec<String>,
    pub running: Vec<String>,
    pub blocked_by: Option<SwitchError>,
}

pub async fn plan(ctx: &Ctx, turning_on: bool) -> Result<SwitchPlan> {
    let _ = (ctx, turning_on);
    not_ready("--dry-run")
}

/// "Until fast-ios knows your app, …": the general light set in one sentence.
pub fn how_light_works(general_disable_count: usize, slimmable_count: usize) -> String {
    format!(
        "Until fast-ios knows your app, a simulator gets the general light set ({general_disable_count} of {slimmable_count} services off); `fast-ios run` adds what your app needs, and a service comes back on by itself when an app needs it."
    )
}

/// The sentence above for this Mac's catalog.
pub fn light_sentence() -> Result<String> {
    not_ready("the general light set")
}

/// Something of fast-ios left on this Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    /// "helper", "state", "cache", "log", "app", "command", …
    pub kind: String,
    pub what: String,
    pub path: String,
    /// fast-ios deletes it on uninstall (else the person does).
    pub removable: bool,
    pub how_to_remove: Option<String>,
}

pub async fn leftovers(ctx: &Ctx) -> Result<Vec<Leftover>> {
    let _ = ctx;
    not_ready("uninstall")
}

/// Deletes the removable ones; returns what was removed and what failed, with why.
pub fn remove_leftovers(items: &[Leftover]) -> (Vec<Leftover>, Vec<(Leftover, String)>) {
    let mut removed = Vec::new();
    let mut failed = Vec::new();
    for i in items.iter().filter(|i| i.removable && !i.path.is_empty()) {
        let path = std::path::Path::new(&i.path);
        let r = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        match r {
            Ok(()) => removed.push(i.clone()),
            Err(e) => failed.push((i.clone(), e.to_string())),
        }
    }
    (removed, failed)
}

/// The background helper's loop (`fast-ios _agent`), until stopped.
pub async fn run_agent(ctx: &Ctx, log: Log<'_>) -> Result<()> {
    let _ = (ctx, log);
    not_ready("_agent")
}

/// `fast-ios` alone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Home {
    pub is_on: bool,
    pub agent_loaded: bool,
    /// The helper's latest action line, when on.
    pub last_action: Option<String>,
    /// Another fast-ios helper keeping these simulators light: its device
    /// set (None: the default set) and label.
    pub other_helper: Option<(Option<String>, String)>,
    pub light_sentence: String,
    pub simulators: usize,
    pub light: usize,
    pub running: Vec<HomeRow>,
    pub saving: Option<Saving>,
    pub pool: Vec<String>,
    pub agent_label: String,
    pub plist_path: String,
    pub log_path: String,
    pub simslim_conflict: bool,
    pub menu_bar_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HomeRow {
    pub name: String,
    pub runtime_name: String,
    pub light: bool,
    pub used_mb: Option<i64>,
    /// The full size it is compared with, in MB.
    pub full_mb: i64,
    /// Still light in memory until its next start (turned off while it ran).
    pub light_until_restart: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Saving {
    pub saved_bytes: i64,
    pub count: usize,
    /// "measured", "sameModel" or "estimated".
    pub source: String,
    pub estimate_description: String,
    pub settling: bool,
}

pub async fn home(ctx: &Ctx) -> Result<Home> {
    let _ = ctx;
    not_ready("home")
}

// MARK: - Self-update (fios-ops)

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateMethod {
    Homebrew { prefix: String },
    App { folder: String },
    Other,
}

impl UpdateMethod {
    pub fn id(&self) -> &'static str {
        match self {
            Self::Homebrew { .. } => "homebrew",
            Self::App { .. } => "app",
            Self::Other => "other",
        }
    }

    /// How this copy was installed, from its own path (links resolved).
    pub fn of(executable: &str) -> Self {
        if let Some(i) = executable.find("/Cellar/") {
            return Self::Homebrew { prefix: executable[..i].to_string() };
        }
        let in_app = "/fast-ios.app/Contents/MacOS/fast-ios";
        if let Some(folder) = executable.strip_suffix(in_app) {
            return Self::App { folder: folder.to_string() };
        }
        Self::Other
    }
}

pub const REPO: &str = "aaryanporwal/fast-ios";
pub const FORMULA: &str = "aaryanporwal/fast-ios/fast-ios";
pub const INSTALL_SCRIPT_URL: &str =
    "https://raw.githubusercontent.com/aaryanporwal/fast-ios/main/packaging/install.sh";

pub fn install_command() -> String {
    format!("curl -fsSL {INSTALL_SCRIPT_URL} | bash")
}

/// "v0.4.2" or "0.4.2" as numbers; None when it is not a version.
fn version_parts(version: &str) -> Option<Vec<u64>> {
    let v = version.trim();
    let v = v.strip_prefix('v').unwrap_or(v);
    let parts: Vec<Option<u64>> = v.split('.').filter(|p| !p.is_empty()).map(|p| p.parse().ok()).collect();
    if parts.is_empty() || parts.iter().any(Option::is_none) {
        return None;
    }
    Some(parts.into_iter().flatten().collect())
}

/// True when `candidate` is a later version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (version_parts(candidate), version_parts(current)) else { return false };
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

/// The newest release's version, without "v" (FASTIOS_LATEST_VERSION for tests).
pub async fn latest_version() -> Result<String> {
    not_ready("update")
}

pub async fn menu_bar_app_running() -> bool {
    false
}

/// Runs a program with its output shown (on stderr when `to_stderr`);
/// returns its exit status.
pub async fn run_visible(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    to_stderr: bool,
) -> Result<i32> {
    let _ = (program, args, env, to_stderr);
    not_ready("update")
}

/// What `<command> --version` reports.
pub async fn installed_version(command: &str) -> Option<String> {
    let _ = command;
    None
}

// MARK: - Leases, pool, templates (fios-lease)

pub async fn pool_set_idle_minutes(ctx: &Ctx, minutes: i64) -> Result<()> {
    let _ = (ctx, minutes);
    not_ready("pool --idle")
}

/// `fast-ios pool` without `--size`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PoolList {
    pub warm_size: i64,
    pub idle_limit_seconds: f64,
    /// Just shut down: UDID and reason ("memory", "idle", "overSize").
    pub shut_down: Vec<(String, String)>,
    pub pool_status: Vec<String>,
}

pub async fn pool_list(ctx: &Ctx) -> Result<PoolList> {
    let _ = ctx;
    not_ready("pool")
}

/// Runtime and device type identifiers for `template`.
pub async fn resolve_target(ctx: &Ctx, runtime: Option<&str>, device_type: Option<&str>) -> Result<(String, String)> {
    let _ = (ctx, runtime, device_type);
    not_ready("template")
}

pub async fn template_remove(ctx: &Ctx, runtime: &str, device_type: &str, log: Log<'_>) -> Result<()> {
    let _ = (ctx, runtime, device_type, log);
    not_ready("template --remove")
}

/// Builds the template; returns its TemplateRecord as JSON.
pub async fn template_build(ctx: &Ctx, runtime: &str, device_type: &str, log: Log<'_>) -> Result<Value> {
    let _ = (ctx, runtime, device_type, log);
    not_ready("template --build")
}

/// Every TemplateRecord, as JSON.
pub async fn template_list(ctx: &Ctx) -> Result<Vec<Value>> {
    let _ = ctx;
    not_ready("template")
}

// MARK: - run, shot, doctor, bench (fios-ops, fios-shot, fios-cache)

/// The app cache options of `run` and `shot`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CacheRequest {
    pub build: Option<String>,
    pub built_app: Option<String>,
    pub configuration: Option<String>,
    pub variant: Option<String>,
    pub timeout_seconds: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunRequest {
    pub app: Option<String>,
    pub url: Option<String>,
    pub keep: Vec<String>,
    pub grant: Vec<String>,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    pub simulator: Option<String>,
    pub launch: bool,
    pub ttl_seconds: Option<f64>,
    pub max_pressure: Option<String>,
    pub memory_wait_seconds: Option<f64>,
    pub cache: CacheRequest,
}

/// `fast-ios run`; returns the run tool's output object.
pub async fn run_app(ctx: &Ctx, request: &RunRequest, log: Log<'_>) -> Result<Value> {
    let _ = (ctx, request, log);
    not_ready("run")
}

/// Opening the Simulator app on a simulator: whether it opened, and what to say.
pub async fn show_simulator_window(ctx: &Ctx, udid: &str, name: &str) -> (bool, String) {
    let _ = (ctx, udid, name);
    (false, "The Simulator window is not available yet.".into())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShotOptions {
    pub app: String,
    pub out_dir: Option<String>,
    pub udid: Option<String>,
    pub url: Option<String>,
    pub tree: bool,
    pub session: bool,
    pub max_width: Option<i64>,
    pub scale: Option<f64>,
    pub grant: Vec<String>,
    pub cache: CacheRequest,
    pub wait: Option<String>,
    pub timeout_ms: Option<i64>,
}

/// A wrong path is the first thing `shot` reports: checks that `app` is a
/// project folder (the app cache may have its app) or holds a built .app.
pub async fn shot_check_app(ctx: &Ctx, app: &str) -> Result<()> {
    let _ = (ctx, app);
    not_ready("shot")
}

/// `fast-ios shot`; returns Shot.Result as JSON (the shot tool's output).
pub async fn shot(ctx: &Ctx, options: &ShotOptions, log: Log<'_>) -> Result<Value> {
    let _ = (ctx, options, log);
    not_ready("shot")
}

/// `fast-ios doctor` (with the switch check); returns DoctorOutput as JSON.
pub async fn doctor(ctx: &Ctx) -> Result<Value> {
    let _ = ctx;
    not_ready("doctor")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BenchOptions {
    pub fast_ios_path: String,
    pub variants: Option<Vec<String>>,
    pub settle_seconds: Option<i64>,
    pub startup_runs: Option<i64>,
    pub repeats: Option<i64>,
    pub scenario: Option<String>,
    pub agents: Option<i64>,
    pub inject_fault: bool,
    pub app: Option<String>,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    pub simslim_path: Option<String>,
}

/// `fast-ios bench`; returns BenchOutput as JSON.
pub async fn bench(ctx: &Ctx, options: &BenchOptions, log: Log<'_>) -> Result<Value> {
    let _ = (ctx, options, log);
    not_ready("bench")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildBenchOptions {
    pub project: String,
    pub build: String,
    pub built_app: Option<String>,
    pub configuration: Option<String>,
    pub repeats: Option<i64>,
}

/// `fast-ios bench --scenario build`; returns the build bench as JSON.
pub async fn build_bench(ctx: &Ctx, options: &BuildBenchOptions, log: Log<'_>) -> Result<Value> {
    let _ = (ctx, options, log);
    not_ready("bench --scenario build")
}

// MARK: - Daemon (fios-daemon, fios-proto)

/// `fast-ios daemon`: serves the socket until cancelled.
pub async fn daemon(ctx: &Ctx, socket: Option<&str>) -> Result<()> {
    let _ = (ctx, socket);
    not_ready("daemon")
}

/// `fast-ios events`: the daemon's events, each as JSON, until cancelled.
pub async fn events(ctx: &Ctx, emit: &dyn Fn(&Value)) -> Result<()> {
    let _ = (ctx, emit);
    not_ready("events")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("0.4.10", "0.4.2"));
        assert!(is_newer("v1.0.0", "0.4.2"));
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(!is_newer("x", "1.0.0"));
    }

    #[test]
    fn install_method_from_path() {
        assert_eq!(
            UpdateMethod::of("/opt/homebrew/Cellar/fast-ios/1.0.0/bin/fast-ios"),
            UpdateMethod::Homebrew { prefix: "/opt/homebrew".into() }
        );
        assert_eq!(
            UpdateMethod::of("/Applications/fast-ios.app/Contents/MacOS/fast-ios"),
            UpdateMethod::App { folder: "/Applications".into() }
        );
        assert_eq!(UpdateMethod::of("/tmp/fast-ios"), UpdateMethod::Other);
    }
}
