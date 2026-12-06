//! The world model: what the daemon believes about every simulator, kept
//! current by the engine's scans, and the background jobs the Swift helper
//! ran (AutoMode.runAgent, Watcher.swift, Healer.swift).
//!
//! | Job | Swift | Default period |
//! |---|---|---|
//! | refresh (scan + diff → simulator events) | — | 5 s, and on file-system changes and after mutating requests |
//! | new device folders | `DeviceSetWatcher` | file-system events, plus a rescan after every refresh |
//! | restore lost light | `keepRecordedLight` | 30 s and at start |
//! | lighten when stopped | `lightenWhenStopped` | 1 s while some are pending, else 5 s |
//! | trim the pool | `trimPool` | 60 s |
//! | reap leases | lease expiry, owner exit | 5 s |
//! | heal running simulators | `healRunning` | one task per booted simulator the engine wants healed |
//! | memory sample | — | 10 s |
//!
//! Every job runs as its own local task, so a slow job (a stuck simctl)
//! never stops the others. Errors are logged as `Event::Log` and the job
//! tries again next period.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fios_core::{Date, FiosError, Result};
use fios_proto::event::{Event, LogLevel};
use fios_proto::view::{SimulatorView, WorldSnapshot};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::context::HostContext;
use crate::engine::{Cx, EndedLease, Engine, MemoryReading, NewDevice, WorldScan};
use crate::watch::{Appeared, DeviceSetWatcher, wait_for_device_plist};

/// How often each background job runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    pub refresh: Duration,
    pub restore_light: Duration,
    /// `lightenWhenStopped` while some simulators are pending.
    pub pending_fast: Duration,
    pub pending_slow: Duration,
    pub trim_pool: Duration,
    pub reap: Duration,
    pub memory_sample: Duration,
    /// File-system events closer together than this are handled as one.
    pub fs_debounce: Duration,
    /// A scan that takes longer is abandoned (a hung simctl).
    pub scan_timeout: Duration,
    /// A heal task that ended is started again after this long.
    pub heal_retry: Duration,
    /// How long `Cx::expect_shutdown` marks a simulator's stop as expected.
    pub expect_window: Duration,
    /// Reads of a new device's device.plist (Swift: 200 × 10 ms).
    pub plist_attempts: u32,
    pub plist_interval: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            refresh: Duration::from_secs(5),
            restore_light: Duration::from_secs(30),
            pending_fast: Duration::from_secs(1),
            pending_slow: Duration::from_secs(5),
            trim_pool: Duration::from_secs(60),
            reap: Duration::from_secs(5),
            memory_sample: Duration::from_secs(10),
            fs_debounce: Duration::from_millis(200),
            scan_timeout: Duration::from_secs(60),
            heal_retry: Duration::from_secs(30),
            expect_window: Duration::from_secs(120),
            plist_attempts: 200,
            plist_interval: Duration::from_millis(10),
        }
    }
}

impl Schedule {
    /// Every periodic job pushed out to an hour, for tests that drive the
    /// world by hand (`request_refresh`) and do not want background noise.
    pub fn quiet() -> Self {
        let hour = Duration::from_secs(3600);
        Self {
            refresh: hour,
            restore_light: hour,
            pending_fast: hour,
            pending_slow: hour,
            trim_pool: hour,
            reap: hour,
            memory_sample: hour,
            fs_debounce: Duration::from_millis(20),
            plist_attempts: 20,
            ..Self::default()
        }
    }
}

/// The daemon's world model, shared by every task. Cheap to clone.
#[derive(Clone, Default)]
pub struct WorldHandle {
    inner: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    refresh: Notify,
}

#[derive(Default)]
struct State {
    scan: WorldScan,
    refreshed_at: Option<Date>,
    scans: u64,
    expected: HashMap<String, Instant>,
    expect_window: Option<Duration>,
}

impl WorldHandle {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn set_expect_window(&self, window: Duration) {
        self.state().expect_window = Some(window);
    }

    /// Everything a client needs to draw the current state.
    pub fn snapshot(&self) -> WorldSnapshot {
        let st = self.state();
        WorldSnapshot {
            simulators: st.scan.simulators.clone(),
            leases: st.scan.leases.clone(),
            pool: st.scan.pool.clone(),
            memory: st.scan.memory.clone(),
            refreshed_at: st.refreshed_at,
        }
    }

    /// The last scan (with memory samples applied).
    pub fn scan(&self) -> WorldScan {
        self.state().scan.clone()
    }

    pub fn simulator(&self, udid: &str) -> Option<SimulatorView> {
        self.state().scan.simulators.iter().find(|s| s.udid.eq_ignore_ascii_case(udid)).cloned()
    }

    /// Scans applied so far.
    pub fn scans(&self) -> u64 {
        self.state().scans
    }

    /// The next stop of `udid` is on purpose (reported with `expected: true`
    /// and never as a crash).
    pub fn expect_shutdown(&self, udid: &str) {
        self.state().expected.insert(udid.to_ascii_uppercase(), Instant::now());
    }

    /// Ask for a scan as soon as possible.
    pub fn request_refresh(&self) {
        self.inner.refresh.notify_one();
    }

    pub(crate) async fn refresh_requested(&self) {
        self.inner.refresh.notified().await;
    }

    /// Replaces the model with `scan` and returns the simulator events the
    /// change implies. The first scan is the baseline: it returns none.
    pub fn apply_scan(&self, mut scan: WorldScan, at: Date) -> Vec<Event> {
        let mut st = self.state();
        let window = st.expect_window.unwrap_or(Duration::from_secs(120));
        st.expected.retain(|_, when| when.elapsed() < window);
        carry_memory(&st.scan.simulators, &mut scan.simulators);
        if scan.memory.is_none() {
            scan.memory = st.scan.memory.clone();
        }
        let events = if st.scans == 0 {
            Vec::new()
        } else {
            let State { scan: old, expected, .. } = &mut *st;
            diff(&old.simulators, &scan.simulators, &mut |u| expected.remove(&u.to_ascii_uppercase()).is_some())
        };
        st.scan = scan;
        st.refreshed_at = Some(at);
        st.scans += 1;
        events
    }

    /// Stores a memory reading: the Mac's memory and each simulator's.
    pub fn apply_memory(&self, reading: &MemoryReading) {
        let mut st = self.state();
        st.scan.memory = Some(reading.memory.clone());
        for sim in &mut st.scan.simulators {
            match reading.simulators.iter().find(|m| m.udid.eq_ignore_ascii_case(&sim.udid)) {
                Some(m) => {
                    sim.memory_mb = Some(m.bytes / (1024 * 1024));
                    sim.processes = Some(m.processes);
                }
                None if !sim.is_booted() => {
                    sim.memory_mb = None;
                    sim.processes = None;
                }
                None => {}
            }
        }
    }
}

/// A scan does not measure memory; keep the last sample's numbers for
/// simulators still running so the snapshot does not flicker.
fn carry_memory(before: &[SimulatorView], after: &mut [SimulatorView]) {
    for sim in after.iter_mut().filter(|s| s.memory_mb.is_none() && s.is_booted()) {
        if let Some(old) = before.iter().find(|b| b.udid == sim.udid && b.is_booted()) {
            sim.memory_mb = old.memory_mb;
            sim.processes = old.processes;
        }
    }
}

/// The events between two scans.
///
/// - New udid: `SimulatorAppeared`. Gone: `SimulatorRemoved`.
/// - Not booted → booted: `SimulatorBooted`.
/// - Booted → anything else: `SimulatorShutDown { expected }`; when it was
///   leased and nobody expected the stop, also `SimulatorCrashed`.
/// - Any other change (light, lease, name, a state change not covered
///   above): `SimulatorChanged`. Memory numbers are ignored.
pub fn diff(
    before: &[SimulatorView],
    after: &[SimulatorView],
    is_expected: &mut dyn FnMut(&str) -> bool,
) -> Vec<Event> {
    let mut out = Vec::new();
    for now in after {
        let Some(was) = before.iter().find(|b| b.udid == now.udid) else {
            out.push(Event::SimulatorAppeared { simulator: now.clone() });
            continue;
        };
        let mut state_reported = false;
        if !was.is_booted() && now.is_booted() {
            out.push(Event::SimulatorBooted { udid: now.udid.clone(), name: now.name.clone() });
            state_reported = true;
        } else if was.is_booted() && !now.is_booted() {
            let expected = is_expected(&now.udid);
            out.push(Event::SimulatorShutDown { udid: now.udid.clone(), name: now.name.clone(), expected });
            if !expected && let Some(owner) = &was.leased_by {
                out.push(Event::SimulatorCrashed {
                    udid: now.udid.clone(),
                    name: now.name.clone(),
                    detail: format!("It stopped while leased by {owner}, and nobody asked it to."),
                });
            }
            state_reported = true;
        }
        if changed(was, now, state_reported) {
            out.push(Event::SimulatorChanged { simulator: now.clone() });
        }
    }
    for was in before {
        if !after.iter().any(|a| a.udid == was.udid) {
            out.push(Event::SimulatorRemoved { udid: was.udid.clone(), name: was.name.clone() });
        }
    }
    out
}

fn changed(was: &SimulatorView, now: &SimulatorView, state_reported: bool) -> bool {
    let strip = |s: &SimulatorView| {
        let mut s = s.clone();
        s.memory_mb = None;
        s.processes = None;
        if state_reported {
            s.state = String::new();
        }
        s
    };
    strip(was) != strip(now)
}

/// One scan through the engine, applied to the world and published.
pub(crate) async fn refresh_once<E: Engine>(engine: &E, cx: &Cx, timeout: Duration) -> Result<usize> {
    let scan = match tokio::time::timeout(timeout, engine.scan(cx)).await {
        Ok(r) => r?,
        Err(_) => {
            return Err(FiosError::internal(format!(
                "Reading the simulators took longer than {} s; trying again later.",
                timeout.as_secs()
            )));
        }
    };
    let events = cx.world_handle().apply_scan(scan, fios_host::clock::now());
    let n = events.len();
    for e in events {
        cx.emit(e);
    }
    Ok(n)
}

pub(crate) fn publish_ended(cx: &Cx, ended: Vec<EndedLease>) {
    for e in ended {
        cx.emit(Event::LeaseReleased { udid: e.udid, owner: e.owner, reason: e.reason });
    }
}

fn warn(cx: &Cx, what: &str, e: &FiosError) {
    cx.events().log(LogLevel::Warn, format!("{what}: {e}"), None);
}

/// What the world needs to run its jobs.
pub(crate) struct WorldJobs<E: Engine> {
    pub engine: Rc<E>,
    pub cx: Cx,
    pub schedule: Schedule,
    pub host: HostContext,
    pub sets: Vec<PathBuf>,
    pub watch_fs: bool,
    pub stop: CancellationToken,
}

impl<E: Engine> WorldJobs<E> {
    /// Starts every job as a local task. They end when `stop` fires.
    pub(crate) fn start(self) -> Vec<JoinHandle<()>> {
        let Self { engine, cx, schedule, host, sets, watch_fs, stop } = self;
        let (fs_tx, fs_rx) = mpsc::unbounded_channel();
        let watcher = DeviceSetWatcher::new(sets, watch_fs.then_some(fs_tx));
        let mut tasks = Vec::new();

        tasks.push(host.spawn_local(refresh_loop(
            engine.clone(),
            cx.clone(),
            schedule.clone(),
            host.clone(),
            watcher,
            fs_rx,
            stop.clone(),
        )));

        {
            let (engine, cx) = (engine.clone(), cx.clone());
            tasks.push(host.spawn_local(every(schedule.restore_light, stop.clone(), move || {
                let (engine, cx) = (engine.clone(), cx.clone());
                async move {
                    let scan = cx.world_handle().scan();
                    if let Err(e) = engine.restore_lost_light(&cx, &scan).await {
                        warn(&cx, "Restoring light simulators", &e);
                    }
                }
            })));
        }

        {
            let (engine, cx, stop, s) = (engine.clone(), cx.clone(), stop.clone(), schedule.clone());
            tasks.push(host.spawn_local(async move {
                loop {
                    let scan = cx.world_handle().scan();
                    let pending = match engine.apply_pending(&cx, &scan).await {
                        Ok(p) => p,
                        Err(e) => {
                            warn(&cx, "Lightening stopped simulators", &e);
                            false
                        }
                    };
                    let wait = if pending { s.pending_fast } else { s.pending_slow };
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
            }));
        }

        {
            let (engine, cx) = (engine.clone(), cx.clone());
            tasks.push(host.spawn_local(every(schedule.trim_pool, stop.clone(), move || {
                let (engine, cx) = (engine.clone(), cx.clone());
                async move {
                    if let Err(e) = engine.trim_pool(&cx).await {
                        warn(&cx, "Trimming the pool", &e);
                    }
                }
            })));
        }

        {
            let (engine, cx) = (engine.clone(), cx.clone());
            tasks.push(host.spawn_local(every(schedule.reap, stop.clone(), move || {
                let (engine, cx) = (engine.clone(), cx.clone());
                async move {
                    match engine.reap_leases(&cx).await {
                        Ok(ended) if !ended.is_empty() => {
                            publish_ended(&cx, ended);
                            cx.request_refresh();
                        }
                        Ok(_) => {}
                        Err(e) => warn(&cx, "Ending expired leases", &e),
                    }
                }
            })));
        }

        {
            let (engine, cx) = (engine.clone(), cx.clone());
            tasks.push(host.spawn_local(every(schedule.memory_sample, stop.clone(), move || {
                let (engine, cx) = (engine.clone(), cx.clone());
                async move {
                    match engine.sample_memory(&cx).await {
                        Ok(Some(reading)) => {
                            cx.world_handle().apply_memory(&reading);
                            cx.emit(Event::MemorySample { memory: reading.memory, simulators: reading.simulators });
                        }
                        Ok(None) => {}
                        Err(e) => warn(&cx, "Sampling memory", &e),
                    }
                }
            })));
        }

        tasks
    }
}

/// Runs `job` now and then every `period` until `stop` fires. A job that
/// overruns its period delays the next run rather than piling up.
async fn every<F, Fut>(period: Duration, stop: CancellationToken, mut job: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    let mut tick = tokio::time::interval(period.max(Duration::from_millis(1)));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tick.tick() => {}
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = job() => {}
        }
    }
}

async fn next_fs_batch(rx: &mut Option<mpsc::UnboundedReceiver<Vec<PathBuf>>>, debounce: Duration) -> Vec<PathBuf> {
    let Some(r) = rx.as_mut() else { return std::future::pending().await };
    let Some(mut paths) = r.recv().await else {
        *rx = None;
        return std::future::pending().await;
    };
    // Gather the burst (simctl create writes several files in a row).
    let deadline = Instant::now() + debounce;
    while let Ok(Some(more)) = tokio::time::timeout_at(deadline, r.recv()).await {
        paths.extend(more);
    }
    paths.sort();
    paths.dedup();
    paths
}

async fn refresh_loop<E: Engine>(
    engine: Rc<E>,
    cx: Cx,
    schedule: Schedule,
    host: HostContext,
    mut watcher: DeviceSetWatcher,
    fs_rx: mpsc::UnboundedReceiver<Vec<PathBuf>>,
    stop: CancellationToken,
) {
    let world = cx.world_handle().clone();
    let mut fs_rx = Some(fs_rx);
    let mut heals = Heals::default();
    let mut tick = tokio::time::interval(schedule.refresh.max(Duration::from_millis(1)));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The server took the baseline scan; the first tick is immediate, so
    // skip it.
    tick.tick().await;
    heals.sync(&engine, &cx, &host, schedule.heal_retry);
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tick.tick() => {}
            _ = world.refresh_requested() => {}
            paths = next_fs_batch(&mut fs_rx, schedule.fs_debounce) => {
                tracing::debug!(?paths, "device sets changed");
                for a in watcher.rescan(&paths) {
                    new_device(&engine, &cx, &host, &schedule, a);
                }
            }
        }
        let scan = refresh_once(&*engine, &cx, schedule.scan_timeout);
        tokio::select! {
            _ = stop.cancelled() => break,
            r = scan => if let Err(e) = r { warn(&cx, "Reading the simulators", &e) },
        }
        // Catch device folders the events missed.
        for a in watcher.rescan(&[]) {
            new_device(&engine, &cx, &host, &schedule, a);
        }
        heals.sync(&engine, &cx, &host, schedule.heal_retry);
    }
    heals.stop_all();
}

fn new_device<E: Engine>(engine: &Rc<E>, cx: &Cx, host: &HostContext, schedule: &Schedule, a: Appeared) {
    let (engine, cx) = (engine.clone(), cx.clone());
    let (attempts, interval) = (schedule.plist_attempts, schedule.plist_interval);
    host.spawn_local(async move {
        let folder = a.device_set.join(&a.udid);
        let state = wait_for_device_plist(&folder, attempts, interval).await;
        tracing::info!(udid = %a.udid, ?state, "new simulator folder");
        let device =
            NewDevice { udid: a.udid.clone(), folder, device_set: a.device_set, is_shutdown: state == Some(1) };
        if let Err(e) = engine.new_device(&cx, device).await {
            cx.events().log(LogLevel::Warn, format!("Preparing the new simulator: {e}"), Some(&a.udid));
        }
        cx.request_refresh();
    });
}

/// One heal task per booted simulator the engine wants healed.
#[derive(Default)]
struct Heals {
    running: HashMap<String, HealSlot>,
}

struct HealSlot {
    handle: JoinHandle<()>,
    started: Instant,
}

impl Heals {
    fn sync<E: Engine>(&mut self, engine: &Rc<E>, cx: &Cx, host: &HostContext, retry: Duration) {
        let wanted: HashMap<String, SimulatorView> = cx
            .world_handle()
            .scan()
            .simulators
            .into_iter()
            .filter(|s| s.is_booted() && engine.wants_heal(s))
            .map(|s| (s.udid.clone(), s))
            .collect();
        self.running.retain(|udid, slot| {
            let keep = wanted.contains_key(udid);
            if !keep {
                slot.handle.abort();
                tracing::debug!(udid, "stopped healing");
            }
            keep
        });
        for (udid, sim) in wanted {
            if let Some(slot) = self.running.get(&udid)
                && (!slot.handle.is_finished() || slot.started.elapsed() < retry)
            {
                continue;
            }
            let (engine, cx) = (engine.clone(), cx.clone());
            let id = udid.clone();
            let handle = host.spawn_local(async move {
                tracing::debug!(udid = %id, "healing");
                if let Err(e) = engine.heal_simulator(&cx, sim).await {
                    cx.events().log(LogLevel::Warn, format!("Self-repair stopped: {e}"), Some(&id));
                }
            });
            self.running.insert(udid, HealSlot { handle, started: Instant::now() });
        }
    }

    fn stop_all(&mut self) {
        for (_, slot) in self.running.drain() {
            slot.handle.abort();
        }
    }
}

impl Drop for Heals {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fios_core::model::MemoryStatus;
    use fios_proto::event::SimulatorMemory;

    fn sim(udid: &str, state: &str) -> SimulatorView {
        SimulatorView {
            udid: udid.into(),
            name: format!("iPhone {udid}"),
            state: state.into(),
            is_available: true,
            runtime_identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
            device_type_identifier: None,
            device_set: None,
            light: None,
            disabled_count: None,
            from_pool: false,
            leased_by: None,
            memory_mb: None,
            processes: None,
        }
    }

    fn kinds(events: &[Event]) -> Vec<String> {
        events.iter().map(|e| format!("{:?}", e.kind())).collect()
    }

    #[test]
    fn diff_reports_lifecycle() {
        let mut leased = sim("C", "Booted");
        leased.leased_by = Some("agent".into());
        let before = vec![sim("A", "Shutdown"), sim("B", "Booted"), leased];
        let mut a = sim("A", "Booted");
        a.light = Some(true);
        let after = vec![a, sim("B", "Shutdown"), sim("C", "Shutdown"), sim("D", "Shutdown")];
        let mut expected = |u: &str| u == "B";
        let events = diff(&before, &after, &mut expected);
        assert_eq!(
            kinds(&events),
            vec![
                "SimulatorBooted",
                "SimulatorChanged",
                "SimulatorShutDown",
                "SimulatorShutDown",
                "SimulatorCrashed",
                "SimulatorChanged",
                "SimulatorAppeared"
            ]
        );
        assert!(matches!(&events[2], Event::SimulatorShutDown { udid, expected: true, .. } if udid == "B"));
        assert!(matches!(&events[3], Event::SimulatorShutDown { udid, expected: false, .. } if udid == "C"));
    }

    #[test]
    fn diff_ignores_memory_and_reports_removal() {
        let mut a = sim("A", "Booted");
        a.memory_mb = Some(500);
        let events = diff(&[a, sim("B", "Shutdown")], &[sim("A", "Booted")], &mut |_| false);
        assert_eq!(kinds(&events), vec!["SimulatorRemoved"]);
        // Booting is a state change with no boot event yet.
        let events = diff(&[sim("A", "Shutdown")], &[sim("A", "Booting")], &mut |_| false);
        assert_eq!(kinds(&events), vec!["SimulatorChanged"]);
    }

    #[tokio::test]
    async fn first_scan_is_the_baseline_and_expected_stops_are_consumed() {
        let w = WorldHandle::default();
        let scan = |sims: Vec<SimulatorView>| WorldScan { simulators: sims, ..Default::default() };
        assert!(w.apply_scan(scan(vec![sim("A", "Booted")]), fios_host::clock::now()).is_empty());
        assert_eq!(w.scans(), 1);
        w.expect_shutdown("a");
        let ev = w.apply_scan(scan(vec![sim("A", "Shutdown")]), fios_host::clock::now());
        assert!(matches!(&ev[0], Event::SimulatorShutDown { expected: true, .. }));
        w.apply_scan(scan(vec![sim("A", "Booted")]), fios_host::clock::now());
        let ev = w.apply_scan(scan(vec![sim("A", "Shutdown")]), fios_host::clock::now());
        assert!(matches!(&ev[0], Event::SimulatorShutDown { expected: false, .. }), "consumed: {ev:?}");
        assert!(w.snapshot().refreshed_at.is_some());
    }

    #[test]
    fn memory_samples_survive_scans() {
        let w = WorldHandle::default();
        let scan = |sims: Vec<SimulatorView>| WorldScan { simulators: sims, ..Default::default() };
        w.apply_scan(scan(vec![sim("A", "Booted"), sim("B", "Shutdown")]), fios_host::clock::now());
        w.apply_memory(&MemoryReading {
            memory: MemoryStatus { available_mb: 1000, total_mb: 16000, pressure: "normal".into() },
            simulators: vec![SimulatorMemory { udid: "A".into(), processes: 40, bytes: 600 * 1024 * 1024 }],
        });
        assert_eq!(w.simulator("A").unwrap().memory_mb, Some(600));
        let ev = w.apply_scan(scan(vec![sim("A", "Booted"), sim("B", "Shutdown")]), fios_host::clock::now());
        assert!(ev.is_empty(), "{ev:?}");
        assert_eq!(w.simulator("a").unwrap().processes, Some(40));
        assert_eq!(w.snapshot().memory.unwrap().available_mb, 1000);
    }
}
