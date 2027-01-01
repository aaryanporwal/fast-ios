//! Everything the CLI asks of the engine, in one place.
//!
//! The command handlers (`commands::*`) are complete: they parse, validate,
//! print and choose the exit code. Each engine step they need is one async
//! function here, over the engine crates (fios-sim, fios-lease, fios-cache,
//! fios-shot, fios-ops). MCP tools run through fios-engine's
//! `DirectBackend`; `daemon` serves fios-engine's `FiosEngine`; `events`
//! subscribes to a running daemon.
//!
//! Each function takes the [`Ctx`]: `ctx.device_set` is `--set`, applied to
//! every simctl call inside with fios-sim's task-local device set (no
//! process-wide state), and `ctx.mode` says whether to ask the daemon or run
//! the engine in this process (this module runs it in this process).
//!
//! Results whose Swift form is a JSON document (a tool's output, a bench
//! result, a shot result) are passed as that [`Value`]: the same keys the
//! JSON output and the MCP tools publish, which the text renderers read.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};

use fios_core::model::{SimDevice, SlimProfile};
use fios_core::savings::BaselineSource;
use fios_core::{FiosError, Result, catalog, keep_names, never_disable, privacy};
use fios_ops::auto_mode::{self, AutoModeConfig, AutoModeError, HelperEvent, SystemLaunchctl};
use fios_ops::heal_store::HealEvent;
use fios_ops::healer;
use fios_sim::leftovers::{self as sim_leftovers, LeftoverKind};
use fios_sim::{disabled_store, learned, light_state, measure, savings, simctl, slimmer, state_store};

use crate::context::Ctx;

/// A progress line from the engine.
pub type Log<'a> = fios_sim::Log<'a>;

/// Where streamed JSON events go (`heal`, `watch --heal`).
pub type Emit<'a> = &'a (dyn Fn(&Value) + Send + Sync);

/// Runs `fut` on the command's device set (`--set`).
pub(crate) async fn scoped<F: Future>(ctx: &Ctx, fut: F) -> F::Output {
    simctl::with_device_set_override(ctx.device_set_str(), fut).await
}

/// An engine struct as its JSON document.
fn value<T: serde::Serialize>(v: &T) -> Result<Value> {
    fios_core::json::to_value(v).map_err(|e| FiosError::internal(e.to_string()))
}

// MARK: - MCP tools (fios-mcp)

/// Runs MCP tool `name` with `args` (already mapped from CLI words by
/// `tools::cli_arguments`) and returns its `structuredContent`, the object
/// `--json` prints. Validates the arguments against the tool's schema and
/// applies `deviceSet`. `wait_log` gets the lines `run` and `lease` say while
/// they wait for memory.
pub async fn tool(ctx: &Ctx, name: &str, args: Map<String, Value>, wait_log: Option<Log<'_>>) -> Result<Value> {
    use fios_engine::remote::{self, Mode};
    use fios_mcp::backend::{Phase, Progress, ToolContext};

    let set = ctx.device_set_str();
    // Only the memory and queue waits are printed, as Swift's `--json` did.
    // The engine wants a 'static logger, so lines come back over a channel.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mode = remote::connect(&fios_daemon::client::ClientOptions::cli(), set.clone()).await?;
    let work = async {
        match mode {
            Mode::Daemon(backend) => {
                let backend = Arc::try_unwrap(backend)
                    .map_err(|_| FiosError::internal("the daemon connection is shared"))?
                    .one_shot();
                let tx = tx.clone();
                let progress = Progress::new(move |u| {
                    if let Some(line) = u.message.filter(|m| fios_engine::direct::phase_of(m) == Some(Phase::Waiting)) {
                        let _ = tx.send(line);
                    }
                });
                let cx = ToolContext::new().with_device_set(set).with_progress(progress);
                fios_mcp::tools::dispatch(&backend, name, &args, cx).await
            }
            Mode::Direct(backend, _) => {
                let tx = tx.clone();
                let shared: fios_lease::manager::SharedLog = Arc::new(move |line: &str| {
                    let _ = tx.send(line.to_string());
                });
                let cx = ToolContext::new().with_device_set(set);
                fios_lease::manager::with_wait_log(shared, fios_mcp::tools::dispatch(&*backend, name, &args, cx)).await
            }
        }
    };
    tokio::pin!(work);
    loop {
        tokio::select! {
            Some(line) = rx.recv() => if let Some(log) = wait_log { log(&line) },
            out = &mut work => {
                while let Ok(line) = rx.try_recv() {
                    if let Some(log) = wait_log {
                        log(&line);
                    }
                }
                return out;
            }
        }
    }
}

/// `fast-ios mcp`: the MCP server over stdio until stdin closes.
pub async fn mcp_server(ctx: &Ctx) -> Result<()> {
    fios_engine::remote::serve_stdio(ctx.device_set_str()).await
}

// MARK: - Simulators and light sets (fios-sim, fios-inspect, fios-core)

/// A simulator, resolved from a UDID, a unique name or "booted".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SimRef {
    pub udid: String,
    pub name: String,
    /// "iOS 27.0"
    pub runtime_name: String,
    /// "Booted", "Shutdown", …
    pub state: String,
    pub runtime_identifier: String,
    pub device_type_identifier: Option<String>,
}

impl SimRef {
    pub fn of(d: &SimDevice) -> Self {
        Self {
            udid: d.udid.clone(),
            name: d.name.clone(),
            runtime_name: d.runtime_name(),
            state: d.state.clone(),
            runtime_identifier: d.runtime_identifier.clone(),
            device_type_identifier: d.device_type_identifier.clone(),
        }
    }

    /// The simulator as simctl listed it.
    pub fn device(&self) -> SimDevice {
        SimDevice {
            udid: self.udid.clone(),
            name: self.name.clone(),
            state: self.state.clone(),
            is_available: true,
            runtime_identifier: self.runtime_identifier.clone(),
            device_type_identifier: self.device_type_identifier.clone(),
        }
    }
}

pub async fn resolve_simulator(ctx: &Ctx, selector: &str) -> Result<SimRef> {
    scoped(ctx, simctl::resolve(selector)).await.map(|d| SimRef::of(&d))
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

impl ProfileView {
    fn new(profile: SlimProfile, matched_rules: usize) -> Self {
        Self {
            profile,
            matched_rules,
            slimmable_count: catalog::slimmable().len(),
            never_disabled: never_disable::labels().keys().cloned().collect(),
        }
    }
}

/// `KeepNames.validate`: category IDs, names or labels, refused with the
/// list of categories when unknown (a usage error).
pub fn validate_keep(names: &[String]) -> Result<Vec<String>> {
    keep_names::validate(names)?;
    Ok(names.to_vec())
}

/// `Privacy.validate`: permission names, lowercased and deduplicated;
/// refused (invalid arguments) when simctl cannot grant one.
pub fn validate_grant(names: &[String]) -> Result<Vec<String>> {
    privacy::validate(names)
}

/// `fast-ios profile`: the app's path and its light set.
pub async fn profile(ctx: &Ctx, app: &str, keep: &[String]) -> Result<(String, ProfileView)> {
    let _ = ctx;
    keep_names::validate(keep)?;
    let facts = fios_inspect::inspect(&fios_inspect::locate_app(app)?)?;
    let (profile, matches) = fios_core::profile::derive(&facts, keep, false, &learned::for_app(&facts));
    Ok((facts.app_path.clone(), ProfileView::new(profile, matches.len())))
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
    let _ = ctx;
    let (profile, matches) = fios_sim::commands::resolve_profile(app, keep, full, strict)?;
    Ok(ProfileView::new(profile, matches.len()))
}

/// Remembers `profile` as the default light set (state.json).
pub async fn set_default_profile(ctx: &Ctx, profile: &SlimProfile) -> Result<()> {
    let _ = ctx;
    let saved = profile.clone();
    state_store::update(move |s| s.default_profile = Some(saved))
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
    let r = scoped(ctx, slimmer::slim(&device.device(), profile, boot, log)).await?;
    Ok(SlimResult {
        disabled: r.change.disabled,
        reenabled: r.change.reenabled,
        not_honoured: r.not_honoured,
        live: r.live,
    })
}

/// `off <simulator>`: the labels turned back on.
pub async fn restore(ctx: &Ctx, device: &SimRef, boot: bool, log: Log<'_>) -> Result<Vec<String>> {
    let r = scoped(ctx, slimmer::restore(&device.device(), boot, log)).await?;
    Ok(r.change.reenabled)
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
    /// Who holds it and for how long, or how long it has been free.
    pub holder: String,
}

pub async fn status_rows(ctx: &Ctx) -> Result<Vec<StatusRow>> {
    scoped(ctx, async {
        let devices: Vec<SimDevice> = simctl::list_devices().await?.into_iter().filter(|d| d.is_available).collect();
        let state = state_store::load();
        let booted: Vec<String> = devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
        let mem = measure::many(&booted).await;
        let (holders, _) = fios_lease::status::snapshot();
        let mut rows = Vec::with_capacity(devices.len());
        for d in &devices {
            let off = disabled_store::disabled_labels(&d.udid).iter().filter(|l| catalog::is_slimmable(l)).count();
            rows.push(StatusRow {
                udid: d.udid.clone(),
                name: d.name.clone(),
                runtime_name: d.runtime_name(),
                booted: d.is_booted(),
                light: light_state::is_light(d, true).await,
                disabled_count: off,
                profile_name: state.devices.get(&d.udid).map(|r| r.profile_name.clone()),
                memory: mem.get(&d.udid).map(|m| (m.bytes, m.processes as i64)),
                holder: holders.get(&d.udid).cloned().unwrap_or_default(),
            });
        }
        Ok(rows)
    })
    .await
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
    let procs = scoped(ctx, measure::detailed(&device.udid)).await?;
    Ok(procs.into_iter().map(|p| ProcessMemory { pid: i64::from(p.pid), name: p.name, bytes: p.bytes }).collect())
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
    Ok(catalog::categories()
        .iter()
        .map(|c| CatalogCategory {
            id: c.id.clone(),
            name: c.name.clone(),
            approx_memory_mb: c.approx_memory_mb,
            downside: c.downside.clone(),
            services: c.labels.iter().map(|l| (l.clone(), catalog::description(l).to_string())).collect(),
        })
        .collect())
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

/// What `watch` does with one new simulator: light before its first start
/// when it is still shut down, else nothing (it is already starting).
pub fn watch_new_device(udid: &str, is_shutdown: bool, profile: &SlimProfile) -> WatchEvent {
    if !is_shutdown {
        let mut e = WatchEvent::new("skipped");
        e.udid = Some(udid.into());
        e.message = Some(format!("already starting; make it light with `fast-ios slim {udid}`"));
        return e;
    }
    let applied = disabled_store::apply(udid, &profile.disable_set())
        .and_then(|change| state_store::record(udid, profile).map(|()| change));
    match applied {
        Ok(change) => {
            let mut e = WatchEvent::new("slimmed");
            e.udid = Some(udid.into());
            e.disabled_count = Some(change.disabled.len() as i64);
            e
        }
        Err(err) => {
            let mut e = WatchEvent::new("error");
            e.udid = Some(udid.into());
            e.message = Some(err.to_string());
            e
        }
    }
}

/// Makes each new simulator in `folders` light before its first start,
/// until cancelled. Calls `emit` with "slimmed", "skipped" and "error"
/// events (the CLI says "watching" itself).
pub async fn watch(ctx: &Ctx, folders: &[String], profile: &SlimProfile, emit: &dyn Fn(WatchEvent)) -> Result<()> {
    let watcher = fios_ops::watcher::DeviceSetWatcher::new(folders.iter().map(PathBuf::from).collect());
    scoped(
        ctx,
        watcher.run(|device| {
            emit(watch_new_device(&device.udid, device.is_shutdown, profile));
            async {}
        }),
    )
    .await
}

// MARK: - Heal (fios-ops)

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HealOptions {
    pub seconds: Option<i64>,
    pub cooldown: Option<i64>,
    pub max_repairs: Option<i64>,
}

impl HealOptions {
    /// The healer's options: `--seconds` bounds the run (else until
    /// cancelled), the rest replace the defaults.
    pub fn engine(&self) -> healer::HealOptions {
        let secs = |n: i64| Duration::from_secs(n.max(0) as u64);
        let mut o = healer::HealOptions { duration: self.seconds.map(secs), ..Default::default() };
        if let Some(c) = self.cooldown {
            o.cooldown = secs(c);
        }
        if let Some(m) = self.max_repairs {
            o.max_repairs = m.max(0) as usize;
        }
        o
    }
}

fn emit_heal(emit: Emit<'_>, e: &HealEvent) {
    if let Ok(v) = fios_core::json::to_value(e) {
        emit(&v);
    }
}

/// Follows the simulator's log for `app` (a bundle id or a built .app) and
/// turns services back on; `emit` gets each HealEvent as its JSON object.
pub async fn heal(ctx: &Ctx, simulator: &str, app: &str, options: &HealOptions, emit: Emit<'_>) -> Result<()> {
    scoped(ctx, async {
        let device = simctl::resolve(simulator).await?;
        let (bundle_id, executable) = healer::app_identity(app, &device.udid).await?;
        healer::run(&device, &bundle_id, &executable, &options.engine(), &|e: HealEvent| emit_heal(emit, &e)).await
    })
    .await
}

/// `watch --heal`: heals every booted simulator fast-ios made light, as it
/// is seen booted, until cancelled.
pub async fn heal_booted(ctx: &Ctx, app: &str, emit: Emit<'_>) -> Result<()> {
    // The healers run as tasks, so their events come back over a channel.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<HealEvent>();
    let sink: Arc<dyn Fn(HealEvent) + Send + Sync> = Arc::new(move |e| {
        let _ = tx.send(e);
    });
    let healing = scoped(ctx, healer::heal_booted_simulators(app, sink));
    let printing = async {
        while let Some(e) = rx.recv().await {
            emit_heal(emit, &e);
        }
    };
    tokio::join!(healing, printing);
    Ok(())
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

impl From<AutoModeError> for SwitchError {
    fn from(e: AutoModeError) -> Self {
        Self { code: e.kind.as_str().to_string(), message: e.message, next_step: e.next_step }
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

/// The switch config of this CLI (`cliAutoConfig`): this program's own
/// path, `FASTIOS_AGENT_LABEL` / `FASTIOS_LOG_FILE` / `FASTIOS_STATE_DIR`,
/// and `--set`.
fn switch_config(ctx: &Ctx) -> AutoModeConfig {
    let mut c = AutoModeConfig::from_environment(ctx.executable_path());
    c.device_set = ctx.device_set_str();
    c
}

pub fn auto_config(ctx: &Ctx) -> AutoConfig {
    let c = switch_config(ctx);
    AutoConfig {
        plist_path: c.plist_path().display().to_string(),
        log_path: c.log_file.display().to_string(),
        executable_path: c.executable_path,
        label: c.label,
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
    let config = switch_config(ctx);
    let r = scoped(ctx, auto_mode::turn_on(&config, &SystemLaunchctl, true, log)).await?;
    Ok(OnResult {
        agent_label: r.agent_label,
        already_on: r.already_on,
        made_light: r.made_light,
        already_light: r.already_light as i64,
        made_light_running: r.made_light_running,
        running_left_alone: r.running_left_alone,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OffResult {
    pub agent_removed: bool,
    pub made_full: Vec<String>,
    pub running_full_after_restart: Vec<String>,
}

pub async fn turn_off(ctx: &Ctx) -> std::result::Result<OffResult, SwitchError> {
    let config = switch_config(ctx);
    let r = scoped(ctx, auto_mode::turn_off(&config, &SystemLaunchctl, true)).await?;
    Ok(OffResult {
        agent_removed: r.agent_removed,
        made_full: r.made_full,
        running_full_after_restart: r.running_full_after_restart,
    })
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
    let config = switch_config(ctx);
    let p = scoped(ctx, auto_mode::plan(turning_on, &config, &SystemLaunchctl, true)).await;
    Ok(SwitchPlan {
        agent_label: p.agent_label,
        changes_agent: p.changes_agent,
        would_change: p.would_change,
        running: p.running,
        blocked_by: p.blocked_by.map(SwitchError::from),
    })
}

/// "Until fast-ios knows your app, …": the general light set in one sentence.
pub fn how_light_works(general_disable_count: usize, slimmable_count: usize) -> String {
    format!(
        "Until fast-ios knows your app, a simulator gets the general light set ({general_disable_count} of {slimmable_count} services off); `fast-ios run` adds what your app needs, and a service comes back on by itself when an app needs it."
    )
}

/// The sentence above for this Mac's catalog.
pub fn light_sentence() -> Result<String> {
    Ok(how_light_works(auto_mode::general_profile().disable.len(), catalog::slimmable().len()))
}

/// Something of fast-ios left on this Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    /// "helper", "state", "cache", "log", "app", "commandLink",
    /// "menuBarRunning"
    pub kind: String,
    pub what: String,
    pub path: String,
    /// fast-ios deletes it on uninstall (else the person does).
    pub removable: bool,
    pub how_to_remove: Option<String>,
}

const LEFTOVER_KINDS: [LeftoverKind; 7] = [
    LeftoverKind::Helper,
    LeftoverKind::State,
    LeftoverKind::Cache,
    LeftoverKind::Log,
    LeftoverKind::App,
    LeftoverKind::CommandLink,
    LeftoverKind::MenuBarRunning,
];

impl Leftover {
    fn of(l: sim_leftovers::Leftover) -> Self {
        Self {
            kind: l.kind.as_str().to_string(),
            what: l.what,
            path: l.path,
            removable: l.removable,
            how_to_remove: l.how_to_remove,
        }
    }

    fn engine(&self) -> sim_leftovers::Leftover {
        sim_leftovers::Leftover {
            kind: LEFTOVER_KINDS.into_iter().find(|k| k.as_str() == self.kind).unwrap_or(LeftoverKind::State),
            path: self.path.clone(),
            what: self.what.clone(),
            removable: self.removable,
            how_to_remove: self.how_to_remove.clone(),
        }
    }
}

pub async fn leftovers(ctx: &Ctx) -> Result<Vec<Leftover>> {
    let c = switch_config(ctx);
    let agent = fios_sim::agent_ids::AgentPaths::new(c.label, Some(c.launch_agents_folder), Some(c.log_file));
    Ok(sim_leftovers::find(&agent).into_iter().map(Leftover::of).collect())
}

/// Deletes the removable ones except the helper (`off` removes it first);
/// returns what was removed and what failed, with why.
pub fn remove_leftovers(items: &[Leftover]) -> (Vec<Leftover>, Vec<(Leftover, String)>) {
    let engine: Vec<sim_leftovers::Leftover> = items.iter().map(Leftover::engine).collect();
    let r = sim_leftovers::remove_files(&engine);
    (
        r.removed.into_iter().map(Leftover::of).collect(),
        r.failed.into_iter().map(|(l, why)| (Leftover::of(l), why)).collect(),
    )
}

/// The helper's pool trim: idle pool simulators that are not worth their
/// memory are shut down (`LeaseManager.trimIdle`), and old leftovers are
/// deleted.
fn trim_pool(log: Log<'_>) -> fios_host::shell::BoxFuture<'_, ()> {
    Box::pin(async move {
        fios_lease::manager::trim_idle(log).await;
        fios_lease::leftovers::sweep_hourly(log).await;
    })
}

/// The background helper's loop (`fast-ios _agent`, what helpers installed
/// by the Swift releases run), until stopped. `log` gets each log line.
pub async fn run_agent(ctx: &Ctx, log: Log<'_>) -> Result<()> {
    // The helper's parts run as tasks; their events come back over a channel.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<HelperEvent>();
    let events: auto_mode::EventSink = Arc::new(move |e| {
        let _ = tx.send(e);
    });
    let trimmer: Arc<dyn auto_mode::PoolTrimmer> = Arc::new(trim_pool);
    let agent = scoped(ctx, auto_mode::run_agent(events, trimmer));
    let logging = async {
        while let Some(e) = rx.recv().await {
            if let Some(line) = e.log_line() {
                log(&line);
            }
        }
    };
    tokio::join!(agent, logging);
    Ok(())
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
    /// Every running simulator's memory and everything fast-ios saves,
    /// lanes included.
    pub summary: fios_core::savings::Summary,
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

impl Saving {
    fn of(t: &fios_core::savings::Total) -> Self {
        Self {
            saved_bytes: t.saved,
            count: t.count,
            source: match t.source {
                BaselineSource::Measured(_) => "measured",
                BaselineSource::SameModel(_) => "sameModel",
                BaselineSource::Estimated => "estimated",
            }
            .into(),
            estimate_description: fios_core::savings::ESTIMATE_DESCRIPTION.into(),
            settling: t.settling,
        }
    }
}

/// `head` split at its first run of spaces: the word and the rest.
fn first_word(head: &str) -> Option<(&str, &str)> {
    let head = head.trim_start_matches(' ');
    let (word, rest) = head.split_once(' ')?;
    let rest = rest.trim_start_matches(' ');
    (!word.is_empty() && !rest.is_empty()).then_some((word, rest))
}

/// "5:08 PM" today, else "Dec 3, 2026 at 5:08 PM" (Swift's `.shortened`
/// time and `.abbreviated` date, en_US).
pub fn helper_time(when: &chrono::DateTime<chrono::Local>, now: &chrono::DateTime<chrono::Local>) -> String {
    // macOS puts a narrow no-break space before AM/PM.
    let time = when.format("%-I:%M\u{202F}%p").to_string();
    if when.date_naive() == now.date_naive() { time } else { format!("{} at {time}", when.format("%b %-d, %Y")) }
}

/// The helper's latest action, from its log, so a person can see it works
/// (`HelperLog.lastAction`). Lines are "<ISO date> <udid>: <what happened>";
/// only ones about these simulators count.
pub fn last_helper_action(log: &Path, devices: &[SimDevice], now: chrono::DateTime<chrono::Local>) -> Option<String> {
    let text = std::fs::read_to_string(log).ok()?;
    let mut names: BTreeMap<&str, &str> = BTreeMap::new();
    for d in devices {
        names.entry(d.udid.as_str()).or_insert(d.name.as_str());
    }
    for line in text.split('\n').filter(|l| !l.is_empty()).rev() {
        let Some((stamp, rest)) = first_word(line) else { continue };
        let Some((who, what)) = first_word(rest) else { continue };
        let Some(date) = fios_core::json::date::parse(stamp) else { continue };
        let Some(udid) = who.strip_suffix(':') else { continue };
        let Some(name) = names.get(udid) else { continue };
        let when = helper_time(&date.with_timezone(&chrono::Local), &now);
        let shown = crate::context::tilde(&log.display().to_string());
        return Some(format!("Last helper action, {when}: {name}: {what} (from {shown})."));
    }
    None
}

pub async fn home(ctx: &Ctx) -> Result<Home> {
    let config = switch_config(ctx);
    scoped(ctx, async {
        let devices: Vec<SimDevice> = simctl::list_devices().await?.into_iter().filter(|d| d.is_available).collect();
        let running: Vec<SimDevice> = devices.iter().filter(|d| d.is_booted()).cloned().collect();
        let booted: Vec<String> = running.iter().map(|d| d.udid.clone()).collect();
        let mem = measure::many(&booted).await;
        let status = auto_mode::status(&config, &SystemLaunchctl).await;
        // Light from the real state (running ones ask their launchd), the same rule `on` uses.
        let mut light: BTreeSet<String> = BTreeSet::new();
        for d in &devices {
            if light_state::is_light(d, true).await {
                light.insert(d.udid.clone());
            }
        }
        let mut h = Home {
            is_on: status.is_on,
            agent_loaded: status.agent_loaded,
            light_sentence: light_sentence()?,
            simulators: devices.len(),
            light: devices.iter().filter(|d| light.contains(&d.udid)).count(),
            agent_label: status.agent_label.clone(),
            plist_path: status.plist_path.clone(),
            log_path: config.log_file.display().to_string(),
            simslim_conflict: status.conflict_blocks_turning_on && !status.conflicting_agents.is_empty(),
            menu_bar_hint: fios_ops::homebrew_app::not_open_hint(&config.executable_path),
            ..Default::default()
        };
        if status.is_on && status.agent_loaded {
            h.last_action = last_helper_action(&config.log_file, &devices, chrono::Local::now());
        }
        // Only a helper for these same simulators matters here; one for
        // another device set does not keep these light.
        let set = simctl::device_set();
        h.other_helper = status
            .other_fast_ios_agents
            .iter()
            .find(|o| o.loaded && o.device_set == set)
            .map(|o| (o.device_set.clone(), o.label.clone()));
        // "Saved" and each full size come from the savings rules the menu
        // bar app uses; really-full simulators are measured on the way.
        let observations = savings::observe(&running, &mem).await;
        let store = savings::record(observations.values());
        let now = fios_host::clock::now();
        let each: Vec<fios_core::savings::Saving> = running
            .iter()
            .filter_map(|d| observations.get(&d.udid).and_then(|o| savings::saving_for(o, &store, now)))
            .collect();
        let total = savings::total(&each);
        h.saving = total.as_ref().map(Saving::of);
        h.summary = savings::summarize_measured(&booted, &mem, total, &fios_lane::running());
        for d in &running {
            let o = observations.get(&d.udid);
            let full = o
                .map(|o| store.baseline(&d.udid, &o.runtime, o.device_type.as_deref()).bytes)
                .unwrap_or(fios_core::savings::ESTIMATED_FULL_BYTES);
            h.running.push(HomeRow {
                name: d.name.clone(),
                runtime_name: d.runtime_name(),
                light: light.contains(&d.udid),
                used_mb: mem.get(&d.udid).map(|m| m.bytes / 1_048_576),
                full_mb: full / 1_048_576,
                light_until_restart: o.is_some_and(|o| o.started_before_made_full(now)),
            });
        }
        // What the pool holds and why (display only; `fast-ios leases` also trims it).
        h.pool = fios_lease::store::pool_status(&booted.into_iter().collect());
        Ok(h)
    })
    .await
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

/// True when `candidate` is a later version than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    fios_ops::self_update::is_newer(candidate, current)
}

/// The newest release's version, without "v" (FASTIOS_LATEST_VERSION for tests).
pub async fn latest_version() -> Result<String> {
    fios_ops::self_update::latest_version().await
}

pub async fn menu_bar_app_running() -> bool {
    fios_ops::self_update::menu_bar_app_running()
}

/// Runs a program with its output shown (on stderr when `to_stderr`);
/// returns its exit status.
pub async fn run_visible(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    to_stderr: bool,
) -> Result<i32> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    fios_ops::self_update::run_visible(program, &args, env, &|chunk: &[u8]| crate::output::bytes(chunk, to_stderr))
        .await
}

/// What `<command> --version` reports.
pub async fn installed_version(command: &str) -> Option<String> {
    fios_ops::self_update::installed_version(command).await
}

/// After an update: moves the Claude Code plugin to the same release.
/// `None` when Claude Code or the plugin is not installed.
pub async fn update_claude_plugin() -> Option<std::result::Result<(), String>> {
    let claude = fios_ops::claude_code_plugin::locate().await?;
    match fios_ops::claude_code_plugin::update_installed(&claude).await {
        Ok(true) => Some(Ok(())),
        Ok(false) => None,
        Err(e) => Some(Err(e.to_string())),
    }
}

// MARK: - Leases, pool, templates (fios-lease)

pub async fn pool_set_idle_minutes(ctx: &Ctx, minutes: i64) -> Result<()> {
    let _ = ctx;
    let mut c = fios_lease::PoolConfig::load();
    c.idle_minutes = Some(minutes);
    c.save()
}

/// 0 days: never.
pub fn pool_set_delete_after_days(days: i64) -> Result<()> {
    let mut c = fios_lease::PoolConfig::load();
    c.delete_after_days = Some(days);
    c.save()
}

/// How long a stopped, unused pool simulator is kept ("1 day"); None: never
/// deleted.
pub fn pool_delete_after() -> Option<String> {
    fios_lease::leftovers::delete_after().map(|d| fios_lease::leftovers::days(d.num_days()))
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

fn reason_id(r: fios_lease::Reason) -> &'static str {
    match r {
        fios_lease::Reason::Memory => "memory",
        fios_lease::Reason::Idle => "idle",
        fios_lease::Reason::OverSize => "overSize",
    }
}

pub async fn pool_list(ctx: &Ctx) -> Result<PoolList> {
    let l = scoped(ctx, fios_lease::manager::list()).await?;
    Ok(PoolList {
        warm_size: fios_lease::manager::warm_size(),
        idle_limit_seconds: fios_lease::trim::idle_limit(),
        shut_down: l.shut_down.iter().map(|d| (d.udid.clone(), reason_id(d.reason).to_string())).collect(),
        pool_status: l.pool_status,
    })
}

/// Runtime and device type identifiers for `template`.
pub async fn resolve_target(ctx: &Ctx, runtime: Option<&str>, device_type: Option<&str>) -> Result<(String, String)> {
    scoped(ctx, fios_lease::manager::resolve_target(runtime, device_type)).await
}

pub async fn template_remove(ctx: &Ctx, runtime: &str, device_type: &str, log: Log<'_>) -> Result<()> {
    scoped(ctx, fios_lease::templates::remove(runtime, device_type, log)).await;
    Ok(())
}

/// Builds the template; returns its TemplateRecord as JSON.
pub async fn template_build(ctx: &Ctx, runtime: &str, device_type: &str, log: Log<'_>) -> Result<Value> {
    let rec = scoped(ctx, fios_lease::templates::build(runtime, device_type, log)).await?;
    value(&fios_lease::templates::TemplateOutput::from(&rec))
}

/// Every TemplateRecord, as JSON.
pub async fn template_list(ctx: &Ctx) -> Result<Vec<Value>> {
    let out = scoped(ctx, async { fios_lease::templates::output() }).await;
    out.templates.iter().map(value).collect()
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

impl CacheRequest {
    /// The app cache's request (`cacheRequest(value:)`).
    pub fn engine(&self) -> fios_cache::AppCacheRequest {
        let mut c = fios_cache::AppCacheRequest {
            build: self.build.clone(),
            built_app: self.built_app.clone(),
            ..Default::default()
        };
        if let Some(conf) = &self.configuration {
            c.options.configuration = conf.clone();
        }
        c.options.variant = self.variant.clone();
        if let Some(t) = self.timeout_seconds {
            c.timeout = t;
        }
        c
    }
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
    /// `--env`: prefer a simulator signed in to this app environment.
    pub environment: Option<String>,
}

impl RunRequest {
    /// The run's request: the engine defaults, with what the command line set.
    pub fn engine(&self) -> Result<fios_ops::run::RunRequest> {
        let mut r = fios_ops::run::RunRequest {
            app: self.app.clone(),
            url: self.url.clone(),
            keep: self.keep.clone(),
            grant: self.grant.clone(),
            runtime: self.runtime.clone(),
            device_type: self.device_type.clone(),
            simulator: self.simulator.clone(),
            launch: self.launch,
            cache: self.cache.engine(),
            ..Default::default()
        };
        if let Some(t) = self.ttl_seconds {
            r.ttl = t;
        }
        if let Some(p) = &self.max_pressure {
            r.policy = fios_lease::commands::policy_for(Some(p))?;
        }
        if let Some(w) = self.memory_wait_seconds {
            r.memory_wait = w;
        }
        r.environment = fios_lease::commands::environment_name(self.environment.as_deref());
        Ok(r)
    }
}

/// `fast-ios run`; returns the run tool's output object.
pub async fn run_app(ctx: &Ctx, request: &RunRequest, log: Log<'_>) -> Result<Value> {
    let mut r = request.engine()?;
    r.owner = fios_lease::session::label();
    let out = scoped(ctx, fios_ops::run::run(&r, log)).await?;
    value(&out)
}

/// Opening the Simulator app on a simulator: whether it opened, and what to say.
pub async fn show_simulator_window(ctx: &Ctx, udid: &str, name: &str) -> (bool, String) {
    use fios_sim::simulator_window::{self, Outcome};
    match scoped(ctx, simulator_window::show(udid, name)).await {
        Outcome::Opened(text) => (true, text),
        Outcome::NotPossible(text) => (false, text),
    }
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
    pub no_relaunch: bool,
    pub steps: Vec<fios_shot::steps::Step>,
    pub fresh: bool,
    pub clean_status_bar: bool,
    pub jpeg: bool,
    pub frame: bool,
}

impl ShotOptions {
    /// The shot's options, as Swift's `ShotCommand` built `Shot.Options`.
    pub fn engine(&self) -> fios_shot::shot::Options {
        let out_dir = self.out_dir.as_ref().map(PathBuf::from).unwrap_or_else(fios_shot::output::default_out_dir);
        let mut o = fios_shot::shot::Options::new(self.app.clone(), out_dir);
        o.udid = self.udid.clone();
        o.url = self.url.clone();
        o.tree = self.tree;
        o.session = self.session;
        o.max_width = self.max_width.map(|w| u32::try_from(w).unwrap_or(u32::MAX));
        o.scale = self.scale;
        o.grant = self.grant.clone();
        o.cache = self.cache.engine();
        o.no_relaunch = self.no_relaunch;
        o.steps = self.steps.clone();
        o.fresh = self.fresh;
        o.clean_status_bar = self.clean_status_bar;
        o.jpeg = self.jpeg;
        o.frame = self.frame;
        if let Some(w) = &self.wait {
            o.set_wait(w);
        }
        if let Some(ms) = self.timeout_ms {
            o.timeout = Duration::from_millis(ms.max(0) as u64);
        }
        o
    }
}

/// A wrong path is the first thing `shot` reports: checks that `app` is a
/// project folder (the app cache may have its app) or holds a built .app.
pub async fn shot_check_app(ctx: &Ctx, app: &str) -> Result<()> {
    let _ = ctx;
    if !fios_cache::build::is_project_folder(app) {
        fios_inspect::locate_app(app)?;
    }
    Ok(())
}

/// `fast-ios shot`; returns Shot.Result as JSON (the shot tool's output).
pub async fn shot(ctx: &Ctx, options: &ShotOptions, log: Log<'_>) -> Result<Value> {
    let o = options.engine();
    fios_lease::store::note_stopped_lease(o.udid.as_deref(), log);
    let result = scoped(ctx, fios_shot::shot::run_with_log(&o, log)).await?;
    value(&result)
}

/// What the running simulators use now and what fast-ios saves (light
/// simulators and lanes), as the `savings` object tool results carry. None
/// when simctl cannot be read.
pub async fn savings(ctx: &Ctx) -> Option<Value> {
    let summary = scoped(ctx, fios_lane::savings(true)).await.ok()?;
    value(&summary.report()).ok()
}

/// `fast-ios doctor` (with the switch check); returns DoctorOutput as JSON.
pub async fn doctor(ctx: &Ctx) -> Result<Value> {
    let config = switch_config(ctx);
    let d = scoped(ctx, fios_ops::doctor::run(Some(&config))).await;
    value(&d)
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

impl BenchOptions {
    /// The bench's options: its defaults, with what the command line set.
    pub fn engine(&self) -> fios_ops::bench::BenchOptions {
        let mut o = fios_ops::bench::BenchOptions::new(self.fast_ios_path.clone());
        if let Some(v) = &self.variants {
            o.variants = v.clone();
        }
        if let Some(s) = self.settle_seconds {
            o.settle_seconds = s.max(0) as u64;
        }
        if let Some(n) = self.startup_runs {
            o.startup_runs = n.max(0) as usize;
        }
        if let Some(n) = self.repeats {
            o.repeats = n.max(0) as usize;
        }
        if let Some(s) = &self.scenario {
            o.scenario = s.clone();
        }
        if let Some(n) = self.agents {
            o.agents = n.max(0) as usize;
        }
        o.inject_fault = self.inject_fault;
        o.app = self.app.clone();
        o.runtime = self.runtime.clone();
        o.device_type = self.device_type.clone();
        o.simslim_path = self.simslim_path.clone();
        o
    }
}

/// `fast-ios bench`; returns BenchOutput as JSON.
pub async fn bench(ctx: &Ctx, options: &BenchOptions, log: Log<'_>) -> Result<Value> {
    let o = options.engine();
    let out = scoped(ctx, fios_ops::bench::run(&o, log)).await?;
    value(&out)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BuildBenchOptions {
    pub project: String,
    pub build: String,
    pub built_app: Option<String>,
    pub configuration: Option<String>,
    pub repeats: Option<i64>,
}

impl BuildBenchOptions {
    pub fn engine(&self) -> fios_ops::bench::build::BuildBenchOptions {
        let mut o = fios_ops::bench::build::BuildBenchOptions::new(self.project.clone(), self.build.clone());
        o.built_app = self.built_app.clone();
        if let Some(c) = &self.configuration {
            o.configuration = c.clone();
        }
        if let Some(n) = self.repeats {
            o.repeats = n.max(0) as usize;
        }
        o
    }
}

/// `fast-ios bench --scenario build`; returns the build bench as JSON.
pub async fn build_bench(ctx: &Ctx, options: &BuildBenchOptions, log: Log<'_>) -> Result<Value> {
    let o = options.engine();
    let out = scoped(ctx, fios_ops::bench::build::run(&o, log)).await?;
    value(&out)
}

// MARK: - Daemon (fios-daemon, fios-proto)

/// `fast-ios daemon`: serves the socket until cancelled.
pub async fn daemon(ctx: &Ctx, socket: Option<&str>) -> Result<()> {
    let set = ctx.device_set_str();
    let mut config = fios_engine::daemon::config(set.as_deref());
    if let Some(socket) = socket {
        config.socket = PathBuf::from(socket);
    }
    let exit = fios_daemon::run(config, fios_engine::daemon::FiosEngine::new(set)).await?;
    if exit.code() != 0 {
        // A restart was asked for: a non-zero status makes launchd start a
        // fresh daemon (`KeepAlive { SuccessfulExit = false }`).
        std::process::exit(exit.code());
    }
    Ok(())
}

/// `fast-ios events`: the daemon's events, each as JSON, until cancelled.
pub async fn events(ctx: &Ctx, emit: &dyn Fn(&Value)) -> Result<()> {
    let _ = ctx;
    let opts = fios_daemon::client::ClientOptions::cli();
    let client = fios_daemon::client::Client::connect(&opts).await.map_err(|e| e.into_error())?;
    let mut events = client.subscribe(Default::default()).await?;
    while let Some(envelope) = events.next().await {
        emit(&event_value(&envelope)?);
    }
    Ok(())
}

/// An event as `fast-ios events` prints it: `time`, `event` (its type),
/// `seq`, then the event's own fields.
fn event_value(envelope: &fios_proto::event::EventEnvelope) -> Result<Value> {
    let mut fields = match fios_core::json::to_value(&envelope.event)? {
        Value::Object(map) => map,
        other => Map::from_iter([("value".to_string(), other)]),
    };
    let kind = fields.remove("type").unwrap_or(Value::Null);
    fields.insert("event".into(), kind);
    fields.insert("time".into(), Value::String(fios_core::json::date::format_millis(&envelope.at)));
    fields.insert("seq".into(), Value::from(envelope.seq));
    Ok(Value::Object(fields))
}

#[cfg(test)]
mod tests;
