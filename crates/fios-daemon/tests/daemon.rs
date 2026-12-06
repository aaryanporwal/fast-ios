//! End to end: a daemon on its own thread and runtime, clients on the
//! test's runtime, talking over a real Unix socket.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use fios_core::Result;
use fios_daemon::client::{Backoff, ClientOptions, DaemonPolicy, Subscriber, SubscriberItem};
use fios_daemon::{
    Client, Cx, DaemonConfig, DaemonHandle, Engine, Exit, HttpMount, MemoryEngine, Schedule, StopSignal, WorldScan,
};
use fios_proto::event::{Event, EventEnvelope, EventKind, LeaseEndReason};
use fios_proto::frame::{self, FrameReader};
use fios_proto::handshake::{ClientInfo, ClientKind, Hello};
use fios_proto::message::{ClientMessage, Reply, ServerMessage};
use fios_proto::request::*;
use fios_proto::response::{Output, Response};
use fios_proto::view::SimulatorView;
use futures::future::BoxFuture;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;

struct TestDaemon {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    stop: StopSignal,
    thread: Option<std::thread::JoinHandle<Result<Exit>>>,
}

impl TestDaemon {
    fn start<E: Engine + Send>(engine: E, tweak: impl FnOnce(&mut DaemonConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("fiosd.sock");
        Self::start_at(dir, socket, engine, tweak)
    }

    fn start_at<E: Engine + Send>(
        dir: tempfile::TempDir,
        socket: PathBuf,
        engine: E,
        tweak: impl FnOnce(&mut DaemonConfig),
    ) -> Self {
        let mut config = DaemonConfig::at(&socket);
        config.schedule = Schedule::quiet();
        config.watch_fs = false;
        config.shutdown_grace = Duration::from_millis(300);
        tweak(&mut config);
        let stop = StopSignal::new();
        let s = stop.clone();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(fios_daemon::serve(config, engine, s))
        });
        wait_for(&socket);
        Self { _dir: dir, socket, stop, thread: Some(thread) }
    }

    fn opts(&self) -> ClientOptions {
        ClientOptions::new(ClientInfo::new("test", "0.0.0", ClientKind::Test))
            .at(&self.socket)
            .policy(DaemonPolicy::Require)
    }

    async fn client(&self) -> Client {
        Client::connect(&self.opts()).await.unwrap()
    }

    fn join(&mut self) -> Result<Exit> {
        self.thread.take().unwrap().join().unwrap()
    }

    fn stop(mut self) -> Exit {
        self.stop.stop("test over", false);
        self.join().unwrap()
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop.stop("test dropped", false);
            let _ = self.join();
        }
    }
}

fn wait_for(socket: &Path) {
    for _ in 0..500 {
        // Connecting, not the file existing: a stale socket file exists
        // before the daemon replaces it.
        if std::os::unix::net::UnixStream::connect(socket).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the daemon did not start");
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn next_of(sub: &mut fios_daemon::client::Subscription, kind: EventKind) -> EventEnvelope {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let e = sub.next().await.expect("subscription ended");
            if e.event.kind() == kind {
                return e;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {kind:?} event"))
}

fn lease(bind: LeaseBind) -> LeaseAcquireParams {
    LeaseAcquireParams { owner: Some("agent".into()), bind, ..Default::default() }
}

#[tokio::test]
async fn handshake_ping_and_requests() {
    let engine = MemoryEngine::new();
    engine.add_simulator("iPhone 18 Pro", false);
    let d = TestDaemon::start(engine.clone(), |_| {});
    assert!(engine.was_started());
    let c = d.client().await;
    let w = c.welcome();
    assert_eq!(w.protocol, fios_proto::PROTOCOL_VERSION);
    assert!(w.has("events") && w.has("leases.connection") && w.has("cancel"));
    assert_eq!(w.connection, 1);
    let pong = c.ping().await.unwrap();
    assert_eq!(pong.connections, 1);
    assert_eq!(pong.in_flight, 0);

    let status = c.status(StatusParams::default()).await.unwrap();
    assert_eq!(status.get("simulators").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(status.get("schemaVersion").unwrap(), 1);

    let grant = c.lease_acquire(lease(LeaseBind::Ttl)).await.unwrap();
    let udid = grant.lease.unwrap().udid;
    assert_eq!(c.leases(DeviceSetParams::default()).await.unwrap().leases.len(), 1);
    let out = c.lease_release(LeaseReleaseParams { udid: udid.clone(), ..Default::default() }).await.unwrap();
    assert!(out.released);

    // An engine error keeps its code.
    let err =
        c.request(Request::Slim(SlimParams { simulator: "nope".into(), ..Default::default() })).await.unwrap_err();
    assert_eq!(err.code(), "simulator");

    drop(c);
    assert_eq!(d.stop(), Exit::Stopped);
    assert!(engine.was_stopped());
}

#[tokio::test]
async fn a_lease_bound_to_a_connection_ends_when_it_closes() {
    let engine = MemoryEngine::new();
    let d = TestDaemon::start(engine.clone(), |_| {});
    let watcher = d.client().await;
    let mut sub = watcher
        .subscribe(SubscribeParams { kinds: vec![EventKind::LeaseReleased], ..Default::default() })
        .await
        .unwrap();

    let agent = d.client().await;
    let grant = agent.lease_acquire(lease(LeaseBind::Connection)).await.unwrap();
    let udid = grant.lease.unwrap().udid;
    assert!(matches!(grant.bound_to, Some(fios_proto::view::BoundTo::Connection { connection: 2, .. })));
    // A TTL lease on the same connection survives the close.
    agent.lease_acquire(lease(LeaseBind::Ttl)).await.unwrap();
    assert_eq!(engine.leases().len(), 2);

    drop(agent);
    let e = next_of(&mut sub, EventKind::LeaseReleased).await;
    match e.event {
        Event::LeaseReleased { udid: u, reason, .. } => {
            assert_eq!(u, udid);
            assert_eq!(reason, LeaseEndReason::ConnectionClosed);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(engine.leases().len(), 1);
}

#[tokio::test]
async fn dropping_a_request_cancels_it_on_the_daemon() {
    let engine = MemoryEngine::new().with_boot_delay(Duration::from_secs(30));
    let d = TestDaemon::start(engine.clone(), |_| {});
    let c = d.client().await;
    let req = c.lease_acquire(lease(LeaseBind::Ttl));
    // The claim exists while it "boots"...
    let timed_out = tokio::time::timeout(Duration::from_millis(300), req).await;
    assert!(timed_out.is_err());
    // ...and is undone when the request is dropped.
    eventually("the claim to be undone", || engine.leases().is_empty()).await;
    let mut idle = false;
    for _ in 0..500 {
        if c.ping().await.unwrap().in_flight == 0 {
            idle = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(idle, "the cancelled request still counts as in flight");
}

async fn raw(
    socket: &Path,
) -> (FrameReader<BufReader<tokio::net::unix::OwnedReadHalf>>, tokio::net::unix::OwnedWriteHalf) {
    let s = UnixStream::connect(socket).await.unwrap();
    let (r, mut w) = s.into_split();
    let mut r = FrameReader::new(BufReader::new(r));
    let hello = ClientMessage::Hello(Hello::new(ClientInfo::new("raw", "0", ClientKind::Test)));
    frame::write_frame(&mut w, &hello).await.unwrap();
    assert!(matches!(r.next::<ServerMessage>().await.unwrap(), Some(ServerMessage::Welcome(_))));
    (r, w)
}

#[tokio::test]
async fn the_wire_protocol_answers_cancel_unknown_methods_and_bad_lines() {
    let engine = MemoryEngine::new().with_boot_delay(Duration::from_secs(30));
    let d = TestDaemon::start(engine.clone(), |_| {});
    let (mut r, mut w) = raw(&d.socket).await;

    let req = ClientMessage::Request { id: 7, request: Request::LeaseAcquire(lease(LeaseBind::Ttl)) };
    frame::write_frame(&mut w, &req).await.unwrap();
    // Progress first ("Booting …").
    match r.next::<ServerMessage>().await.unwrap().unwrap() {
        ServerMessage::Progress { id: 7, progress } => assert!(progress.message.unwrap().starts_with("Booting")),
        other => panic!("{other:?}"),
    }
    frame::write_frame(&mut w, &ClientMessage::Cancel { id: 7 }).await.unwrap();
    match r.next::<ServerMessage>().await.unwrap().unwrap() {
        ServerMessage::Response { id: 7, reply: Reply::Error(e) } => assert_eq!(e.code, "cancelled"),
        other => panic!("{other:?}"),
    }
    eventually("the claim to be undone", || engine.leases().is_empty()).await;

    frame::write_line(&mut w, "{\"type\":\"request\",\"id\":8,\"request\":{\"method\":\"teleport\",\"params\":{}}}\n")
        .await
        .unwrap();
    match r.next::<ServerMessage>().await.unwrap().unwrap() {
        ServerMessage::Response { id: 8, reply: Reply::Error(e) } => assert_eq!(e.code, "unknown_method"),
        other => panic!("{other:?}"),
    }
    frame::write_line(
        &mut w,
        "{\"type\":\"request\",\"id\":9,\"request\":{\"method\":\"slim\",\"params\":{\"strict\":3}}}\n",
    )
    .await
    .unwrap();
    match r.next::<ServerMessage>().await.unwrap().unwrap() {
        ServerMessage::Response { id: 9, reply: Reply::Error(e) } => assert_eq!(e.code, "bad_message"),
        other => panic!("{other:?}"),
    }
    // Garbage without an id is skipped; the connection still works.
    frame::write_line(&mut w, "not json\n").await.unwrap();
    frame::write_frame(&mut w, &ClientMessage::Request { id: 10, request: Request::Ping }).await.unwrap();
    match r.next::<ServerMessage>().await.unwrap().unwrap() {
        ServerMessage::Response { id: 10, reply: Reply::Ok(Response::Pong(_)) } => {}
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_bad_handshake_is_rejected() {
    let d = TestDaemon::start(MemoryEngine::new(), |_| {});
    let s = UnixStream::connect(&d.socket).await.unwrap();
    let (r, mut w) = s.into_split();
    let mut r = FrameReader::new(BufReader::new(r));
    let mut hello = Hello::new(ClientInfo::new("future", "9", ClientKind::Test));
    hello.protocol = 99;
    hello.min_protocol = 50;
    frame::write_frame(&mut w, &ClientMessage::Hello(hello)).await.unwrap();
    match r.next::<ServerMessage>().await.unwrap().unwrap() {
        ServerMessage::Rejected { error } => assert_eq!(error.code, "protocol_mismatch"),
        other => panic!("{other:?}"),
    }
    assert!(r.next::<ServerMessage>().await.unwrap().is_none(), "closed after rejecting");
}

#[tokio::test]
async fn subscriptions_replay_after_reconnecting() {
    let engine = MemoryEngine::new();
    let udid = engine.add_simulator("Phone", false);
    let d = TestDaemon::start(engine.clone(), |_| {});
    let c = d.client().await;
    let slim = || Request::Slim(SlimParams { simulator: udid.clone(), ..Default::default() });

    let mut sub = c.subscribe(SubscribeParams { snapshot: true, ..Default::default() }).await.unwrap();
    assert_eq!(sub.info.snapshot.as_ref().unwrap().simulators.len(), 1);
    let instance = sub.info.instance.clone();
    c.request(slim()).await.unwrap();
    let seen = next_of(&mut sub, EventKind::SimulatorSlimmed).await;
    drop(sub);

    // Missed while away.
    c.request(Request::Off(OffParams { simulator: udid.clone(), ..Default::default() })).await.unwrap();
    let mut sub = c
        .subscribe(SubscribeParams {
            since_seq: Some(seen.seq),
            instance: Some(instance.clone()),
            kinds: vec![EventKind::SimulatorMadeFull],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(sub.info.replayed, 1);
    assert_eq!(sub.info.missed, None);
    let replayed = next_of(&mut sub, EventKind::SimulatorMadeFull).await;
    assert!(replayed.seq > seen.seq);

    // A different instance replays everything still buffered.
    let sub = c
        .subscribe(SubscribeParams { since_seq: Some(1_000), instance: Some("old".into()), ..Default::default() })
        .await
        .unwrap();
    assert!(sub.info.replayed >= 3, "{:?}", sub.info);

    let unsub = c.request(Request::Unsubscribe(UnsubscribeParams { subscription: 12345 })).await.unwrap();
    assert!(matches!(unsub, Response::Unsubscribed(u) if !u.existed));
}

#[tokio::test]
async fn progress_streams_before_the_answer() {
    let engine = MemoryEngine::new();
    let udid = engine.add_simulator("Phone", true);
    let d = TestDaemon::start(engine, |_| {});
    let c = d.client().await;
    let mut steps = Vec::new();
    let r = c
        .request_with_progress(
            Request::Heal(HealParams { simulator: udid, seconds: Some(2), ..Default::default() }),
            |p| steps.push(p),
        )
        .await
        .unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[1].data.as_ref().unwrap()["seconds"], 2);
    assert_eq!(r.output().unwrap().get("seconds").unwrap(), 2);
}

#[tokio::test]
async fn shutdown_daemon_restarts_and_cleans_up() {
    let engine = MemoryEngine::new();
    let mut d = TestDaemon::start(engine.clone(), |_| {});
    let c = d.client().await;
    let mut sub = c.subscribe(SubscribeParams::default()).await.unwrap();
    let s = c.shutdown_daemon(ShutdownDaemonParams { reason: Some("upgrade".into()), restart: true }).await.unwrap();
    assert!(s.restart);
    match next_of(&mut sub, EventKind::DaemonStopping).await.event {
        Event::DaemonStopping { reason } => assert_eq!(reason, "upgrade"),
        other => panic!("{other:?}"),
    }
    let exit = d.join().unwrap();
    assert_eq!(exit, Exit::Restart);
    assert_eq!(exit.code(), 75);
    assert!(engine.was_stopped());
    assert!(!d.socket.exists());
    // The connection is closed; the client notices.
    eventually("the client to see the close", || c.is_closed()).await;
    let err = c.ping().await.unwrap_err();
    assert_eq!(err.code(), "disconnected");
}

#[tokio::test]
async fn shutdown_cancels_requests_after_the_grace_period() {
    let engine = MemoryEngine::new().with_boot_delay(Duration::from_secs(30));
    let d = TestDaemon::start(engine.clone(), |c| c.shutdown_grace = Duration::from_millis(100));
    let c = d.client().await;
    let stop = d.stop.clone();
    let req = tokio::spawn({
        let c = c.clone();
        async move { c.lease_acquire(lease(LeaseBind::Ttl)).await }
    });
    eventually("the claim", || !engine.leases().is_empty()).await;
    stop.stop("test", false);
    let err = req.await.unwrap().unwrap_err();
    assert_eq!(err.code(), "shutting_down");
    assert_eq!(d.stop(), Exit::Stopped);
    // Cancelled while preparing: undone.
    assert!(engine.leases().is_empty());
}

#[tokio::test]
async fn a_second_daemon_refuses_to_start() {
    let d = TestDaemon::start(MemoryEngine::new(), |_| {});
    let config = DaemonConfig::at(&d.socket);
    let err = fios_daemon::serve(config, MemoryEngine::new(), StopSignal::new()).await.unwrap_err();
    assert_eq!(err.code(), "daemon_running");
    // The first one still answers.
    d.client().await.ping().await.unwrap();
}

#[tokio::test]
async fn a_stale_socket_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("fiosd.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let d = TestDaemon::start_at(dir, socket, MemoryEngine::new(), |_| {});
    d.client().await.ping().await.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&d.socket).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[tokio::test]
async fn the_world_reports_boots_stops_and_crashes() {
    let engine = MemoryEngine::new();
    let a = engine.add_simulator("A", false);
    let d = TestDaemon::start(engine.clone(), |c| c.schedule.refresh = Duration::from_millis(30));
    let c = d.client().await;
    let mut sub = c.subscribe(SubscribeParams { udid: Some(a.clone()), ..Default::default() }).await.unwrap();

    // Leasing boots it.
    c.lease_acquire(lease(LeaseBind::Ttl)).await.unwrap();
    next_of(&mut sub, EventKind::SimulatorBooted).await;

    // It stops behind the daemon's back while leased: a crash.
    engine.set_state(&a, "Shutdown");
    match next_of(&mut sub, EventKind::SimulatorShutDown).await.event {
        Event::SimulatorShutDown { expected, .. } => assert!(!expected),
        other => panic!("{other:?}"),
    }
    next_of(&mut sub, EventKind::SimulatorCrashed).await;

    // A requested stop is expected.
    engine.set_state(&a, "Booted");
    next_of(&mut sub, EventKind::SimulatorBooted).await;
    c.request(Request::Shutdown(ShutdownParams { simulator: a.clone(), ..Default::default() })).await.unwrap();
    match next_of(&mut sub, EventKind::SimulatorShutDown).await.event {
        Event::SimulatorShutDown { expected, .. } => assert!(expected),
        other => panic!("{other:?}"),
    }

    // Removal.
    engine.remove_simulator(&a);
    next_of(&mut sub, EventKind::SimulatorRemoved).await;
}

#[tokio::test]
async fn heal_tasks_follow_booted_light_simulators() {
    let engine = MemoryEngine::new();
    let a = engine.add_simulator("A", false);
    let d = TestDaemon::start(engine.clone(), |c| c.schedule.refresh = Duration::from_millis(30));
    let c = d.client().await;
    let mut sub = c.subscribe(SubscribeParams { kinds: vec![EventKind::Repair], ..Default::default() }).await.unwrap();
    // Leased light: booted and light, so it is healed.
    c.lease_acquire(lease(LeaseBind::Ttl)).await.unwrap();
    next_of(&mut sub, EventKind::Repair).await;
    eventually("a heal task", || engine.healing() == vec![a.clone()]).await;
    engine.set_state(&a, "Shutdown");
    eventually("the heal task to stop", || engine.healing().is_empty()).await;
}

#[tokio::test]
async fn memory_samples_and_reaping_run_on_schedule() {
    let engine = MemoryEngine::new();
    engine.add_simulator("A", false);
    let d = TestDaemon::start(engine.clone(), |c| {
        c.schedule.memory_sample = Duration::from_millis(30);
        c.schedule.reap = Duration::from_millis(30);
    });
    let c = d.client().await;
    let mut sub = c.subscribe(SubscribeParams::default()).await.unwrap();
    next_of(&mut sub, EventKind::MemorySample).await;
    c.lease_acquire(LeaseAcquireParams { ttl_seconds: Some(0), ..lease(LeaseBind::Ttl) }).await.unwrap();
    match next_of(&mut sub, EventKind::LeaseReleased).await.event {
        Event::LeaseReleased { reason, .. } => assert_eq!(reason, LeaseEndReason::Expired),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn new_device_folders_reach_the_engine() {
    let engine = MemoryEngine::new();
    let dir = tempfile::tempdir().unwrap();
    let set = dir.path().join("Devices");
    std::fs::create_dir_all(&set).unwrap();
    let d = TestDaemon::start(engine.clone(), |c| {
        c.watch_fs = true;
        c.watch_sets = vec![set.clone()];
    });
    let udid = "9F3B8E4A-1111-2222-3333-444455556666";
    let folder = set.join(udid);
    std::fs::create_dir_all(&folder).unwrap();
    let mut plist = plist::Dictionary::new();
    plist.insert("state".into(), plist::Value::Integer(1.into()));
    plist::Value::Dictionary(plist).to_file_xml(folder.join("device.plist")).unwrap();
    eventually("the engine to hear of the new device", || !engine.new_devices().is_empty()).await;
    let nd = &engine.new_devices()[0];
    assert_eq!(nd.udid, udid);
    assert!(nd.is_shutdown);
    drop(d);
}

#[tokio::test]
async fn a_subscriber_survives_a_daemon_restart() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("fiosd.sock");
    let first = TestDaemon::start_at(tempfile::tempdir().unwrap(), socket.clone(), MemoryEngine::new(), |_| {});
    let opts = first.opts();
    let mut subscriber = Subscriber::new(opts, SubscribeParams::default())
        .with_backoff(Backoff::new(Duration::from_millis(20), Duration::from_millis(100)));
    let one = match subscriber.next().await {
        SubscriberItem::Connected(info) => info.instance,
        other => panic!("{other:?}"),
    };
    first.stop();
    // Events until the close, then a disconnect.
    loop {
        match tokio::time::timeout(Duration::from_secs(5), subscriber.next()).await.unwrap() {
            SubscriberItem::Event(_) => continue,
            SubscriberItem::Disconnected { .. } => break,
            other => panic!("{other:?}"),
        }
    }
    let second = TestDaemon::start_at(dir, socket, MemoryEngine::new(), |_| {});
    let two = loop {
        match tokio::time::timeout(Duration::from_secs(5), subscriber.next()).await.unwrap() {
            SubscriberItem::Connected(info) => break info,
            SubscriberItem::Disconnected { .. } => continue,
            other => panic!("{other:?}"),
        }
    };
    assert_ne!(two.instance, one);
    // Resuming from another instance replays the new daemon's buffer.
    assert!(two.replayed >= 1, "{two:?}");
    drop(second);
}

/// A mount that opens an in-process connection, leases with it, and closes it.
struct LeaseThenClose {
    done: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<String>>>,
}

impl HttpMount for LeaseThenClose {
    fn name(&self) -> &str {
        "test-mount"
    }
    fn capability(&self) -> Option<&str> {
        Some(fios_proto::handshake::capability::MCP_HTTP)
    }
    fn serve(&self, daemon: DaemonHandle, stop: CancellationToken) -> BoxFuture<'static, Result<()>> {
        let done = self.done.lock().unwrap().take();
        Box::pin(async move {
            let conn = daemon.connect(ClientInfo::new("mcp", "1", ClientKind::Mcp)).await?;
            assert!(matches!(conn.request(Request::Ping).await?, Response::Pong(_)));
            let r = conn.request(Request::LeaseAcquire(lease(LeaseBind::Connection))).await?;
            let Response::LeaseAcquired(g) = r else { panic!("{r:?}") };
            if let Some(done) = done {
                let _ = done.send(g.lease.unwrap().udid);
            }
            drop(conn);
            stop.cancelled().await;
            Ok(())
        })
    }
}

#[tokio::test]
async fn mounts_get_in_process_connections() {
    let engine = MemoryEngine::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mount = Arc::new(LeaseThenClose { done: std::sync::Mutex::new(Some(tx)) });
    let d = TestDaemon::start(engine.clone(), |c| c.mounts.push(mount));
    let c = d.client().await;
    assert!(c.welcome().has("mcp.http"));
    let udid = tokio::time::timeout(Duration::from_secs(5), rx).await.unwrap().unwrap();
    // Dropping the in-process connection ended its lease, as a socket close does.
    let mut sub = c.subscribe(SubscribeParams { since_seq: Some(0), ..Default::default() }).await.unwrap();
    match next_of(&mut sub, EventKind::LeaseReleased).await.event {
        Event::LeaseReleased { udid: u, reason, .. } => {
            assert_eq!(u, udid);
            assert_eq!(reason, LeaseEndReason::ConnectionClosed);
        }
        other => panic!("{other:?}"),
    }
    assert!(engine.leases().is_empty());
}

/// An engine that reads simulators through simctl, to prove the daemon's
/// tasks run against the configured host (here a fake Mac).
struct SimctlEngine;

impl Engine for SimctlEngine {
    async fn status(&self, _cx: &Cx, _p: StatusParams) -> Result<Output> {
        let out = fios_host::xcrun(["simctl", "list", "devices", "-j"]).await?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        let n: usize =
            v["devices"].as_object().map(|m| m.values().map(|a| a.as_array().map_or(0, Vec::len)).sum()).unwrap_or(0);
        Ok(Output(serde_json::json!({ "count": n, "now": fios_core::json::date::format(&fios_host::clock::now()) })))
    }

    async fn scan(&self, _cx: &Cx) -> Result<WorldScan> {
        let out = fios_host::xcrun(["simctl", "list", "devices", "-j"]).await?;
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        let mut sims = Vec::new();
        for (runtime, list) in v["devices"].as_object().into_iter().flatten() {
            for d in list.as_array().into_iter().flatten() {
                sims.push(SimulatorView {
                    udid: d["udid"].as_str().unwrap_or_default().into(),
                    name: d["name"].as_str().unwrap_or_default().into(),
                    state: d["state"].as_str().unwrap_or_default().into(),
                    is_available: true,
                    runtime_identifier: runtime.clone(),
                    device_type_identifier: None,
                    device_set: None,
                    light: None,
                    disabled_count: None,
                    from_pool: false,
                    leased_by: None,
                    memory_mb: None,
                    processes: None,
                });
            }
        }
        Ok(WorldScan { simulators: sims, ..Default::default() })
    }
}

#[tokio::test]
async fn engine_work_runs_against_the_configured_host() {
    let mac = fios_fake::FakeMac::new();
    let udid = mac.add_device("Phone", "iPhone 18 Pro", None);
    let host = fios_daemon::HostContext::new(mac.spawner(), mac.clock());
    let d = TestDaemon::start(SimctlEngine, |c| {
        c.host = host;
        c.schedule.refresh = Duration::from_millis(30);
    });
    let c = d.client().await;
    let status = c.status(StatusParams::default()).await.unwrap();
    assert_eq!(status.get("count").unwrap(), 1);
    assert_eq!(status.get("now").unwrap(), "2026-12-03T05:00:00Z");
    // Events are stamped by the fake clock, and the world sees the fake boot.
    let mut sub = c.subscribe(SubscribeParams { since_seq: Some(0), ..Default::default() }).await.unwrap();
    let started = next_of(&mut sub, EventKind::DaemonStarted).await;
    assert_eq!(fios_core::json::date::format(&started.at), "2026-12-03T05:00:00Z");
    mac.boot(&udid).unwrap();
    match next_of(&mut sub, EventKind::SimulatorBooted).await.event {
        Event::SimulatorBooted { udid: u, .. } => assert_eq!(u, udid),
        other => panic!("{other:?}"),
    }
    assert!(mac.calls_matching(&fios_fake::Matcher::simctl("list")).len() >= 2);
}
