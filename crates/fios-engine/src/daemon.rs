//! [`FiosEngine`]: the [`fios_daemon::Engine`] the daemon runs, over the
//! engine crates.
//!
//! Requests call the same library functions the MCP tools and `--json`
//! call in direct mode (fios-sim `commands`, fios-lease `commands`,
//! fios-ops `run` and `healer`, fios-shot `shot`), so the [`Output`] of each
//! is the object the matching tool returns. The background jobs are the
//! Swift helper's (`fast-ios _agent`: AutoMode, Helper, PoolTrimmer,
//! Watcher), through fios-ops [`Helper`]:
//!
//! | Daemon hook | Helper behaviour |
//! |---|---|
//! | `new_device` | [`Helper::on_new_device`]: general profile before the first start |
//! | `restore_lost_light` | [`Helper::restore_lost_light`] |
//! | `apply_pending` | [`Helper::lighten_stopped`] |
//! | `trim_pool` | [`Helper::trim_pool`] with [`LeaseTrimmer`] (fios-lease `trim_idle`) |
//! | `wants_heal` / `heal_simulator` | `healRunning`: booted, recorded light, [`healer::run_for_user_apps`] |
//! | `reap_leases` | `LeaseState::reap` with process liveness |
//!
//! Leases stay in `leases.json` under its lock, so direct-mode processes
//! keep working beside the daemon. A lease bound to a connection gets the
//! client's process as its owner process (a daemon restart falls back to
//! that process's lifetime) and is released when the connection closes.
//! Lease work dropped mid-way (a cancelled request) is cleaned up by
//! [`leases::Work`]: the last lease request out removes the claims and
//! queue tickets this daemon left behind.
//!
//! Every request runs on its device set (`deviceSet`, else the daemon's
//! `--set`) through `fios_sim::simctl::with_device_set_override`, never the
//! environment.
//!
//! # Public API
//!
//! ```text
//! FiosEngine::new(device_set: Option<String>) -> FiosEngine
//! FiosEngine::with_memory(self, MemoryStatus) -> FiosEngine   (tests: pin the Mac's memory)
//! FiosEngine::device_set(&self) -> Option<&str>
//! engine() -> FiosEngine                                       (the default set)
//! config(device_set: Option<&str>) -> DaemonConfig             (`fast-ios daemon [--set]`)
//! run(device_set: Option<String>) -> Result<Exit>               (serve until SIGTERM/SIGINT)
//! LeaseTrimmer                                                 (fios-ops PoolTrimmer over fios-lease)
//! ```

mod leases;
mod outputs;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use fios_core::catalog;
use fios_core::model::{Lease, LeaseStatus, MemoryStatus, SimDevice, SimMeasurement};
use fios_core::{FiosError, Result, SCHEMA_VERSION};
use fios_daemon::{ConnectionInfo, Cx, DaemonConfig, EndedLease, Engine, Exit, MemoryReading, NewDevice, WorldScan};
use fios_host::shell::BoxFuture;
use fios_lease::commands::{self as lease_commands, LeaseInput, PoolInput};
use fios_lease::{Decision, manager, store};
use fios_ops::auto_mode::{Helper, HelperEvent, PoolTrimmer};
use fios_ops::heal_store::HealEvent;
use fios_ops::healer::{self, HealOptions};
use fios_ops::{run as run_op, watcher};
use fios_proto::event::{Event, LeaseEndReason, LogLevel, RepairOutcome, SimulatorMemory, SlimReason};
use fios_proto::message::Progress;
use fios_proto::request::*;
use fios_proto::response::*;
use fios_proto::view::{BoundTo, PoolConfig as PoolView, SimulatorView};
use fios_sim::{Log, commands as sim_commands, disabled_store, measure, pending_light, simctl, state_store};
use serde::Serialize;

use leases::{Bind, Known, Work};

pub use outputs::{
    HealAllOutput, MeasureAllOutput, MeasuredSimulator, PowerOutput, SavingsOutput, SavingsTotal, SimulatorSaving,
};

/// A heal run without a time limit lasts this long at most.
const HEAL_UNTIL_CANCELLED: u64 = 365 * 24 * 3600;

/// The engine over fios-sim, fios-lease, fios-shot and fios-ops. Cheap to
/// clone; clones share state. `Send`, so it can be built on one thread and
/// served on another.
#[derive(Clone)]
pub struct FiosEngine {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    /// The daemon's `--set`; None: the default set.
    device_set: Option<String>,
    /// The Mac's memory as the lease admission sees it, when pinned.
    memory: Option<MemoryStatus>,
    /// A lease ends once its simulator has been off this long.
    off_limit: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
pub(crate) struct State {
    /// Leases bound to a connection, by the udid they are stored under.
    bindings: HashMap<String, Binding>,
    /// Simulators fast-ios recorded as light (state.json), at the last scan.
    recorded: BTreeSet<String>,
    /// Each booted simulator's memory at the last sample.
    measured: BTreeMap<String, SimMeasurement>,
    /// Leases reported so far.
    known: Known,
    /// Leased simulators that are off, and since when.
    off: leases::OffTimes,
    /// Lease work in flight, and whether one was dropped mid-way.
    in_flight: u32,
    orphaned: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Binding {
    connection: u64,
    bound_to: BoundTo,
}

impl Inner {
    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The app-cache options of a `run` or `shot` request, as the engine takes them.
fn cache_input(p: &AppCacheParams) -> fios_cache::apps::CacheInput {
    fios_cache::apps::CacheInput {
        build: p.build.clone(),
        built_app: p.built_app.clone(),
        configuration: p.configuration.clone(),
        variant: p.variant.clone(),
        build_timeout: p.build_timeout_seconds.map(|s| format!("{s}s")),
    }
}

/// The engine for the default device set.
pub fn engine() -> FiosEngine {
    FiosEngine::new(None)
}

/// The daemon's configuration for `fast-ios daemon [--set <path>]`: the
/// socket, the watched device sets, and MCP over HTTP on 127.0.0.1 (port
/// `FASTIOS_MCP_PORT`, default [`crate::mount::DEFAULT_PORT`]; `off` or `0`
/// turns it off).
pub fn config(device_set: Option<&str>) -> DaemonConfig {
    let config = DaemonConfig::from_environment(device_set.map(std::path::Path::new));
    match mcp_port(std::env::var("FASTIOS_MCP_PORT").ok().as_deref()) {
        Some(port) => config.with_mount(crate::mount::mcp_http(port)),
        None => config,
    }
}

/// `FASTIOS_MCP_PORT`: unset or unreadable means the default port.
fn mcp_port(value: Option<&str>) -> Option<u16> {
    match value.map(str::trim) {
        None | Some("") => Some(crate::mount::DEFAULT_PORT),
        Some("off" | "0") => None,
        Some(v) => Some(v.parse().unwrap_or(crate::mount::DEFAULT_PORT)),
    }
}

/// `fast-ios daemon`: serves the socket with a [`FiosEngine`] until SIGTERM
/// or SIGINT (or a client asks it to stop).
pub async fn run(device_set: Option<String>) -> Result<Exit> {
    let config = config(device_set.as_deref());
    fios_daemon::run(config, FiosEngine::new(device_set)).await
}

impl FiosEngine {
    pub fn new(device_set: Option<String>) -> Self {
        let device_set = device_set.filter(|s| !s.is_empty());
        Self {
            inner: Arc::new(Inner {
                device_set,
                memory: None,
                off_limit: leases::OFF_LIMIT,
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Lease admission and memory samples see `memory` instead of the
    /// Mac's (tests).
    pub fn with_memory(self, memory: MemoryStatus) -> Self {
        let (device_set, off_limit) = (self.inner.device_set.clone(), self.inner.off_limit);
        Self {
            inner: Arc::new(Inner { device_set, memory: Some(memory), off_limit, state: Mutex::new(State::default()) }),
        }
    }

    /// Ends leases once their simulator has been off for `limit` instead of
    /// 10 minutes (tests).
    pub fn with_off_limit(self, off_limit: Duration) -> Self {
        let (device_set, memory) = (self.inner.device_set.clone(), self.inner.memory.clone());
        Self { inner: Arc::new(Inner { device_set, memory, off_limit, state: Mutex::new(State::default()) }) }
    }

    /// The daemon's own device set (`--set`); None for the default set.
    pub fn device_set(&self) -> Option<&str> {
        self.inner.device_set.as_deref()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state()
    }

    /// The device set override for a request: its own set (expanded and
    /// created, as `--set` does), else the daemon's.
    fn set_for(&self, requested: Option<&str>) -> Option<String> {
        match requested.filter(|s| !s.is_empty()) {
            Some(set) => {
                let path = fios_host::paths::expand_tilde(set);
                if let Err(e) = std::fs::create_dir_all(&path) {
                    tracing::warn!("could not create the device set {}: {e}", path.display());
                }
                Some(path.display().to_string())
            }
            None => self.inner.device_set.clone(),
        }
    }

    /// Runs `fut` on a device set (raw override, as `device_set_override`
    /// gives it) with the pinned memory, if any.
    /// The work is boxed: engine futures are large, and a request's future
    /// is polled on the daemon's one thread.
    async fn scoped_raw<F: Future>(&self, set: Option<String>, fut: F) -> F::Output {
        let fut = Box::pin(simctl::with_device_set_override(set, Box::pin(fut)));
        match &self.inner.memory {
            Some(m) => fios_lease::with_memory(m.clone(), fut).await,
            None => fut.await,
        }
    }

    /// Runs `fut` on the request's device set.
    async fn scoped<F: Future>(&self, requested: Option<&str>, fut: F) -> F::Output {
        let set = self.set_for(requested);
        self.scoped_raw(set, fut).await
    }

    /// The helper, its lines going to the event stream as `log` events.
    fn helper(&self, cx: &Cx) -> Helper {
        let cx = cx.clone();
        Helper::new(Arc::new(move |e: HelperEvent| {
            if let Some(line) = e.log_line() {
                log_line(&cx, &line);
            }
        }))
    }

    fn release_binding(&self, udid: &str) {
        let mut st = self.state();
        st.bindings.remove(udid);
        st.known.remove(udid);
    }

    /// Lease views of `set` (the lease table's key: "" for the default set).
    fn lease_views(&self, set: &str, names: &BTreeMap<String, String>) -> Vec<fios_proto::view::LeaseView> {
        let now = leases::now();
        leases::table()
            .values()
            .filter(|l| l.device_set == set && !leases::held_by_daemon(l))
            .map(|l| leases::view(&self.inner, l, names.get(&l.udid).cloned(), now))
            .collect()
    }

    /// Ends leases whose simulator has been off for the limit. The world
    /// says which are off; simctl is asked again right before one ends, so a
    /// simulator that is starting keeps its lease.
    async fn end_stopped_leases(&self, cx: &Cx) -> Result<Vec<Lease>> {
        let table = leases::table();
        let off: BTreeSet<String> = cx
            .world()
            .simulators
            .into_iter()
            .filter(|s| s.state == "Shutdown")
            .filter(|s| {
                table.get(&s.udid).is_some_and(|l| l.status == LeaseStatus::Ready && !leases::held_by_daemon(l))
            })
            .map(|s| s.udid)
            .collect();
        let limit = self.inner.off_limit;
        let due = self.state().off.due(&off, std::time::Instant::now(), limit);
        let mut ended = Vec::new();
        for udid in due {
            let Some(lease) = table.get(&udid) else { continue };
            let device = self.scoped_raw(Some(lease.device_set.clone()), simctl::device(&udid)).await;
            self.state().off.forget(&udid);
            if !device.is_ok_and(|d| d.state == "Shutdown") {
                continue;
            }
            let minutes = (limit.as_secs() / 60) as i64;
            ended.extend(store::with_lock(|s| {
                // Renewed or leased again while simctl answered: it stays.
                if s.leases.get(&udid) != Some(lease) {
                    return None;
                }
                s.end_stopped(&udid, leases::now(), minutes)
            })?);
        }
        Ok(ended)
    }

    /// Free booted pool simulators of the current set.
    async fn free_pool(&self) -> Vec<String> {
        let booted: BTreeSet<String> = simctl::list_devices()
            .await
            .map(|d| d.into_iter().filter(SimDevice::is_booted).map(|d| d.udid).collect())
            .unwrap_or_default();
        let set = fios_lease::current_set();
        let table = store::load();
        table
            .pool
            .values()
            .filter(|p| p.device_set == set && !p.draining && booted.contains(&p.udid))
            .filter(|p| !table.leases.contains_key(&p.udid))
            .map(|p| p.udid.clone())
            .collect()
    }

    /// Reports leases that changed in the table since the last look.
    fn report_lease_changes(&self, cx: &Cx, table: &BTreeMap<String, fios_core::model::Lease>) {
        let now = leases::now();
        let changes = {
            let mut st = self.state();
            let look = st.in_flight == 0;
            st.known.update(table, look, now)
        };
        for (l, reason) in changes.ended {
            self.state().bindings.remove(&l.udid);
            cx.emit(Event::LeaseReleased { udid: l.udid, owner: l.owner, reason });
        }
        for l in changes.appeared {
            let bound_to = leases::bound_to(&self.inner, &l);
            cx.emit(Event::LeaseAcquired { udid: l.udid, owner: l.owner, bound_to, expires_at: l.expires_at });
        }
    }

    /// Records a lease this daemon granted: its binding, and that it was
    /// reported.
    fn granted(&self, cx: &Cx, lease: &fios_core::model::Lease, bind: &Bind) {
        {
            let mut st = self.state();
            if let Some(connection) = bind.connection {
                st.bindings.insert(lease.udid.clone(), Binding { connection, bound_to: bind.bound_to.clone() });
            }
            st.known.insert(lease.clone());
        }
        cx.emit(Event::LeaseAcquired {
            udid: lease.udid.clone(),
            owner: lease.owner.clone(),
            bound_to: bind.bound_to.clone(),
            expires_at: lease.expires_at,
        });
    }
}

/// A helper line as a `log` event, attributed to the simulator it starts
/// with (`<udid>: what happened`).
fn log_line(cx: &Cx, line: &str) {
    let udid = line.split_once(": ").map(|(u, _)| u).filter(|u| fios_host::process::is_uuid(u));
    cx.events().log(LogLevel::Info, line, udid);
}

fn output<T: Serialize>(v: &T) -> Result<Output> {
    Ok(Output(fios_core::json::to_value(v)?))
}

fn seconds(s: u64) -> String {
    format!("{s}s")
}

/// The simulator a view describes, as simctl lists it.
fn device_of(s: &SimulatorView) -> SimDevice {
    SimDevice {
        udid: s.udid.clone(),
        name: s.name.clone(),
        state: s.state.clone(),
        is_available: s.is_available,
        runtime_identifier: s.runtime_identifier.clone(),
        device_type_identifier: s.device_type_identifier.clone(),
    }
}

fn slimmable_off(udid: &str) -> usize {
    disabled_store::disabled_labels(udid).iter().filter(|l| catalog::is_slimmable(l)).count()
}

fn repair_outcome(event: &str) -> Option<RepairOutcome> {
    match event {
        "repaired" => Some(RepairOutcome::Repaired),
        "repair-failed" => Some(RepairOutcome::RepairFailed),
        "cap-reached" => Some(RepairOutcome::CapReached),
        "ignored" => Some(RepairOutcome::Ignored),
        _ => None,
    }
}

/// A heal event as the daemon's `repair` event; None for "healing" and
/// "stopped".
fn repair_event(e: &HealEvent) -> Option<Event> {
    Some(Event::Repair {
        udid: e.udid.clone(),
        bundle_identifier: e.bundle_identifier.clone(),
        outcome: repair_outcome(&e.event)?,
        label: e.label.clone(),
        mach_service: e.mach_service.clone(),
        process: e.process.clone(),
        why: e.why.clone(),
        repair_ms: e.repair_ms.and_then(|ms| u64::try_from(ms).ok()),
    })
}

fn pool_view(c: &fios_lease::PoolConfig) -> PoolView {
    PoolView {
        size: u32::try_from(c.size.max(0)).unwrap_or(u32::MAX),
        idle_minutes: c.idle_minutes.and_then(|m| u32::try_from(m).ok()),
    }
}

/// [`PoolTrimmer`] over fios-lease's idle trim (Swift's
/// `LeaseManager.trimIdle`, which the helper's PoolTrimmer called once a
/// minute), and once an hour its deleting of old leftovers. Keeps what each
/// trim shut down and deleted.
#[derive(Default)]
pub struct LeaseTrimmer {
    decisions: Mutex<Vec<Decision>>,
    deleted: Mutex<Vec<String>>,
}

impl LeaseTrimmer {
    /// What the trims so far shut down, emptied.
    pub fn take(&self) -> Vec<Decision> {
        std::mem::take(&mut *self.decisions.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// UDIDs of the leftovers the trims so far deleted, emptied.
    pub fn take_deleted(&self) -> Vec<String> {
        std::mem::take(&mut *self.deleted.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl PoolTrimmer for LeaseTrimmer {
    fn trim_idle<'a>(&'a self, log: Log<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let d = manager::trim_idle(log).await;
            self.decisions.lock().unwrap_or_else(|e| e.into_inner()).extend(d);
            let gone = fios_lease::leftovers::sweep_hourly(log).await;
            self.deleted.lock().unwrap_or_else(|e| e.into_inner()).extend(gone);
        })
    }
}

impl Engine for FiosEngine {
    // MARK: lifecycle

    async fn startup(&self, cx: &Cx) -> Result<()> {
        let _ = cx;
        let table = leases::table();
        self.state().known.reset(&table);
        let watched: Vec<String> = match &self.inner.device_set {
            Some(set) => vec![set.clone()],
            None => watcher::default_set_folders().iter().map(|f| f.display().to_string()).collect(),
        };
        tracing::info!("fast-ios daemon engine started; watching {}", watched.join(", "));
        Ok(())
    }

    async fn shutdown(&self, cx: &Cx) {
        let _ = cx;
        // Everything that must survive is on disk already (leases.json,
        // state.json, pool.json). Connection-bound leases keep their
        // client's process as owner, so they live on with the client.
        tracing::info!(bound = self.state().bindings.len(), "engine stopped");
    }

    async fn connection_closed(&self, cx: &Cx, connection: &ConnectionInfo) -> Vec<EndedLease> {
        let _ = cx;
        let udids: Vec<String> = {
            let mut st = self.state();
            let udids: Vec<String> =
                st.bindings.iter().filter(|(_, b)| b.connection == connection.id).map(|(u, _)| u.clone()).collect();
            for u in &udids {
                st.bindings.remove(u);
                st.known.remove(u);
            }
            udids
        };
        let mut ended = Vec::new();
        for udid in udids {
            let Some(lease) = leases::table().remove(&udid) else { continue };
            let log = |l: &str| tracing::info!(udid = %udid, "{l}");
            let released = self.scoped_raw(Some(lease.device_set.clone()), manager::release(&udid, false, &log)).await;
            match released {
                Ok(true) => ended.push(EndedLease {
                    udid: udid.clone(),
                    owner: lease.owner.clone(),
                    reason: LeaseEndReason::ConnectionClosed,
                }),
                Ok(false) => {}
                Err(e) => tracing::warn!(udid = %udid, "could not release a lease of a closed connection: {e}"),
            }
        }
        ended
    }

    // MARK: requests

    async fn status(&self, cx: &Cx, p: StatusParams) -> Result<Output> {
        let own_set = p.device_set.as_deref().filter(|s| !s.is_empty()).is_none();
        if own_set && !p.refresh && cx.world_handle().scans() > 0 {
            let world = cx.world();
            let measured = self.state().measured.clone();
            let mut out = outputs::status_from_world(
                self.inner.device_set.clone(),
                &world.simulators,
                &state_store::load(),
                &measured,
            );
            fios_lease::status::annotate(&mut out);
            return output(&out);
        }
        if p.refresh {
            cx.request_refresh();
        }
        let out = self
            .scoped(p.device_set.as_deref(), async {
                let mut out = sim_commands::status().await?;
                fios_lease::status::annotate(&mut out);
                Ok::<_, FiosError>(out)
            })
            .await?;
        output(&out)
    }

    async fn leases(&self, cx: &Cx, p: DeviceSetParams) -> Result<LeaseList> {
        self.scoped(p.device_set.as_deref(), async {
            let out = lease_commands::leases().await?;
            let table = store::load();
            self.report_lease_changes(cx, &table.leases);
            let set = fios_lease::current_set();
            let names: BTreeMap<String, String> = simctl::list_devices()
                .await
                .map(|d| d.into_iter().map(|d| (d.udid, d.name)).collect())
                .unwrap_or_default();
            Ok(LeaseList {
                device_set: simctl::device_set(),
                leases: self.lease_views(&set, &names),
                pool: table.pool.values().filter(|d| d.device_set == set).cloned().collect(),
                queue: table
                    .queue
                    .iter()
                    .filter(|t| t.device_set.as_deref().is_none_or(|s| s == set))
                    .cloned()
                    .collect(),
                memory: Some(out.memory.clone()),
                output: Some(output(&out)?),
            })
        })
        .await
    }

    async fn lease_acquire(&self, cx: &Cx, p: LeaseAcquireParams) -> Result<LeaseGrant> {
        let bind = Bind::resolve(cx, &p.bind)?;
        let owner = bind.owner(p.owner.as_deref());
        let input = LeaseInput {
            app: p.app.clone(),
            keep: p.keep.clone(),
            full: p.full,
            runtime: p.runtime.clone(),
            device_type: p.device_type.clone(),
            ttl: p.ttl_seconds.map(seconds),
            owner: owner.clone(),
            pid: bind.owner_pid(),
            wait_for_memory: p.wait_seconds.map(seconds),
            timeout: None,
            need_mb: p.need_mb,
            reserve_mb: p.reserve_mb,
            max_pressure: p.max_pressure.clone(),
            allow_existing: p.allow_existing,
            udid: p.udid.clone(),
            environment: p.environment.clone(),
        };
        let work = Work::begin(&self.inner);
        let say = |l: &str| cx.say(l);
        let wait_cx = cx.clone();
        let wait_log: manager::SharedLog = Arc::new(move |l: &str| wait_cx.say(l));
        let out = self
            .scoped(p.device_set.as_deref(), manager::with_wait_log(wait_log, lease_commands::lease(&input, &say)))
            .await?;
        let grant = match out.udid.as_deref().filter(|_| out.status == "leased") {
            Some(udid) => {
                let lease = leases::apply_bind(udid, &bind, owner.as_deref())?.ok_or_else(|| {
                    FiosError::internal(format!("The lease on {udid} vanished right after it was granted."))
                })?;
                self.granted(cx, &lease, &bind);
                let mut out = out;
                out.owner = Some(lease.owner.clone());
                out.owner_pid = lease.owner_process.as_ref().map(|p| i64::from(p.pid));
                LeaseGrant {
                    status: GrantStatus::Leased,
                    output: output(&out)?,
                    lease: Some(lease),
                    bound_to: Some(bind.bound_to.clone()),
                }
            }
            None => LeaseGrant { status: GrantStatus::Refused, output: output(&out)?, lease: None, bound_to: None },
        };
        work.finish();
        Ok(grant)
    }

    async fn lease_release(&self, cx: &Cx, p: LeaseReleaseParams) -> Result<LeaseReleaseOutcome> {
        let table = leases::table();
        let udid = leases::lease_key(&table, &p.udid).unwrap_or_else(|| p.udid.clone());
        let lease = table.get(&udid).cloned();
        // Forget it first, so a scan meanwhile does not report it twice.
        self.release_binding(&udid);
        if p.shutdown {
            cx.expect_shutdown(&udid);
        }
        let say = |l: &str| cx.say(l);
        let out = self.scoped(p.device_set.as_deref(), lease_commands::release(&udid, p.shutdown, &say)).await?;
        let released = out.status == "released";
        if released {
            let owner = lease.map(|l| l.owner).unwrap_or_default();
            cx.emit(Event::LeaseReleased { udid: udid.clone(), owner, reason: LeaseEndReason::Released });
        }
        Ok(LeaseReleaseOutcome { udid, released, output: output(&out)? })
    }

    async fn lease_renew(&self, cx: &Cx, p: LeaseRenewParams) -> Result<LeaseRenewOutcome> {
        let now = leases::now();
        let not_leased = || {
            FiosError::invalid(store::stopped_lease(&p.udid).unwrap_or_else(|| format!("{} is not leased.", p.udid)))
        };
        let renewed = store::try_with_lock(|s| {
            let key = leases::lease_key(&s.leases, &p.udid).ok_or_else(not_leased)?;
            let l = s.leases.get_mut(&key).ok_or_else(not_leased)?;
            let ttl = match p.ttl_seconds {
                Some(t) => chrono::Duration::seconds(i64::try_from(t).unwrap_or(i64::MAX / 1000)),
                None => l.expires_at - l.leased_at,
            };
            l.expires_at = now + ttl;
            Ok(l.clone())
        })?;
        {
            let mut st = self.state();
            st.known.insert(renewed.clone());
            // Its holder still wants it: count the time it is off from now.
            st.off.forget(&renewed.udid);
        }
        cx.emit(Event::LeaseRenewed { udid: renewed.udid.clone(), expires_at: renewed.expires_at });
        Ok(LeaseRenewOutcome { udid: renewed.udid, expires_at: renewed.expires_at })
    }

    async fn pool_get(&self, _cx: &Cx, p: DeviceSetParams) -> Result<PoolReport> {
        self.scoped(p.device_set.as_deref(), async {
            let config = fios_lease::PoolConfig::load();
            Ok(PoolReport {
                config: pool_view(&config),
                free: self.free_pool().await,
                booted: Vec::new(),
                short_because: None,
                output: None,
            })
        })
        .await
    }

    async fn pool_set(&self, cx: &Cx, p: PoolSetParams) -> Result<PoolReport> {
        let work = Work::begin(&self.inner);
        let report = self
            .scoped(p.device_set.as_deref(), async {
                let Some(size) = p.size else {
                    // Only the idle limit: nothing to boot.
                    let mut config = fios_lease::PoolConfig::load();
                    if let Some(m) = p.idle_minutes {
                        if m < 1 {
                            return Err(FiosError::invalid(format!(
                                "idle must be at least 1m, such as 30m or 2h; got {m}m."
                            )));
                        }
                        config.idle_minutes = Some(i64::from(m));
                        config.save()?;
                    }
                    let out = serde_json::json!({
                        "schemaVersion": SCHEMA_VERSION,
                        "size": config.size,
                        "idleMinutes": config.idle_minutes,
                    });
                    return Ok(PoolReport {
                        config: pool_view(&config),
                        free: self.free_pool().await,
                        booted: Vec::new(),
                        short_because: None,
                        output: Some(Output(out)),
                    });
                };
                let input = PoolInput {
                    size: i64::from(size),
                    app: p.app.clone(),
                    full: p.full,
                    runtime: p.runtime.clone(),
                    device_type: p.device_type.clone(),
                    max_pressure: p.max_pressure.clone(),
                    timeout: p.wait_seconds.map(seconds),
                    idle: p.idle_minutes.map(|m| format!("{m}m")),
                };
                let say = |l: &str| cx.say(l);
                let out = lease_commands::pool(&input, &say).await?;
                Ok(PoolReport {
                    config: pool_view(&fios_lease::PoolConfig::load()),
                    free: out.free.clone(),
                    booted: out.booted.clone(),
                    short_because: out.short_because.clone(),
                    output: Some(output(&out)?),
                })
            })
            .await;
        work.finish();
        let report = report?;
        cx.emit(Event::PoolChanged { config: report.config.clone(), free: report.free.clone() });
        Ok(report)
    }

    async fn slim(&self, cx: &Cx, p: SlimParams) -> Result<Output> {
        self.scoped(p.device_set.as_deref(), async {
            let boot = p.boot || p.restart;
            let device = simctl::resolve(&p.simulator).await?;
            if boot && device.is_booted() {
                cx.expect_shutdown(&device.udid);
            }
            let out = sim_commands::slim(&device.udid, p.app.as_deref(), &p.keep, p.full, boot, p.strict).await?;
            cx.emit(Event::SimulatorSlimmed {
                udid: device.udid.clone(),
                profile: out.profile.name.clone(),
                disabled: slimmable_off(&device.udid),
                live: device.is_booted() && !boot,
                reason: SlimReason::Requested,
            });
            output(&out)
        })
        .await
    }

    async fn off(&self, cx: &Cx, p: OffParams) -> Result<Output> {
        self.scoped(p.device_set.as_deref(), async {
            let device = simctl::resolve(&p.simulator).await?;
            if p.boot && device.is_booted() {
                cx.expect_shutdown(&device.udid);
            }
            let out = sim_commands::off(&device.udid, p.boot).await?;
            if !out.already_stock {
                cx.emit(Event::SimulatorMadeFull { udid: device.udid.clone(), running: out.booted });
            }
            output(&out)
        })
        .await
    }

    async fn shutdown_simulator(&self, cx: &Cx, p: ShutdownParams) -> Result<Output> {
        self.scoped(p.device_set.as_deref(), async {
            let device = simctl::resolve(&p.simulator).await?;
            let was_running = device.state != "Shutdown";
            if was_running {
                cx.expect_shutdown(&device.udid);
                cx.say(format!("Shutting down {}…", device.name));
                simctl::shutdown_and_wait(&device.udid).await?;
            }
            output(&PowerOutput {
                schema_version: SCHEMA_VERSION,
                simulator: fios_core::output::SimulatorRef::from(&device),
                changed: was_running,
                state: "Shutdown".into(),
            })
        })
        .await
    }

    async fn boot(&self, cx: &Cx, p: BootParams) -> Result<Output> {
        self.scoped(p.device_set.as_deref(), async {
            let device = simctl::resolve(&p.simulator).await?;
            let changed = !device.is_booted();
            if changed {
                cx.say(format!("Starting {}…", device.name));
                simctl::boot_and_wait(&device.udid).await?;
            }
            output(&PowerOutput {
                schema_version: SCHEMA_VERSION,
                simulator: fios_core::output::SimulatorRef::from(&device),
                changed,
                state: "Booted".into(),
            })
        })
        .await
    }

    async fn run(&self, cx: &Cx, p: RunParams) -> Result<Output> {
        let bind = Bind::resolve(cx, &p.bind)?;
        let input = run_op::RunInput {
            app: p.app.clone(),
            folder: p.folder.clone(),
            url: p.url.clone(),
            keep: p.keep.clone(),
            grant: p.grant.clone(),
            runtime: p.runtime.clone(),
            device_type: p.device_type.clone(),
            ttl: p.ttl_seconds.map(seconds),
            simulator: p.simulator.clone(),
            no_launch: p.no_launch,
            max_pressure: p.max_pressure.clone(),
            wait_for_memory: p.wait_seconds.map(seconds),
            timeout: None,
            cache: cache_input(&p.cache),
            environment: p.environment.clone(),
        };
        let request = run_op::run_request(&input)?;
        let work = Work::begin(&self.inner);
        let say = |l: &str| cx.say(l);
        let wait_cx = cx.clone();
        let wait_log: manager::SharedLog = Arc::new(move |l: &str| wait_cx.say(l));
        let out =
            self.scoped(p.device_set.as_deref(), manager::with_wait_log(wait_log, run_op::run(&request, &say))).await?;
        if out.simulator_source == "leased" {
            let owner = bind.owner(p.owner.as_deref());
            if let Some(lease) = leases::apply_bind(&out.udid, &bind, owner.as_deref())? {
                self.granted(cx, &lease, &bind);
            }
        }
        work.finish();
        output(&out)
    }

    async fn shot(&self, cx: &Cx, p: ShotParams) -> Result<Output> {
        let app = p.app.clone().ok_or_else(|| FiosError::invalid("shot needs app: the .app or project folder."))?;
        let input = fios_shot::shot::ShotInput {
            app,
            udid: p.udid.clone(),
            url: p.url.clone(),
            wait: p.wait_for.clone().or_else(|| p.settle_seconds.map(|s| format!("{s}"))),
            timeout: p.timeout_seconds,
            out: p.out.clone(),
            no_tree: p.no_tree,
            no_session: p.no_session,
            max_width: p.max_width,
            scale: p.scale,
            grant: p.grant.clone(),
            cache: cache_input(&p.cache),
            tree_diff: false,
            no_relaunch: p.no_relaunch,
            tap: p.tap.clone(),
            steps: p.steps.clone(),
            fresh: p.fresh,
            clean_status_bar: p.clean_status_bar,
            jpeg: p.jpeg,
            frame: p.frame,
        };
        let options = fios_shot::shot::options(&input)?;
        let lines = Mutex::new(Vec::<String>::new());
        let log = |l: &str| {
            lines.lock().unwrap_or_else(|e| e.into_inner()).push(l.to_string());
            cx.say(l);
        };
        store::note_stopped_lease(p.udid.as_deref(), &log);
        let mut result = self.scoped(p.device_set.as_deref(), fios_shot::shot::run_with_log(&options, &log)).await?;
        result.log = lines.into_inner().unwrap_or_else(|e| e.into_inner());
        output(&result)
    }

    async fn heal(&self, cx: &Cx, p: HealParams) -> Result<Output> {
        let emit = |e: HealEvent| {
            if let Ok(v) = fios_core::json::to_value(&e) {
                cx.progress(Progress::data(v));
            }
            if let Some(event) = repair_event(&e) {
                cx.emit(event);
            }
        };
        let seconds = p.seconds.unwrap_or(HEAL_UNTIL_CANCELLED);
        self.scoped(p.device_set.as_deref(), async {
            match &p.app {
                Some(app) => {
                    let max = p.max_repairs.map(|m| m as usize);
                    let out = healer::heal(&p.simulator, app, seconds, p.cooldown_seconds, max, &emit).await?;
                    output(&out)
                }
                None => {
                    let device = simctl::resolve(&p.simulator).await?;
                    let mut options =
                        HealOptions { duration: Some(Duration::from_secs(seconds)), ..Default::default() };
                    if let Some(c) = p.cooldown_seconds {
                        options.cooldown = Duration::from_secs(c);
                    }
                    if let Some(m) = p.max_repairs {
                        options.max_repairs = m as usize;
                    }
                    let events = Mutex::new(Vec::new());
                    let collect = |e: HealEvent| {
                        events.lock().unwrap_or_else(|p| p.into_inner()).push(e.clone());
                        emit(e);
                    };
                    healer::run_for_user_apps(&device, &options, &collect).await?;
                    let events = events.into_inner().unwrap_or_else(|p| p.into_inner());
                    let repaired = events.iter().filter(|e| e.event == "repaired").count();
                    output(&HealAllOutput {
                        schema_version: SCHEMA_VERSION,
                        udid: device.udid,
                        bundle_identifier: None,
                        events,
                        repaired,
                    })
                }
            }
        })
        .await
    }

    async fn repairs(&self, _cx: &Cx, p: RepairsParams) -> Result<Output> {
        output(&healer::repairs(p.udid.as_deref(), p.app.as_deref(), p.limit.map(|l| l as usize)))
    }

    async fn savings(&self, _cx: &Cx, p: SavingsParams) -> Result<Output> {
        self.scoped(p.device_set.as_deref(), async {
            let running: Vec<SimDevice> =
                simctl::list_devices().await?.into_iter().filter(|d| d.is_available && d.is_booted()).collect();
            let udids: Vec<String> = running.iter().map(|d| d.udid.clone()).collect();
            let measured = measure::many(&udids).await;
            let observations = fios_sim::savings::observe_with(&running, &measured, !p.quick).await;
            let store = fios_sim::savings::record(observations.values());
            let now = leases::now();
            let mut savings = Vec::new();
            let mut rows = Vec::new();
            for d in &running {
                if let Some(s) = observations.get(&d.udid).and_then(|o| fios_sim::savings::saving_for(o, &store, now)) {
                    rows.push(outputs::saving(&d.udid, &d.name, &s));
                    savings.push(s);
                }
            }
            let total = fios_sim::savings::total(&savings);
            let summary = fios_sim::savings::summarize_measured(&udids, &measured, total, &fios_lane::running());
            output(&SavingsOutput {
                schema_version: SCHEMA_VERSION,
                device_set: simctl::device_set(),
                simulators: rows,
                total: total.as_ref().map(outputs::total),
                summary: summary.report(),
            })
        })
        .await
    }

    async fn measure(&self, _cx: &Cx, p: MeasureParams) -> Result<Output> {
        self.scoped(p.device_set.as_deref(), async {
            if let Some(sim) = &p.simulator {
                return output(&sim_commands::measure(sim).await?);
            }
            let booted: Vec<SimDevice> =
                simctl::list_devices().await?.into_iter().filter(|d| d.is_available && d.is_booted()).collect();
            let udids: Vec<String> = booted.iter().map(|d| d.udid.clone()).collect();
            let measured = measure::many(&udids).await;
            let mut detailed = Vec::new();
            if p.detailed {
                for d in &booted {
                    if let Ok(m) = sim_commands::measure(&d.udid).await {
                        detailed.push(fios_core::json::to_value(&m)?);
                    }
                }
            }
            let simulators = booted
                .iter()
                .filter_map(|d| {
                    let m = measured.get(&d.udid)?;
                    Some(MeasuredSimulator {
                        udid: d.udid.clone(),
                        name: d.name.clone(),
                        runtime: d.runtime_name(),
                        process_count: m.processes,
                        total_bytes: m.bytes,
                    })
                })
                .collect();
            output(&MeasureAllOutput {
                schema_version: SCHEMA_VERSION,
                device_set: simctl::device_set(),
                simulators,
                detailed,
            })
        })
        .await
    }

    // MARK: the world model and the helper's jobs

    async fn scan(&self, cx: &Cx) -> Result<WorldScan> {
        self.scoped(None, async {
            let devices = simctl::list_devices().await?;
            let state = state_store::load();
            let table = store::load();
            let set = fios_lease::current_set();
            let device_set = simctl::device_set();
            let simulators: Vec<SimulatorView> = devices
                .iter()
                .map(|d| {
                    let mut v = SimulatorView::from_device(d, device_set.clone());
                    let off = slimmable_off(&d.udid);
                    v.light = Some(off > 0);
                    v.disabled_count = Some(off);
                    v.from_pool = table.pool.get(&d.udid).is_some_and(|p| p.device_set == set);
                    v.leased_by =
                        table.leases.get(&d.udid).filter(|l| !leases::held_by_daemon(l)).map(|l| l.owner.clone());
                    v
                })
                .collect();
            {
                let mut st = self.state();
                st.recorded = state.devices.keys().cloned().collect();
                let booted: BTreeSet<&str> =
                    devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.as_str()).collect();
                st.measured.retain(|u, _| booted.contains(u.as_str()));
            }
            self.report_lease_changes(cx, &table.leases);
            let names: BTreeMap<String, String> = devices.iter().map(|d| (d.udid.clone(), d.name.clone())).collect();
            Ok(WorldScan {
                simulators,
                leases: self.lease_views(&set, &names),
                pool: table.pool.values().filter(|p| p.device_set == set).cloned().collect(),
                memory: None,
            })
        })
        .await
    }

    async fn new_device(&self, cx: &Cx, device: NewDevice) -> Result<()> {
        let helper = self.helper(cx);
        let d = watcher::NewDevice {
            udid: device.udid.clone(),
            folder: device.folder.clone(),
            is_shutdown: device.is_shutdown,
        };
        // Zero: it was light already (the folder was reported twice).
        if let Some(disabled) = helper.on_new_device(&d).filter(|&n| n > 0) {
            cx.emit(Event::SimulatorSlimmed {
                udid: device.udid,
                profile: "general".into(),
                disabled,
                live: false,
                reason: SlimReason::NewDevice,
            });
        }
        Ok(())
    }

    async fn restore_lost_light(&self, cx: &Cx, scan: &WorldScan) -> Result<()> {
        let helper = self.helper(cx);
        let made = self.scoped(None, helper.restore_lost_light()).await;
        let records = state_store::load().devices;
        for udid in &made {
            let live = scan.simulators.iter().any(|s| &s.udid == udid && s.is_booted());
            cx.emit(Event::SimulatorSlimmed {
                udid: udid.clone(),
                profile: records.get(udid).map(|r| r.profile_name.clone()).unwrap_or_else(|| "general".into()),
                disabled: records.get(udid).map(|r| r.disabled_count).unwrap_or_else(|| slimmable_off(udid)),
                live,
                reason: if live { SlimReason::Live } else { SlimReason::RestoreLost },
            });
        }
        if !made.is_empty() {
            cx.request_refresh();
        }
        Ok(())
    }

    async fn apply_pending(&self, cx: &Cx, scan: &WorldScan) -> Result<bool> {
        let before = pending_light::load();
        if before.is_empty() {
            return Ok(false);
        }
        let helper = self.helper(cx);
        self.scoped(None, helper.lighten_stopped()).await;
        let after = pending_light::load();
        let records = state_store::load().devices;
        let mut made = false;
        for udid in before.difference(&after) {
            let Some(record) = records.get(udid) else { continue };
            if !scan.simulators.iter().any(|s| &s.udid == udid) {
                continue;
            }
            made = true;
            cx.emit(Event::SimulatorSlimmed {
                udid: udid.clone(),
                profile: record.profile_name.clone(),
                disabled: record.disabled_count,
                live: false,
                reason: SlimReason::Pending,
            });
        }
        if made {
            cx.request_refresh();
        }
        Ok(!after.is_empty())
    }

    async fn trim_pool(&self, cx: &Cx) -> Result<()> {
        let helper = self.helper(cx);
        let trimmer = LeaseTrimmer::default();
        self.scoped(None, helper.trim_pool(&trimmer)).await;
        let decisions = trimmer.take();
        if !trimmer.take_deleted().is_empty() {
            cx.request_refresh();
        }
        if decisions.is_empty() {
            return Ok(());
        }
        for d in &decisions {
            cx.expect_shutdown(&d.udid);
        }
        let free = self.scoped(None, self.free_pool()).await;
        cx.emit(Event::PoolChanged { config: pool_view(&fios_lease::PoolConfig::load()), free });
        cx.request_refresh();
        Ok(())
    }

    async fn reap_leases(&self, cx: &Cx) -> Result<Vec<EndedLease>> {
        let off = self.end_stopped_leases(cx).await?;
        let now = leases::now();
        let (reaped, table) = store::with_lock(|s| (store::reap(s), s.leases.clone()))?;
        let mut st = self.state();
        let mut ended = Vec::new();
        for l in off {
            st.bindings.remove(&l.udid);
            if st.known.remove(&l.udid).is_some() {
                ended.push(EndedLease { udid: l.udid, owner: l.owner, reason: LeaseEndReason::SimulatorOff });
            }
        }
        for l in reaped {
            st.bindings.remove(&l.udid);
            // Only leases that were reported as granted are reported as ended.
            if st.known.remove(&l.udid).is_some() {
                let reason = leases::end_reason(&l, now);
                ended.push(EndedLease { udid: l.udid, owner: l.owner, reason });
            }
        }
        // Leases other calls reaped on the way (a trim, a listing, a
        // direct-mode CLI) are reported here too.
        for (l, reason) in st.known.update(&table, false, now).ended {
            st.bindings.remove(&l.udid);
            ended.push(EndedLease { udid: l.udid, owner: l.owner, reason });
        }
        Ok(ended)
    }

    async fn sample_memory(&self, cx: &Cx) -> Result<Option<MemoryReading>> {
        let booted: Vec<String> = cx.world().simulators.into_iter().filter(|s| s.is_booted()).map(|s| s.udid).collect();
        let (memory, measured) =
            self.scoped(None, async { (fios_lease::memory(), measure::many(&booted).await) }).await;
        self.state().measured = measured.clone();
        Ok(Some(MemoryReading {
            memory,
            simulators: measured
                .into_iter()
                .map(|(udid, m)| SimulatorMemory {
                    udid,
                    processes: u32::try_from(m.processes).unwrap_or(u32::MAX),
                    bytes: m.bytes,
                })
                .collect(),
        }))
    }

    fn wants_heal(&self, simulator: &SimulatorView) -> bool {
        simulator.is_booted() && self.state().recorded.contains(&simulator.udid)
    }

    async fn heal_simulator(&self, cx: &Cx, simulator: SimulatorView) -> Result<()> {
        let device = device_of(&simulator);
        let emit = |e: HealEvent| {
            let helper_event = HelperEvent::Heal { udid: e.udid.clone(), event: Box::new(e.clone()) };
            if let Some(line) = helper_event.log_line() {
                tracing::info!("{line}");
            }
            if let Some(event) = repair_event(&e) {
                cx.emit(event);
            }
        };
        self.scoped(None, healer::run_for_user_apps(&device, &HealOptions::default(), &emit)).await
    }
}

#[cfg(test)]
mod mcp_port_tests {
    #[test]
    fn port_from_the_environment() {
        use crate::mount::DEFAULT_PORT;
        assert_eq!(super::mcp_port(None), Some(DEFAULT_PORT));
        assert_eq!(super::mcp_port(Some("off")), None);
        assert_eq!(super::mcp_port(Some("0")), None);
        assert_eq!(super::mcp_port(Some("9000")), Some(9000));
        assert_eq!(super::mcp_port(Some("x")), Some(DEFAULT_PORT));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_events_map_heal_events() {
        let mut e = HealEvent::new("repaired", "U", "com.example.myapp");
        e.label = Some("com.apple.chronod".into());
        e.repair_ms = Some(120);
        match repair_event(&e) {
            Some(Event::Repair { outcome, label, repair_ms, .. }) => {
                assert_eq!(outcome, RepairOutcome::Repaired);
                assert_eq!(label.as_deref(), Some("com.apple.chronod"));
                assert_eq!(repair_ms, Some(120));
            }
            other => panic!("{other:?}"),
        }
        assert!(repair_event(&HealEvent::new("healing", "U", "com.example.myapp")).is_none());
        assert!(repair_event(&HealEvent::new("stopped", "U", "com.example.myapp")).is_none());
        assert_eq!(repair_outcome("cap-reached"), Some(RepairOutcome::CapReached));
        assert_eq!(repair_outcome("repair-failed"), Some(RepairOutcome::RepairFailed));
    }

    #[test]
    fn pool_config_view() {
        let v = pool_view(&fios_lease::PoolConfig { size: 2, idle_minutes: Some(15), delete_after_days: None });
        assert_eq!(v, PoolView { size: 2, idle_minutes: Some(15) });
        assert_eq!(
            pool_view(&fios_lease::PoolConfig { size: -1, idle_minutes: None, delete_after_days: None }).size,
            0
        );
    }

    #[test]
    fn device_sets() {
        let e = FiosEngine::new(Some(String::new()));
        assert_eq!(e.device_set(), None);
        let dir = tempfile::tempdir().unwrap();
        let set = dir.path().join("new-set");
        let e = FiosEngine::new(Some("/elsewhere".into()));
        assert_eq!(e.set_for(None).as_deref(), Some("/elsewhere"));
        assert_eq!(e.set_for(Some("")).as_deref(), Some("/elsewhere"));
        let got = e.set_for(set.to_str()).unwrap();
        assert_eq!(got, set.display().to_string());
        assert!(set.is_dir(), "a custom set is created as --set does");
    }

    #[test]
    fn engine_is_send() {
        fn send<T: Send + Sync>() {}
        send::<FiosEngine>();
    }
}
