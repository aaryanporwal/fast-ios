//! The handler layer: what each tool does, behind one trait.
//!
//! The MCP server (and the CLI's `--json` path through
//! [`crate::tools::dispatch`]) validates and decodes the arguments, then calls
//! one [`ToolBackend`] method with the typed arguments and a [`ToolContext`].
//! Two backends implement it: direct mode (the engine crates in-process) and
//! the daemon client. Until they exist, [`crate::stub::NotReady`] answers every
//! tool with a clear error.
//!
//! Outputs are associated types, so a direct backend returns the engine's own
//! output structs and the daemon client can return the JSON the daemon sent.
//! Either way the server encodes them through `fios_core::json`.

use std::future::Future;
use std::sync::{Arc, Mutex};

use fios_core::FiosError;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::args::*;

/// What a tool call gets besides its arguments.
#[derive(Clone, Debug)]
pub struct ToolContext {
    /// Progress for the caller: MCP `notifications/progress` when the client
    /// sent a progress token, stderr lines for the CLI, nothing otherwise.
    pub progress: Progress,
    /// Cancelled when the client sends `notifications/cancelled` for this
    /// call or the connection closes. The server also drops the tool's
    /// future then, which kills its child processes (`fios_host::shell`
    /// kills the process group on drop); the token is for work that should
    /// stop between steps, such as a loop that polls.
    pub cancel: CancellationToken,
    /// The device set for this call: the tool's `deviceSet` argument, else
    /// the server's (`fast-ios mcp --set`), else None for the default set.
    /// Passed down instead of an environment variable, because calls run
    /// at the same time.
    pub device_set: Option<String>,
}

impl ToolContext {
    /// No progress, never cancelled, the default device set.
    pub fn new() -> Self {
        Self { progress: Progress::none(), cancel: CancellationToken::new(), device_set: None }
    }

    pub fn with_device_set(mut self, set: Option<String>) -> Self {
        self.device_set = set;
        self
    }

    pub fn with_progress(mut self, progress: Progress) -> Self {
        self.progress = progress;
        self
    }

    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }
}

impl Default for ToolContext {
    fn default() -> Self {
        Self::new()
    }
}

/// One progress report.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgressUpdate {
    /// Increases with every report, as MCP requires.
    pub progress: f64,
    pub total: Option<f64>,
    pub message: Option<String>,
}

/// The long steps tools report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Waiting,
    Building,
    Booting,
    Slimming,
    Installing,
    Launching,
    ReadingScreen,
}

impl Phase {
    pub fn message(self) -> &'static str {
        match self {
            Phase::Waiting => "Waiting for memory or another agent",
            Phase::Building => "Building the app",
            Phase::Booting => "Booting the simulator",
            Phase::Slimming => "Making the simulator light",
            Phase::Installing => "Installing the app",
            Phase::Launching => "Launching the app",
            Phase::ReadingScreen => "Reading the screen",
        }
    }
}

type Sink = Arc<dyn Fn(ProgressUpdate) + Send + Sync>;

/// A cheap, cloneable progress reporter. Reporting never blocks and never
/// fails: it is safe from synchronous log callbacks.
#[derive(Clone, Default)]
pub struct Progress {
    sink: Option<Sink>,
    last: Arc<Mutex<f64>>,
}

impl std::fmt::Debug for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Progress").field("reporting", &self.sink.is_some()).finish()
    }
}

impl Progress {
    /// Reports go nowhere.
    pub fn none() -> Self {
        Self::default()
    }

    /// Reports go to `sink`, in order.
    pub fn new(sink: impl Fn(ProgressUpdate) + Send + Sync + 'static) -> Self {
        Self { sink: Some(Arc::new(sink)), last: Arc::new(Mutex::new(0.0)) }
    }

    pub fn is_reporting(&self) -> bool {
        self.sink.is_some()
    }

    /// One more step, with no known total: "Booting the simulator".
    pub fn step(&self, message: impl Into<String>) {
        let Some(sink) = &self.sink else { return };
        let progress = {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            *last += 1.0;
            *last
        };
        sink(ProgressUpdate { progress, total: None, message: Some(message.into()) });
    }

    /// A named phase of a long tool.
    pub fn phase(&self, phase: Phase) {
        self.step(phase.message());
    }

    /// `done` of `total`. A value that does not increase is raised just
    /// above the last one, so clients never see progress go back.
    pub fn report(&self, done: f64, total: Option<f64>, message: Option<String>) {
        let Some(sink) = &self.sink else { return };
        let progress = {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            let next = if done > *last { done } else { *last + 0.001 };
            *last = next;
            next
        };
        sink(ProgressUpdate { progress, total, message });
    }
}

/// Result of a tool handler.
pub type ToolResult<T> = Result<T, FiosError>;

/// One async method per tool. Arguments are already validated against the
/// tool's input schema and decoded; rules the schema cannot say (`seconds`
/// 1 to 1800, `size` 0 to 8, durations, grant names) are the backend's to
/// check, with `FiosError::InvalidArguments` and Swift's messages.
///
/// Implementations must not print to stdout and must run every process
/// through `fios_host::shell::run`, so dropping the future (MCP
/// cancellation) stops the work.
pub trait ToolBackend: Send + Sync + 'static {
    type Status: Serialize + Send;
    type Profile: Serialize + Send;
    type Slim: Serialize + Send;
    type Off: Serialize + Send;
    type Measure: Serialize + Send;
    type Catalog: Serialize + Send;
    type Lease: Serialize + Send;
    type Release: Serialize + Send;
    type Leases: Serialize + Send;
    type Fold: Serialize + Send;
    type Heal: Serialize + Send;
    type Repairs: Serialize + Send;
    type Shot: Serialize + Send;
    type Run: Serialize + Send;
    type Apps: Serialize + Send;
    type Pool: Serialize + Send;
    type Doctor: Serialize + Send;

    fn status(&self, args: StatusArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Status>> + Send;
    fn profile(&self, args: ProfileArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Profile>> + Send;
    /// Long: reboots a booted simulator. Report [`Phase::Slimming`] and [`Phase::Booting`].
    fn slim(&self, args: SlimArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Slim>> + Send;
    fn off(&self, args: OffArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Off>> + Send;
    fn measure(&self, args: MeasureArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Measure>> + Send;
    fn catalog(&self, args: CatalogArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Catalog>> + Send;
    /// Long: may wait in the queue or for memory, boot or create a simulator.
    /// A refusal is an `Ok` output with status "refused", as in Swift.
    fn lease(&self, args: LeaseArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Lease>> + Send;
    fn release(&self, args: ReleaseArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Release>> + Send;
    fn leases(&self, args: LeasesArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Leases>> + Send;
    /// Folds or turns a simulator that folds, and reads its state.
    fn fold(&self, args: FoldArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Fold>> + Send;
    /// Long: follows the log for `seconds`. Report each repair with [`Progress::step`].
    fn heal(&self, args: HealArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Heal>> + Send;
    fn repairs(&self, args: RepairsArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Repairs>> + Send;
    /// Long: boot, install, launch, settle, read the tree.
    fn shot(&self, args: ShotArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Shot>> + Send;
    /// Long: lease, build (cache miss), slim, install, launch.
    fn run(&self, args: RunArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Run>> + Send;
    fn apps(&self, args: AppsArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Apps>> + Send;
    /// Long: boots up to `size` simulators.
    fn pool(&self, args: PoolArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Pool>> + Send;
    fn doctor(&self, args: DoctorArgs, cx: ToolContext) -> impl Future<Output = ToolResult<Self::Doctor>> + Send;
    /// What the simulators use now and what fast-ios saves, as the
    /// `savings` object [`crate::tools::dispatch`] adds to the results of
    /// [`crate::tools::WITH_SAVINGS`]. Read on this Mac in the calling
    /// process, like lanes. The default (no engine) is null: no field.
    fn savings(&self, cx: ToolContext) -> impl Future<Output = ToolResult<serde_json::Value>> + Send {
        let _ = cx;
        async { Ok(serde_json::Value::Null) }
    }
    /// The lane tools. Lanes are processes on this Mac, so a backend runs
    /// them in the calling process; only the lease behind `lane_start`
    /// without a simulator goes through [`ToolBackend::lease`]. The default
    /// refuses, for backends with no engine (stubs, test fakes).
    fn lane(&self, call: LaneCall, cx: ToolContext) -> impl Future<Output = ToolResult<serde_json::Value>> + Send {
        let _ = (call, cx);
        async { Err(FiosError::app("Lanes are not available here: run `fast-ios lane` or the fast-ios MCP server.")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_only_increases() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let p = Progress::new(move |u| s.lock().unwrap().push(u.progress));
        p.phase(Phase::Booting);
        p.report(5.0, Some(10.0), None);
        p.report(3.0, Some(10.0), None);
        p.step("more");
        let v = seen.lock().unwrap().clone();
        assert!(v.windows(2).all(|w| w[1] > w[0]), "{v:?}");
        Progress::none().phase(Phase::Installing);
    }
}
