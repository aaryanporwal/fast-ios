//! The bar against a real `fiosd` server, in this process, over a real Unix
//! socket: a daemon on its own thread with an in-memory engine, the bar's
//! source on its own thread, and the test reading the bar's events.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use fios_bar::model::{LightStatus, SimState};
use fios_bar::source::auto::AutoSource;
use fios_bar::source::daemon::DaemonSource;
use fios_bar::source::{ActionId, BarAction, BarEvent, BarSource, Connection, EventStream, ProfileChoice, channel};
use fios_core::Result;
use fios_daemon::client::{ClientOptions, DaemonPolicy};
use fios_daemon::engine::ConnectionInfo;
use fios_daemon::{
    Client, Cx, DaemonConfig, EndedLease, Engine, MemoryEngine, MemoryReading, Schedule, StopSignal, WorldScan,
};
use fios_host::shell::{BoxFuture, Cmd, ShellResult, Spawner};
use fios_proto::handshake::{ClientInfo, ClientKind};
use fios_proto::request::*;
use fios_proto::response::{LeaseGrant, LeaseReleaseOutcome, Output};
use futures::StreamExt;
use serde_json::json;

/// The in-memory engine, answering `status` and `savings` in the shapes the
/// CLI prints (`status --json`, `savings --json`), and recording slims.
#[derive(Clone, Default)]
struct BarEngine {
    inner: MemoryEngine,
    slims: Arc<Mutex<Vec<SlimParams>>>,
}

impl Engine for BarEngine {
    async fn startup(&self, cx: &Cx) -> Result<()> {
        self.inner.startup(cx).await
    }
    async fn connection_closed(&self, cx: &Cx, c: &ConnectionInfo) -> Vec<EndedLease> {
        self.inner.connection_closed(cx, c).await
    }
    async fn status(&self, _cx: &Cx, _p: StatusParams) -> Result<Output> {
        let rows: Vec<_> = self
            .inner
            .simulators()
            .iter()
            .map(|s| {
                let light = s.light == Some(true);
                let booted = s.state == "Booted";
                json!({
                    "udid": s.udid, "name": s.name,
                    "runtime": fios_core::model::runtime_name(&s.runtime_identifier),
                    "runtimeIdentifier": s.runtime_identifier, "deviceType": s.device_type_identifier,
                    "state": s.state, "slim": light, "disabledCount": s.disabled_count.unwrap_or(0),
                    "profileName": if light { json!("general") } else { json!(null) },
                    "processes": if booted { json!(60) } else { json!(null) },
                    "memoryBytes": if booted { json!(512 * 1024 * 1024) } else { json!(null) },
                })
            })
            .collect();
        Ok(Output(json!({ "schemaVersion": 1, "deviceSet": null, "simulators": rows })))
    }
    async fn savings(&self, _cx: &Cx, _p: SavingsParams) -> Result<Output> {
        let light = self.inner.simulators().iter().filter(|s| s.light == Some(true) && s.state == "Booted").count();
        let mb = 1024 * 1024i64;
        Ok(Output(json!({ "schemaVersion": 1, "total": {
            "count": light, "savedBytes": light as i64 * 2333 * mb, "currentBytes": light as i64 * 512 * mb,
            "fullBytes": light as i64 * 2845 * mb, "settling": false, "source": "estimated" } })))
    }
    async fn lease_acquire(&self, cx: &Cx, p: LeaseAcquireParams) -> Result<LeaseGrant> {
        self.inner.lease_acquire(cx, p).await
    }
    async fn lease_release(&self, cx: &Cx, p: LeaseReleaseParams) -> Result<LeaseReleaseOutcome> {
        self.inner.lease_release(cx, p).await
    }
    async fn slim(&self, cx: &Cx, p: SlimParams) -> Result<Output> {
        self.slims.lock().unwrap().push(p.clone());
        self.inner.slim(cx, p).await
    }
    async fn off(&self, cx: &Cx, p: OffParams) -> Result<Output> {
        self.inner.off(cx, p).await
    }
    async fn shutdown_simulator(&self, cx: &Cx, p: ShutdownParams) -> Result<Output> {
        self.inner.shutdown_simulator(cx, p).await
    }
    async fn boot(&self, cx: &Cx, p: BootParams) -> Result<Output> {
        self.inner.boot(cx, p).await
    }
    async fn scan(&self, cx: &Cx) -> Result<WorldScan> {
        self.inner.scan(cx).await
    }
    async fn sample_memory(&self, cx: &Cx) -> Result<Option<MemoryReading>> {
        self.inner.sample_memory(cx).await
    }
}

struct TestDaemon {
    stop: StopSignal,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TestDaemon {
    fn start(socket: &Path, engine: BarEngine) -> Self {
        let mut config = DaemonConfig::at(socket);
        config.schedule = Schedule { memory_sample: Duration::from_millis(300), ..Schedule::quiet() };
        config.watch_fs = false;
        config.shutdown_grace = Duration::from_millis(200);
        let stop = StopSignal::new();
        let s = stop.clone();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let _ = rt.block_on(fios_daemon::serve(config, engine, s));
        });
        for _ in 0..500 {
            if std::os::unix::net::UnixStream::connect(socket).is_ok() {
                return Self { stop, thread: Some(thread) };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the daemon did not start");
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.stop.stop("test over", false);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Every tool fails, except `simctl list devices`, which lists one stopped
/// iPhone: what direct mode sees.
struct FakeMac;

impl Spawner for FakeMac {
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, std::result::Result<ShellResult, fios_core::FiosError>> {
        Box::pin(async move {
            let listing = cmd.args.iter().any(|a| a == "list") && cmd.args.iter().any(|a| a == "devices");
            let stdout = if listing {
                json!({"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-27-0": [{
                    "udid": "DIRECT-0001", "name": "Direct Phone", "state": "Shutdown", "isAvailable": true,
                    "deviceTypeIdentifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro"}]}})
                .to_string()
                .into_bytes()
            } else {
                Vec::new()
            };
            Ok(ShellResult { status: if listing { 0 } else { 1 }, stdout, stderr: String::new(), timed_out: false })
        })
    }
}

/// Keeps the bar away from this machine's real state and overrides.
fn hermetic() -> PathBuf {
    static ONCE: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("fios-bar-it-{}", std::process::id()));
    ONCE.call_once(|| {
        std::fs::create_dir_all(&dir).unwrap();
        fios_host::paths::override_state_dir(Some(dir.join("state")));
        fios_sim::disabled_store::override_root(Some(dir.join("tmp")));
    });
    dir
}

async fn next_event(rx: &mut EventStream) -> BarEvent {
    tokio::time::timeout(Duration::from_secs(15), rx.next())
        .await
        .expect("no event from the bar in time")
        .expect("the bar's event stream ended")
}

/// Events until one matches; returns it and everything before it.
async fn until(rx: &mut EventStream, what: &str, f: impl Fn(&BarEvent) -> bool) -> (BarEvent, Vec<BarEvent>) {
    let mut seen = Vec::new();
    loop {
        let e = next_event(rx).await;
        if f(&e) {
            return (e, seen);
        }
        if seen.len() > 400 {
            panic!("never saw {what}; saw {seen:#?}");
        }
        seen.push(e);
    }
}

async fn finished(
    rx: &mut EventStream,
    id: u64,
) -> (std::result::Result<(), fios_bar::source::ActionError>, Vec<BarEvent>) {
    let (e, before) =
        until(rx, "ActionFinished", |e| matches!(e, BarEvent::ActionFinished { id: i, .. } if i.0 == id)).await;
    match e {
        BarEvent::ActionFinished { outcome, .. } => (outcome, before),
        _ => unreachable!(),
    }
}

fn shows(events: &[BarEvent], udid: &str, f: impl Fn(&fios_bar::model::Simulator) -> bool) -> bool {
    events.iter().any(|e| match e {
        BarEvent::Simulator(s) => s.udid == udid && f(s),
        BarEvent::Snapshot(s) => s.simulators.iter().any(|r| r.udid == udid && f(r)),
        _ => false,
    })
}

#[tokio::test]
async fn the_bar_follows_the_daemon_and_its_actions_round_trip() {
    let dir = hermetic().join("roundtrip");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("fiosd.sock");
    let engine = BarEngine::default();
    let a = engine.inner.add_simulator("iPhone 18 Pro", true);
    let b = engine.inner.add_simulator("iPad Pro", false);
    let _daemon = TestDaemon::start(&socket, engine.clone());

    let source = AutoSource::with_spawner(socket.clone(), DaemonPolicy::Auto, Some(Arc::new(FakeMac)));
    let (sink, mut rx) = channel();
    source.start(sink);

    // Handshake, subscription, then everything from `status`.
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Connecting));
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Connected));
    let (snap, _) = until(&mut rx, "first snapshot", |e| matches!(e, BarEvent::Snapshot(_))).await;
    let BarEvent::Snapshot(snap) = snap else { unreachable!() };
    assert_eq!(snap.simulators.len(), 2);
    let row_a = snap.simulators.iter().find(|r| r.udid == a).unwrap();
    assert_eq!(row_a.state, SimState::Booted);
    assert_eq!(row_a.light, LightStatus::Full);
    assert_eq!(row_a.memory.map(|m| m.bytes), Some(512 * 1024 * 1024));
    assert!(snap.helper.is_some());
    assert!(snap.savings.is_none());

    // Make Light on a running simulator: `slim` with the restart flag, the
    // slimmed event patches the row, the end comes after a fresh read.
    source.perform(ActionId(1), BarAction::MakeLight { udid: a.clone(), profile: ProfileChoice::EverythingOff });
    let (outcome, before) = finished(&mut rx, 1).await;
    assert_eq!(outcome, Ok(()));
    assert!(shows(&before, &a, |r| r.light == LightStatus::Light && r.disabled_count == 30), "{before:#?}");
    let last_snapshot = before.iter().rev().find_map(|e| match e {
        BarEvent::Snapshot(s) => Some(s.clone()),
        _ => None,
    });
    assert_eq!(last_snapshot.expect("a snapshot before the end").savings.map(|s| s.count), Some(1));
    {
        let slims = engine.slims.lock().unwrap();
        assert!(slims[0].full && slims[0].restart && slims[0].simulator == a);
    }

    // Start: the new `boot` request, then the world's boot event.
    source.perform(ActionId(2), BarAction::Boot { udid: b.clone() });
    let (outcome, before) = finished(&mut rx, 2).await;
    assert_eq!(outcome, Ok(()));
    assert!(shows(&before, &b, |r| r.state == SimState::Booted), "{before:#?}");

    // Make Full while it runs: light until it restarts.
    source.perform(ActionId(3), BarAction::MakeFull { udid: b.clone() });
    let (outcome, before) = finished(&mut rx, 3).await;
    assert_eq!(outcome, Ok(()));
    assert!(shows(&before, &b, |r| r.light == LightStatus::LightUntilRestart), "{before:#?}");

    // Stop.
    source.perform(ActionId(4), BarAction::ShutDown { udid: a.clone() });
    let (outcome, before) = finished(&mut rx, 4).await;
    assert_eq!(outcome, Ok(()));
    assert!(shows(&before, &a, |r| r.state == SimState::Shutdown && r.memory.is_none()), "{before:#?}");

    // A failed request: the daemon's error body becomes the banner text.
    source.perform(ActionId(5), BarAction::Boot { udid: "nope".into() });
    let (outcome, _) = finished(&mut rx, 5).await;
    let err = outcome.unwrap_err();
    assert!(err.message.contains("nope"), "{err:?}");

    // Leases taken by another client show on the row.
    let other =
        ClientOptions::new(ClientInfo::new("runner", "0", ClientKind::Test)).at(&socket).policy(DaemonPolicy::Require);
    let client = Client::connect(&other).await.unwrap();
    let grant =
        client.lease_acquire(LeaseAcquireParams { owner: Some("runner".into()), ..Default::default() }).await.unwrap();
    let leased = grant.lease.unwrap().udid;
    let (lease, _) = until(&mut rx, "lease", |e| matches!(e, BarEvent::Lease { lease: Some(_), .. })).await;
    assert!(
        matches!(lease, BarEvent::Lease { ref udid, lease: Some(ref l) } if *udid == leased && l.owner == "runner")
    );
    client.lease_release(LeaseReleaseParams { udid: leased.clone(), ..Default::default() }).await.unwrap();
    let (gone, _) = until(&mut rx, "lease end", |e| matches!(e, BarEvent::Lease { lease: None, .. })).await;
    assert!(matches!(gone, BarEvent::Lease { ref udid, lease: None } if *udid == leased));

    // Memory samples become per-row memory events, then a savings read.
    let (memory, _) = until(&mut rx, "memory", |e| matches!(e, BarEvent::Memory { .. })).await;
    assert!(
        matches!(memory, BarEvent::Memory { memory: Some(m), .. } if m.bytes == 512 * 1024 * 1024 && m.processes == 60)
    );
    until(&mut rx, "savings", |e| matches!(e, BarEvent::Savings(_))).await;

    source.stop();
}

#[tokio::test]
async fn without_a_daemon_it_works_directly_and_moves_to_the_daemon_when_it_appears() {
    let dir = hermetic().join("switch");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("fiosd.sock");
    let _ = std::fs::remove_file(&socket);

    let source = AutoSource::with_spawner(socket.clone(), DaemonPolicy::Auto, Some(Arc::new(FakeMac)));
    let (sink, mut rx) = channel();
    source.start(sink);
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Connecting));
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Direct));
    let (snap, _) = until(&mut rx, "direct snapshot", |e| matches!(e, BarEvent::Snapshot(_))).await;
    let BarEvent::Snapshot(snap) = snap else { unreachable!() };
    assert_eq!(snap.simulators.len(), 1);
    assert_eq!(snap.simulators[0].name, "Direct Phone");
    assert_eq!(snap.simulators[0].light, LightStatus::Full);

    // The helper actions run here in direct mode too; a refresh reads again.
    source.perform(ActionId(1), BarAction::Refresh);
    let (outcome, before) = finished(&mut rx, 1).await;
    assert_eq!(outcome, Ok(()));
    assert!(before.iter().any(|e| matches!(e, BarEvent::Snapshot(_))));

    // The daemon appears: the next poll moves to it.
    let engine = BarEngine::default();
    let udid = engine.inner.add_simulator("Daemon Phone", false);
    let daemon = TestDaemon::start(&socket, engine);
    until(&mut rx, "connected", |e| *e == BarEvent::Connection(Connection::Connected)).await;
    let (snap, _) = until(&mut rx, "daemon snapshot", |e| matches!(e, BarEvent::Snapshot(_))).await;
    let BarEvent::Snapshot(snap) = snap else { unreachable!() };
    assert_eq!(snap.simulators.iter().map(|r| r.udid.as_str()).collect::<Vec<_>>(), [udid.as_str()]);

    // It goes away: straight back to direct mode.
    drop(daemon);
    until(&mut rx, "direct again", |e| *e == BarEvent::Connection(Connection::Direct)).await;
    let (snap, _) = until(&mut rx, "direct snapshot", |e| matches!(e, BarEvent::Snapshot(_))).await;
    let BarEvent::Snapshot(snap) = snap else { unreachable!() };
    assert_eq!(snap.simulators[0].name, "Direct Phone");
    source.stop();
}

#[tokio::test]
async fn off_policy_never_uses_the_daemon() {
    let dir = hermetic().join("off");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("fiosd.sock");
    let _daemon = TestDaemon::start(&socket, BarEngine::default());
    let source = AutoSource::with_spawner(socket, DaemonPolicy::Off, Some(Arc::new(FakeMac)));
    let (sink, mut rx) = channel();
    source.start(sink);
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Connecting));
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Direct));
    let (snap, _) = until(&mut rx, "snapshot", |e| matches!(e, BarEvent::Snapshot(_))).await;
    assert!(matches!(snap, BarEvent::Snapshot(s) if s.simulators[0].name == "Direct Phone"));
    source.stop();
}

#[test]
fn the_daemon_only_source_reports_a_missing_daemon_and_refuses_actions() {
    let dir = hermetic().join("absent");
    let source = DaemonSource::at(dir.join("absent.sock"));
    let (sink, mut rx) = channel();
    source.start(sink);
    futures::executor::block_on(async {
        assert_eq!(rx.next().await, Some(BarEvent::Connection(Connection::Connecting)));
        match rx.next().await {
            Some(BarEvent::Connection(Connection::Unavailable(reason))) => assert!(reason.contains("fiosd")),
            other => panic!("unexpected {other:?}"),
        }
    });
    source.perform(ActionId(9), BarAction::Boot { udid: "U".into() });
    futures::executor::block_on(async {
        match rx.next().await {
            Some(BarEvent::ActionFinished { id, outcome: Err(e) }) => {
                assert_eq!(id, ActionId(9));
                assert!(e.next_step.unwrap().contains("fast-ios on"));
            }
            other => panic!("unexpected {other:?}"),
        }
    });
    source.stop();
}

#[test]
fn require_policy_reports_a_missing_daemon_instead_of_working_directly() {
    let dir = hermetic().join("require-absent");
    let source = AutoSource::with_spawner(dir.join("absent.sock"), DaemonPolicy::Require, Some(Arc::new(FakeMac)));
    let (sink, mut rx) = channel();
    source.start(sink);
    futures::executor::block_on(async {
        assert_eq!(rx.next().await, Some(BarEvent::Connection(Connection::Connecting)));
        match rx.next().await {
            Some(BarEvent::Connection(Connection::Unavailable(reason))) => assert!(reason.contains("fiosd")),
            other => panic!("unexpected {other:?}"),
        }
    });
    source.perform(ActionId(4), BarAction::MakeFull { udid: "U".into() });
    futures::executor::block_on(async {
        match rx.next().await {
            Some(BarEvent::ActionFinished { id, outcome: Err(e) }) => {
                assert_eq!(id, ActionId(4));
                assert!(e.next_step.unwrap().contains("fast-ios on"));
            }
            other => panic!("unexpected {other:?}"),
        }
    });
    source.stop();
}

#[tokio::test]
async fn require_policy_uses_the_daemon_when_it_answers() {
    let dir = hermetic().join("require-present");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("fiosd.sock");
    let _daemon = TestDaemon::start(&socket, BarEngine::default());
    let source = AutoSource::with_spawner(socket, DaemonPolicy::Require, Some(Arc::new(FakeMac)));
    let (sink, mut rx) = channel();
    source.start(sink);
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Connecting));
    assert_eq!(next_event(&mut rx).await, BarEvent::Connection(Connection::Connected));
    source.stop();
}
