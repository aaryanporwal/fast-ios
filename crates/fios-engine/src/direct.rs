//! Direct mode: the 16 MCP tools over the engine crates, in this process.
//!
//! `fast-ios mcp` and `fast-ios <tool> --json` run these when no daemon is
//! up. Each method is the Swift tool handler (MCPTools+*.swift and
//! `FastIOSCommands`): the same argument checks and messages, the same
//! engine call, the same output struct (the engine crates' own).
//!
//! # API
//!
//! ```text
//! DirectBackend::new()                         -> DirectBackend
//! DirectBackend::with_device_set(Option<String>) (the server's --set, for resource reads)
//! DirectBackend::hub()                         -> &ResourceHub
//! fios_mcp::tools::dispatch(&backend, name, &args, cx) -> Result<Value>   (--json)
//! serve_stdio_direct(device_set)               -> Result<()>             (fast-ios mcp)
//! ```
//!
//! # Per call
//!
//! - Device set: `cx.device_set` (the tool's `deviceSet`, else the
//!   server's) is resolved like Swift's `Simctl.useDeviceSet` (tilde, a
//!   relative path, the folder created when missing) and scoped to the call
//!   with `fios_sim::simctl::with_device_set`, so calls running at the same
//!   time never see each other's set and nothing touches the environment.
//!   Without one, the call runs on whatever applies outside it (`--set`,
//!   `FASTIOS_DEVICE_SET`, or an outer scope).
//! - Progress: every engine line goes to `cx.progress` as a step, preceded
//!   by a [`Phase`] when the line starts a new one (waiting for memory or
//!   the queue, building, booting, slimming, installing, launching, reading
//!   the screen); heal reports each event. The lines also go to the
//!   activity log resource (`fast-ios://logs`).
//! - Cancellation: `cx.cancel` ends the call with `FiosError::Cancelled`;
//!   dropping the future does the same. Either way the engine's processes
//!   are killed (`fios_host::shell`).
//! - The waiting lines of `lease`, `run` and `pool` also reach an outer
//!   `fios_lease::manager::with_wait_log` scope, which is how the CLI's
//!   `--json` path prints them to stderr without the other progress lines.
//!
//! # Resources
//!
//! [`DirectBackend`] serves the MCP resources from its [`ResourceHub`]:
//! `fast-ios://simulators` is read live (the `status` tool's output on the
//! backend's device set), the last `shot` is recorded with its PNG, and the
//! activity log holds every progress line.

use std::future::Future;
use std::sync::{Arc, Mutex};

use fios_cache::{AppCacheSummary, AppsInput, AppsOutput, CacheInput};
use fios_core::FiosError;
use fios_core::output::{CatalogOutput, MeasureOutput, OffOutput, ProfileOutput, SlimOutput, StatusOutput};
use fios_lease::PoolOutput;
use fios_lease::commands::{LeaseInput, PoolInput};
use fios_lease::output::{LeaseToolOutput, LeasesToolOutput, ReleaseToolOutput};
use fios_mcp::args::*;
use fios_mcp::resources::{self, ResourceBody, ResourceChange, ResourceEntry, Screenshot};
use fios_mcp::{Phase, Progress, ResourceBackend, ResourceHub, ServeOptions, ToolBackend, ToolContext, ToolResult};
use fios_ops::doctor::DoctorOutput;
use fios_ops::healer::{HealOutput, RepairsOutput};
use fios_ops::run::{RunInput, RunOutput};
use fios_shot::ShotResult;
use fios_shot::shot::ShotInput;
use fios_sim::fold::{self, Change, FoldState};
use fios_sim::{commands, simctl};
use tokio::sync::broadcast;

/// The MCP tools and resources over the engine crates, in this process.
/// Cheap to clone; clones share the resource hub.
#[derive(Clone, Debug, Default)]
pub struct DirectBackend {
    hub: ResourceHub,
    /// The server's device set (`fast-ios mcp --set`), for resource reads,
    /// which carry no tool context.
    device_set: Option<String>,
}

impl DirectBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// The device set resource reads use (tool calls use their context's).
    pub fn with_device_set(mut self, set: Option<String>) -> Self {
        self.device_set = set.filter(|s| !s.is_empty());
        self
    }

    /// The in-memory resources: activity log and last screenshot.
    pub fn hub(&self) -> &ResourceHub {
        &self.hub
    }

    fn reporter(&self, cx: &ToolContext) -> Reporter {
        Reporter { progress: cx.progress.clone(), hub: self.hub.clone(), phase: Mutex::new(None) }
    }
}

/// `fast-ios mcp` in direct mode: serves the tools over stdin and stdout
/// until stdin closes. `device_set` is `--set`: the set of every call that
/// does not pass `deviceSet`.
pub async fn serve_stdio_direct(device_set: Option<String>) -> Result<(), FiosError> {
    let backend = Arc::new(DirectBackend::new().with_device_set(device_set.clone()));
    fios_mcp::serve_stdio(backend, ServeOptions { device_set }).await
}

/// Runs `fut` on the call's device set, ending it when the call is
/// cancelled.
async fn scoped<T>(cx: &ToolContext, fut: impl Future<Output = ToolResult<T>>) -> ToolResult<T> {
    let set = match cx.device_set.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(simctl::resolve_device_set(s)?),
        None => None,
    };
    // Engine futures are large; keep them off the caller's stack.
    let fut = Box::pin(fut);
    let run = async move {
        match set {
            Some(set) => simctl::with_device_set(Some(set), fut).await,
            // No scope: an outer one (or --set, or the environment) applies.
            None => fut.await,
        }
    };
    tokio::select! {
        biased;
        _ = cx.cancel.cancelled() => Err(FiosError::Cancelled),
        r = run => r,
    }
}

/// Forwards engine lines to the caller's progress and the activity log.
struct Reporter {
    progress: Progress,
    hub: ResourceHub,
    phase: Mutex<Option<Phase>>,
}

impl Reporter {
    fn line(&self, line: &str) {
        if line.is_empty() {
            return;
        }
        if let Some(p) = phase_of(line) {
            let changed = {
                let mut last = self.phase.lock().unwrap_or_else(|e| e.into_inner());
                let changed = *last != Some(p);
                *last = Some(p);
                changed
            };
            if changed {
                self.progress.phase(p);
            }
        }
        self.progress.step(line);
        self.hub.log(line);
    }
}

/// The phase an engine line starts, from the lines the engine crates say.
pub fn phase_of(line: &str) -> Option<Phase> {
    let starts = |p: &str| line.starts_with(p);
    if starts("Waiting")
        || starts("Still waiting")
        || starts("Mac memory is low")
        || starts("Freeing memory")
        || line.contains("waiting for it (up to")
    {
        Some(Phase::Waiting)
    } else if starts("No stored app for fingerprint") || line.contains("building it here") {
        Some(Phase::Building)
    } else if starts("Installing ") {
        Some(Phase::Installing)
    } else if starts("Granting ") || starts("Launching ") {
        Some(Phase::Launching)
    } else if starts("Compiling the accessibility runner") || starts("Starting the accessibility session") {
        Some(Phase::ReadingScreen)
    } else if starts("Making ")
        || starts("Turning ")
        || starts("Wrote ")
        || (starts("Using ") && line.contains("making it light"))
    {
        Some(Phase::Slimming)
    } else if starts("Booting ") || starts("Starting ") || starts("Restarting ") || starts("Creating a new simulator") {
        Some(Phase::Booting)
    } else {
        None
    }
}

fn cache_input(c: CacheArgs) -> CacheInput {
    CacheInput {
        build: c.build,
        built_app: c.built_app,
        configuration: c.configuration,
        variant: c.variant,
        build_timeout: c.build_timeout,
    }
}

impl ToolBackend for DirectBackend {
    type Status = StatusOutput;
    type Profile = ProfileOutput;
    type Slim = SlimOutput;
    type Off = OffOutput;
    type Measure = MeasureOutput;
    type Catalog = CatalogOutput;
    type Lease = LeaseToolOutput;
    type Release = ReleaseToolOutput;
    type Leases = LeasesToolOutput;
    type Fold = FoldState;
    type Heal = HealOutput;
    type Repairs = RepairsOutput;
    type Shot = ShotResult<AppCacheSummary>;
    type Run = RunOutput;
    type Apps = AppsOutput;
    type Pool = PoolOutput;
    type Doctor = DoctorOutput;

    async fn status(&self, _args: StatusArgs, cx: ToolContext) -> ToolResult<StatusOutput> {
        let out = scoped(&cx, async {
            let mut out = commands::status().await?;
            fios_lease::status::annotate(&mut out);
            Ok::<_, fios_core::FiosError>(out)
        })
        .await?;
        if let Ok(v) = fios_core::json::to_value(&out) {
            self.hub.set_simulators(v);
        }
        Ok(out)
    }

    async fn profile(&self, args: ProfileArgs, cx: ToolContext) -> ToolResult<ProfileOutput> {
        scoped(&cx, async { commands::profile(&args.app, &args.keep) }).await
    }

    async fn slim(&self, args: SlimArgs, cx: ToolContext) -> ToolResult<SlimOutput> {
        let r = self.reporter(&cx);
        let a = &args;
        scoped(
            &cx,
            commands::slim_with_log(&a.simulator, a.app.as_deref(), &a.keep, a.full, a.boot, a.strict, &|l| r.line(l)),
        )
        .await
    }

    async fn off(&self, args: OffArgs, cx: ToolContext) -> ToolResult<OffOutput> {
        let r = self.reporter(&cx);
        scoped(&cx, commands::off_with_log(&args.simulator, args.boot, &|l| r.line(l))).await
    }

    async fn measure(&self, args: MeasureArgs, cx: ToolContext) -> ToolResult<MeasureOutput> {
        scoped(&cx, commands::measure(&args.simulator)).await
    }

    async fn catalog(&self, _args: CatalogArgs, _cx: ToolContext) -> ToolResult<CatalogOutput> {
        Ok(commands::catalog())
    }

    async fn lease(&self, args: LeaseArgs, cx: ToolContext) -> ToolResult<LeaseToolOutput> {
        let r = self.reporter(&cx);
        let input = LeaseInput {
            app: args.app,
            keep: args.keep,
            full: args.full,
            runtime: args.runtime,
            device_type: args.device_type,
            ttl: args.ttl,
            owner: args.owner.or_else(fios_lease::session::label),
            pid: args.pid,
            wait_for_memory: args.wait_for_memory,
            timeout: args.timeout,
            need_mb: args.need_mb,
            reserve_mb: args.reserve_mb,
            max_pressure: args.max_pressure,
            allow_existing: args.allow_existing,
            udid: args.udid,
            environment: args.environment,
        };
        scoped(&cx, fios_lease::commands::lease(&input, &|l| r.line(l))).await
    }

    async fn release(&self, args: ReleaseArgs, cx: ToolContext) -> ToolResult<ReleaseToolOutput> {
        let r = self.reporter(&cx);
        scoped(&cx, fios_lease::commands::release(&args.udid, args.shutdown, &|l| r.line(l))).await
    }

    async fn leases(&self, _args: LeasesArgs, cx: ToolContext) -> ToolResult<LeasesToolOutput> {
        scoped(&cx, fios_lease::commands::leases()).await
    }

    async fn fold(&self, args: FoldArgs, cx: ToolContext) -> ToolResult<FoldState> {
        let change = Change::parse(args.position.as_deref(), args.angle, args.orientation.as_deref())?;
        let reporter = self.reporter(&cx);
        scoped(&cx, async { fold::fold(&args.simulator, &change, &|l: &str| reporter.line(l)).await }).await
    }

    async fn heal(&self, args: HealArgs, cx: ToolContext) -> ToolResult<HealOutput> {
        let r = self.reporter(&cx);
        scoped(&cx, async {
            if !(1..=1800).contains(&args.seconds) {
                return Err(FiosError::invalid("seconds must be 1 to 1800."));
            }
            let cooldown = args.cooldown.map(|c| c.max(0) as u64);
            let max_repairs = args.max_repairs.map(|m| m.max(0) as usize);
            let emit = |e: fios_ops::heal_store::HealEvent| {
                let line = fios_ops::healer::event_line(&e);
                r.progress.step(line.clone());
                r.hub.log(line);
            };
            fios_ops::healer::heal(&args.simulator, &args.app, args.seconds as u64, cooldown, max_repairs, &emit).await
        })
        .await
    }

    async fn repairs(&self, args: RepairsArgs, _cx: ToolContext) -> ToolResult<RepairsOutput> {
        let limit = args.limit.map(|l| l.max(0) as usize);
        Ok(fios_ops::healer::repairs(args.udid.as_deref(), args.bundle_id.as_deref(), limit))
    }

    async fn shot(&self, args: ShotArgs, cx: ToolContext) -> ToolResult<ShotResult<AppCacheSummary>> {
        let r = self.reporter(&cx);
        let input = ShotInput {
            app: args.app,
            udid: args.udid,
            url: args.url,
            wait: args.wait,
            timeout: args.timeout,
            out: args.out,
            no_tree: args.no_tree,
            no_session: args.no_session,
            max_width: args.max_width,
            scale: args.scale,
            grant: args.grant,
            cache: cache_input(args.cache),
            tree_diff: false,
            no_relaunch: args.no_relaunch,
            tap: args.tap,
            steps: args.steps,
            fresh: args.fresh,
            clean_status_bar: args.clean_status_bar,
            jpeg: args.jpeg,
            frame: args.frame,
        };
        let lines = Mutex::new(Vec::<String>::new());
        let log = |l: &str| {
            lines.lock().unwrap_or_else(|e| e.into_inner()).push(l.to_string());
            r.line(l);
        };
        let mut out = scoped(&cx, async {
            let options = fios_shot::shot::options(&input)?;
            fios_lease::store::note_stopped_lease(input.udid.as_deref(), &log);
            fios_shot::shot::run_with_log(&options, &log).await
        })
        .await?;
        out.log = lines.into_inner().unwrap_or_else(|e| e.into_inner());
        if let Ok(result) = fios_core::json::to_value(&out) {
            let png = std::fs::read(&out.screenshot).ok();
            self.hub.set_screenshot(Screenshot { result, png });
        }
        Ok(out)
    }

    async fn run(&self, args: RunArgs, cx: ToolContext) -> ToolResult<RunOutput> {
        let r = self.reporter(&cx);
        let input = RunInput {
            app: args.app,
            folder: args.folder,
            url: args.url,
            keep: args.keep,
            grant: args.grant,
            runtime: args.runtime,
            device_type: args.device_type,
            ttl: args.ttl,
            simulator: args.simulator,
            no_launch: args.no_launch,
            max_pressure: args.max_pressure,
            wait_for_memory: args.wait_for_memory,
            timeout: args.timeout,
            cache: cache_input(args.cache),
            environment: args.environment,
        };
        scoped(&cx, async {
            let mut request = fios_ops::run::run_request(&input)?;
            request.owner = fios_lease::session::label();
            fios_ops::run::run(&request, &|l| r.line(l)).await
        })
        .await
    }

    async fn apps(&self, args: AppsArgs, cx: ToolContext) -> ToolResult<AppsOutput> {
        let input = AppsInput {
            action: args.action,
            target: args.target,
            project: args.project,
            configuration: args.configuration,
            variant: args.variant,
            build_seconds: args.build_seconds,
        };
        scoped(&cx, fios_cache::apps::apps(&input)).await
    }

    async fn pool(&self, args: PoolArgs, cx: ToolContext) -> ToolResult<PoolOutput> {
        let r = self.reporter(&cx);
        let input = PoolInput {
            size: args.size,
            app: args.app,
            full: args.full,
            runtime: args.runtime,
            device_type: args.device_type,
            max_pressure: args.max_pressure,
            timeout: args.timeout,
            idle: args.idle,
        };
        scoped(&cx, fios_lease::commands::pool(&input, &|l| r.line(l))).await
    }

    async fn doctor(&self, _args: DoctorArgs, cx: ToolContext) -> ToolResult<DoctorOutput> {
        scoped(&cx, async { Ok(fios_ops::doctor::run(None).await) }).await
    }

    async fn lane(&self, call: LaneCall, cx: ToolContext) -> ToolResult<serde_json::Value> {
        crate::lanes::call(self, call, cx).await
    }

    async fn savings(&self, cx: ToolContext) -> ToolResult<serde_json::Value> {
        savings_value(&cx).await
    }
}

/// The `savings` object for a tool result, read in this process on the
/// call's device set (either backend). Light state comes from disk only, so
/// it adds no process to the call.
pub async fn savings_value(cx: &ToolContext) -> ToolResult<serde_json::Value> {
    scoped(cx, async {
        let summary = fios_lane::savings(false).await?;
        Ok(fios_core::json::to_value(&summary.report())?)
    })
    .await
}

impl ResourceBackend for DirectBackend {
    async fn list_resources(&self) -> Result<Vec<ResourceEntry>, FiosError> {
        self.hub.list_resources().await
    }

    async fn read_resource(&self, uri: &str) -> Result<Vec<ResourceBody>, FiosError> {
        if uri == resources::SIMULATORS_URI {
            let cx = ToolContext::new().with_device_set(self.device_set.clone());
            if let Ok(out) = self.status(StatusArgs::default(), cx).await {
                return Ok(vec![ResourceBody::Json(fios_core::json::to_value(&out)?)]);
            }
        }
        self.hub.read_resource(uri).await
    }

    fn watch(&self) -> broadcast::Receiver<ResourceChange> {
        self.hub.watch()
    }
}

#[cfg(test)]
mod tests;
