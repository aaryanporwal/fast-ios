//! The seam between the daemon and the engine crates.
//!
//! The daemon owns sockets, connections, cancellation, the event bus, the
//! world model and the schedule; the [`Engine`] does the simulator work.
//! [`crate::stub::MemoryEngine`] implements it in memory today; the next
//! wave implements it over fios-sim, fios-lease, fios-shot and fios-ops.
//!
//! # Rules for implementations
//!
//! - **Cancel-safe.** The daemon drops a request's future when its client
//!   cancels or disconnects, and at shutdown. Dropping must leave state
//!   consistent: hold claims in guards that undo them on drop (a
//!   preparing lease, a half-written profile), and spawn tools with
//!   `fios_host::shell::run`, which kills them when dropped.
//! - **Not `Send`.** The daemon runs on one thread (a `LocalSet`), so
//!   futures may hold `Rc`/`RefCell` across awaits. [`Cx`] itself is `Send`,
//!   for engines that hand work to `tokio::spawn`.
//! - **Push events.** Report what changed with [`Cx::emit`] (leases,
//!   slimming, repairs); the world model adds simulator appear/boot/stop
//!   events itself from [`Engine::scan`].
//! - **Answer from memory where possible.** [`Cx::world`] is the daemon's
//!   view from the last scan; `status` should not run simctl.

use std::path::PathBuf;
use std::sync::Arc;

use fios_core::model::{MemoryStatus, PoolDevice};
use fios_core::{FiosError, Result};
use fios_proto::event::{Event, LeaseEndReason, SimulatorMemory};
use fios_proto::handshake::ClientInfo;
use fios_proto::message::Progress;
use fios_proto::request::*;
use fios_proto::response::*;
use fios_proto::view::{LeaseView, SimulatorView, WorldSnapshot};
use tokio::sync::mpsc;

use crate::bus::EventSink;
use crate::world::WorldHandle;

/// One client connection, as the engine sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectionInfo {
    /// Unique within a daemon instance.
    pub id: u64,
    pub client: ClientInfo,
}

/// Where a running request reports its steps (`ServerMessage::Progress`).
#[derive(Clone, Debug)]
pub struct ProgressSink {
    tx: mpsc::UnboundedSender<Progress>,
}

impl ProgressSink {
    pub fn new(tx: mpsc::UnboundedSender<Progress>) -> Self {
        Self { tx }
    }

    pub fn send(&self, p: Progress) {
        let _ = self.tx.send(p);
    }
}

/// Everything an engine call may need from the daemon.
#[derive(Clone)]
pub struct Cx {
    events: EventSink,
    world: WorldHandle,
    progress: Option<ProgressSink>,
    connection: Option<Arc<ConnectionInfo>>,
    request_id: Option<u64>,
}

impl Cx {
    pub(crate) fn new(events: EventSink, world: WorldHandle) -> Self {
        Self { events, world, progress: None, connection: None, request_id: None }
    }

    pub(crate) fn for_request(
        &self,
        connection: Arc<ConnectionInfo>,
        request_id: u64,
        progress: Option<ProgressSink>,
    ) -> Self {
        Self {
            events: self.events.clone(),
            world: self.world.clone(),
            progress,
            connection: Some(connection),
            request_id: Some(request_id),
        }
    }

    /// A context outside any daemon: events are dropped and the world is
    /// empty. For engine unit tests.
    pub fn detached() -> Self {
        Self::new(EventSink::discard(), WorldHandle::default())
    }

    /// A context with a given world and event sink, for engine tests.
    pub fn with(events: EventSink, world: WorldHandle) -> Self {
        Self::new(events, world)
    }

    pub fn emit(&self, event: Event) {
        self.events.emit(event);
    }

    pub fn events(&self) -> &EventSink {
        &self.events
    }

    /// A step for the client that asked (ignored for background work).
    pub fn progress(&self, p: Progress) {
        if let Some(s) = &self.progress {
            s.send(p);
        }
    }

    /// A line for the client that asked, as the CLI would print to stderr.
    pub fn say(&self, message: impl Into<String>) {
        self.progress(Progress::message(message));
    }

    /// The connection that asked; None for background work.
    pub fn connection(&self) -> Option<&ConnectionInfo> {
        self.connection.as_deref()
    }

    pub fn request_id(&self) -> Option<u64> {
        self.request_id
    }

    /// The daemon's world model as of the last scan.
    pub fn world(&self) -> WorldSnapshot {
        self.world.snapshot()
    }

    pub fn world_handle(&self) -> &WorldHandle {
        &self.world
    }

    /// Tell the world model a simulator is about to stop on purpose, so its
    /// stop is reported as expected rather than as a crash.
    pub fn expect_shutdown(&self, udid: &str) {
        self.world.expect_shutdown(udid);
    }

    /// Ask the world model to re-scan soon (after changing simulators).
    pub fn request_refresh(&self) {
        self.world.request_refresh();
    }
}

/// What `scan` saw: every simulator in the watched sets, plus what the
/// engine knows about each (light, leased, memory), leases and memory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorldScan {
    pub simulators: Vec<SimulatorView>,
    pub leases: Vec<LeaseView>,
    pub pool: Vec<PoolDevice>,
    pub memory: Option<MemoryStatus>,
}

/// A device folder that appeared in a watched device set (Watcher.swift's
/// `NewDevice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDevice {
    pub udid: String,
    /// `<set>/<UDID>`.
    pub folder: PathBuf,
    pub device_set: PathBuf,
    /// device.plist said `state` 1: it has never been started, so its
    /// overrides can be written before the first boot.
    pub is_shutdown: bool,
}

/// One memory reading: the Mac's memory and each booted simulator's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryReading {
    pub memory: MemoryStatus,
    pub simulators: Vec<SimulatorMemory>,
}

/// A lease the engine ended, so the daemon can report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedLease {
    pub udid: String,
    pub owner: String,
    pub reason: LeaseEndReason,
}

fn unsupported(what: &str) -> FiosError {
    FiosError::with_next_step(
        "internal",
        format!("This fast-ios daemon cannot {what} yet."),
        "Run the command with FASTIOS_DAEMON=off to use direct mode.",
    )
}

/// The simulator work behind every request and every background job.
///
/// Every method has a default: requests answer "not supported" and
/// background hooks do nothing, so an engine can grow one method at a time.
#[allow(async_fn_in_trait)]
pub trait Engine: 'static {
    // MARK: lifecycle

    /// Once, before the socket opens: rebuild state from disk (leases.json,
    /// state.json, pool.json) and anything else that survives a restart.
    async fn startup(&self, cx: &Cx) -> Result<()> {
        let _ = cx;
        Ok(())
    }

    /// Once, at shutdown, after requests were drained or cancelled: persist
    /// what must survive.
    async fn shutdown(&self, cx: &Cx) {
        let _ = cx;
    }

    /// A client connection closed (or crashed). End every lease bound to it
    /// (`LeaseBind::Connection`) and report them; the daemon publishes a
    /// `LeaseReleased { reason: ConnectionClosed }` for each one returned.
    async fn connection_closed(&self, cx: &Cx, connection: &ConnectionInfo) -> Vec<EndedLease> {
        let _ = (cx, connection);
        Vec::new()
    }

    // MARK: requests

    async fn status(&self, cx: &Cx, p: StatusParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("report status"))
    }
    async fn leases(&self, cx: &Cx, p: DeviceSetParams) -> Result<LeaseList> {
        let _ = (cx, p);
        Err(unsupported("list leases"))
    }
    async fn lease_acquire(&self, cx: &Cx, p: LeaseAcquireParams) -> Result<LeaseGrant> {
        let _ = (cx, p);
        Err(unsupported("lease simulators"))
    }
    async fn lease_release(&self, cx: &Cx, p: LeaseReleaseParams) -> Result<LeaseReleaseOutcome> {
        let _ = (cx, p);
        Err(unsupported("release leases"))
    }
    async fn lease_renew(&self, cx: &Cx, p: LeaseRenewParams) -> Result<LeaseRenewOutcome> {
        let _ = (cx, p);
        Err(unsupported("renew leases"))
    }
    async fn pool_get(&self, cx: &Cx, p: DeviceSetParams) -> Result<PoolReport> {
        let _ = (cx, p);
        Err(unsupported("report the pool"))
    }
    async fn pool_set(&self, cx: &Cx, p: PoolSetParams) -> Result<PoolReport> {
        let _ = (cx, p);
        Err(unsupported("change the pool"))
    }
    async fn slim(&self, cx: &Cx, p: SlimParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("make simulators light"))
    }
    async fn off(&self, cx: &Cx, p: OffParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("make simulators full"))
    }
    async fn shutdown_simulator(&self, cx: &Cx, p: ShutdownParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("shut simulators down"))
    }
    /// Start a simulator and wait until it is up. The world model reports
    /// the boot from its next scan.
    async fn boot(&self, cx: &Cx, p: BootParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("start simulators"))
    }
    async fn run(&self, cx: &Cx, p: RunParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("run apps"))
    }
    async fn shot(&self, cx: &Cx, p: ShotParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("take screenshots"))
    }
    /// Long-running: report each heal event with [`Cx::progress`] (the line
    /// `heal --json` prints) and return the summary.
    async fn heal(&self, cx: &Cx, p: HealParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("heal"))
    }
    async fn repairs(&self, cx: &Cx, p: RepairsParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("list repairs"))
    }
    async fn savings(&self, cx: &Cx, p: SavingsParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("report savings"))
    }
    async fn measure(&self, cx: &Cx, p: MeasureParams) -> Result<Output> {
        let _ = (cx, p);
        Err(unsupported("measure simulators"))
    }

    // MARK: the world model and the helper's jobs (AutoMode.runAgent)

    /// Every simulator in the watched sets, with what the engine knows
    /// about each. Runs every `Schedule::refresh`, after file-system
    /// changes and after mutating requests. The daemon diffs consecutive
    /// scans into simulator events.
    async fn scan(&self, cx: &Cx) -> Result<WorldScan> {
        let _ = cx;
        Ok(WorldScan::default())
    }

    /// A new device folder appeared (DeviceSetWatcher's `onNew`): make it
    /// light before its first boot when it is still shut down.
    async fn new_device(&self, cx: &Cx, device: NewDevice) -> Result<()> {
        let _ = (cx, device);
        Ok(())
    }

    /// Every `Schedule::restore_light` and once at start
    /// (`keepRecordedLight` → `restoreLostLight`): rewrite overrides macOS
    /// deleted, make recorded simulators running full light in place.
    async fn restore_lost_light(&self, cx: &Cx, scan: &WorldScan) -> Result<()> {
        let _ = (cx, scan);
        Ok(())
    }

    /// `lightenWhenStopped`: simulators that were running at `fast-ios on`
    /// become light the moment they stop. Return true while some are still
    /// pending, so the daemon checks every `Schedule::pending_fast`.
    async fn apply_pending(&self, cx: &Cx, scan: &WorldScan) -> Result<bool> {
        let _ = (cx, scan);
        Ok(false)
    }

    /// `trimPool`: shut down free pool simulators not worth their memory.
    async fn trim_pool(&self, cx: &Cx) -> Result<()> {
        let _ = cx;
        Ok(())
    }

    /// End leases whose time to live passed or whose owner process exited.
    /// The daemon publishes a `LeaseReleased` for each one returned, so do
    /// not emit those yourself.
    async fn reap_leases(&self, cx: &Cx) -> Result<Vec<EndedLease>> {
        let _ = cx;
        Ok(Vec::new())
    }

    /// Every `Schedule::memory_sample`: the Mac's memory and each booted
    /// simulator's footprint. The daemon stores it in the world model and
    /// publishes `MemorySample`. None skips this round.
    async fn sample_memory(&self, cx: &Cx) -> Result<Option<MemoryReading>> {
        let _ = cx;
        Ok(None)
    }

    /// Whether to follow this simulator's log and heal its apps
    /// (`healRunning`: booted and recorded light).
    fn wants_heal(&self, simulator: &SimulatorView) -> bool {
        let _ = simulator;
        false
    }

    /// Heals every user app on one booted simulator until the future is
    /// dropped (when the simulator stops) or returns. Report repairs with
    /// `Event::Repair`.
    async fn heal_simulator(&self, cx: &Cx, simulator: SimulatorView) -> Result<()> {
        let _ = (cx, simulator);
        std::future::pending::<()>().await;
        Ok(())
    }
}

/// Runs one request against the engine. Daemon-level requests (ping,
/// subscribe, unsubscribe, shutdown_daemon) never reach here.
pub(crate) async fn dispatch<E: Engine>(engine: &E, cx: &Cx, request: Request) -> Result<Response> {
    Ok(match request {
        Request::Status(p) => Response::Status(engine.status(cx, p).await?),
        Request::Leases(p) => Response::Leases(engine.leases(cx, p).await?),
        Request::LeaseAcquire(p) => Response::LeaseAcquired(engine.lease_acquire(cx, p).await?),
        Request::LeaseRelease(p) => Response::LeaseReleased(engine.lease_release(cx, p).await?),
        Request::LeaseRenew(p) => Response::LeaseRenewed(engine.lease_renew(cx, p).await?),
        Request::PoolGet(p) => Response::Pool(engine.pool_get(cx, p).await?),
        Request::PoolSet(p) => Response::Pool(engine.pool_set(cx, p).await?),
        Request::Slim(p) => Response::Slim(engine.slim(cx, p).await?),
        Request::Off(p) => Response::Off(engine.off(cx, p).await?),
        Request::Shutdown(p) => Response::Shutdown(engine.shutdown_simulator(cx, p).await?),
        Request::Boot(p) => Response::Boot(engine.boot(cx, p).await?),
        Request::Run(p) => Response::Run(engine.run(cx, p).await?),
        Request::Shot(p) => Response::Shot(engine.shot(cx, p).await?),
        Request::Heal(p) => Response::Heal(engine.heal(cx, p).await?),
        Request::Repairs(p) => Response::Repairs(engine.repairs(cx, p).await?),
        Request::Savings(p) => Response::Savings(engine.savings(cx, p).await?),
        Request::Measure(p) => Response::Measure(engine.measure(cx, p).await?),
        Request::Ping | Request::Subscribe(_) | Request::Unsubscribe(_) | Request::ShutdownDaemon(_) => {
            return Err(FiosError::internal(format!("{} is answered by the daemon itself", request.method())));
        }
    })
}
