//! FiosEngine through the real daemon: a socket in a temporary folder, the
//! daemon on its own thread, a fake simctl (fios-fake's FakeSim) behind
//! every tool, and clients on the test's runtime.
//!
//! The state folder and the disabled-store root are process-wide, so every
//! test shares one temporary folder and holds one lock.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use fios_core::Result;
use fios_core::model::{Lease, LeaseStatus, MemoryStatus, PoolDevice, ProcessRef};
use fios_daemon::client::{ClientOptions, DaemonPolicy, Subscription};
use fios_daemon::{Client, DaemonConfig, Exit, HostContext, Schedule, StopSignal};
use fios_engine::daemon::FiosEngine;
use fios_fake::FakeSim;
use fios_lease::store;
use fios_proto::event::{Event, EventEnvelope, EventKind, LeaseEndReason, SlimReason};
use fios_proto::handshake::{ClientInfo, ClientKind};
use fios_proto::request::*;
use fios_proto::response::{GrantStatus, Response};
use fios_proto::view::BoundTo;
use fios_sim::{disabled_store, state_store};

// MARK: - Shared state folder

struct Shared {
    dir: tempfile::TempDir,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| Shared { dir: tempfile::tempdir().unwrap() })
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Takes the lock and starts from an empty state folder and overrides root.
async fn fresh() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = LOCK.lock().await;
    let root = shared().dir.path();
    let state = root.join("state");
    let tmp = root.join("private-var-tmp");
    let _ = std::fs::remove_dir_all(&state);
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    fios_host::paths::override_state_dir(Some(state));
    disabled_store::override_root(Some(tmp));
    guard
}

fn roomy() -> MemoryStatus {
    MemoryStatus { available_mb: 16_000, total_mb: 24_576, pressure: "normal".into() }
}

fn critical() -> MemoryStatus {
    MemoryStatus { available_mb: 600, total_mb: 24_576, pressure: "critical".into() }
}

/// A fake simctl whose runtime honours the disabled store, as the real one does.
fn fake() -> FakeSim {
    let sim = FakeSim::new();
    sim.honour_with(|udid| disabled_store::disabled_labels(udid).into_iter().collect());
    sim
}

// MARK: - A daemon on its own thread

struct TestDaemon {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    stop: StopSignal,
    thread: Option<std::thread::JoinHandle<Result<Exit>>>,
}

impl TestDaemon {
    fn start(sim: &FakeSim, engine: FiosEngine, tweak: impl FnOnce(&mut DaemonConfig)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("fiosd.sock");
        let mut config = DaemonConfig::at(&socket);
        config.schedule = Schedule::quiet();
        config.watch_fs = false;
        config.shutdown_grace = Duration::from_millis(300);
        config.host = HostContext { spawner: Some(sim.spawner()), clock: None };
        tweak(&mut config);
        let stop = StopSignal::new();
        let s = stop.clone();
        // A default-sized thread: the engine boxes its large futures.
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(fios_daemon::serve(config, engine, s))
        });
        for _ in 0..500 {
            if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
                return Self { _dir: dir, socket, stop, thread: Some(thread) };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the daemon did not start");
    }

    async fn client(&self) -> Client {
        let opts = ClientOptions::new(ClientInfo::new("test", "0.0.0", ClientKind::Test))
            .at(&self.socket)
            .policy(DaemonPolicy::Require);
        Client::connect(&opts).await.unwrap()
    }

    fn stop(mut self) -> Exit {
        self.stop.stop("test over", false);
        self.thread.take().unwrap().join().unwrap().unwrap()
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(t) = self.thread.take() {
            self.stop.stop("test dropped", false);
            let _ = t.join();
        }
    }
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

async fn next_matching(sub: &mut Subscription, what: &str, f: impl Fn(&Event) -> bool) -> EventEnvelope {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = sub.next().await.expect("subscription ended");
            if f(&e.event) {
                return e;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {what} event"))
}

/// Every event so far (replayed) and from now on.
async fn subscribe_all(c: &Client, kinds: Vec<EventKind>) -> Subscription {
    c.subscribe(SubscribeParams { kinds, since_seq: Some(0), ..Default::default() }).await.unwrap()
}

fn lease_params(bind: LeaseBind) -> LeaseAcquireParams {
    LeaseAcquireParams { owner: Some("agent".into()), full: true, bind, ..Default::default() }
}

fn stored_lease(udid: &str) -> Option<Lease> {
    store::load().leases.get(udid).cloned()
}

// MARK: - Tests

#[tokio::test]
async fn a_lease_bound_to_a_connection_ends_when_it_closes() {
    let _g = fresh().await;
    let sim = fake();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |_| {});
    let watcher = d.client().await;
    let mut sub = subscribe_all(&watcher, vec![EventKind::LeaseAcquired, EventKind::LeaseReleased]).await;

    let agent = d.client().await;
    let grant = agent.lease_acquire(lease_params(LeaseBind::Connection)).await.unwrap();
    assert_eq!(grant.status, GrantStatus::Leased, "{:?}", grant.output);
    let lease = grant.lease.clone().unwrap();
    let udid = lease.udid.clone();
    assert!(matches!(grant.bound_to, Some(BoundTo::Connection { client: ClientKind::Test, .. })));
    assert_eq!(grant.output.get("status").unwrap(), "leased");
    assert_eq!(grant.output.get("owner").unwrap(), "agent");
    assert_eq!(grant.output.get("schemaVersion").unwrap(), 1);
    // The simulator was created and booted on the fake Mac, and leases.json has it.
    assert_eq!(sim.device(&udid).unwrap().state, "Booted");
    let stored = stored_lease(&udid).unwrap();
    assert_eq!(stored.status, LeaseStatus::Ready);
    assert_eq!(stored.owner, "agent");
    assert_eq!(stored.owner_process, None, "a test client has no process to fall back to");

    let e = next_matching(&mut sub, "lease_acquired", |e| matches!(e, Event::LeaseAcquired { .. })).await;
    assert!(matches!(e.event, Event::LeaseAcquired { udid: ref u, .. } if *u == udid));

    // `leases` lists it with its binding.
    let list = watcher.leases(DeviceSetParams::default()).await.unwrap();
    assert_eq!(list.leases.len(), 1);
    assert!(matches!(list.leases[0].bound_to, BoundTo::Connection { .. }));
    assert_eq!(list.output.unwrap().get("leases").unwrap().as_array().unwrap().len(), 1);

    // A TTL lease on the same connection survives the close.
    let ttl = agent.lease_acquire(lease_params(LeaseBind::Ttl)).await.unwrap();
    let ttl_udid = ttl.lease.unwrap().udid;
    assert_ne!(ttl_udid, udid);

    drop(agent);
    let e = next_matching(&mut sub, "lease_released", |e| matches!(e, Event::LeaseReleased { .. })).await;
    match e.event {
        Event::LeaseReleased { udid: u, reason, owner } => {
            assert_eq!(u, udid);
            assert_eq!(reason, LeaseEndReason::ConnectionClosed);
            assert_eq!(owner, "agent");
        }
        other => panic!("{other:?}"),
    }
    eventually("the lease to leave leases.json", || stored_lease(&udid).is_none()).await;
    assert!(stored_lease(&ttl_udid).is_some());
    drop(watcher);
    assert_eq!(d.stop(), Exit::Stopped);
}

#[tokio::test]
async fn release_renew_and_ttl_leases() {
    let _g = fresh().await;
    let sim = fake();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |_| {});
    let c = d.client().await;
    let mut sub = subscribe_all(&c, vec![EventKind::LeaseRenewed, EventKind::LeaseReleased]).await;

    let grant = c.lease_acquire(LeaseAcquireParams { ttl_seconds: Some(120), ..lease_params(LeaseBind::Ttl) }).await;
    let lease = grant.unwrap().lease.unwrap();
    // The TTL counts from when the lease is ready, a moment after it was
    // claimed, and both times are stored in whole seconds.
    let ttl = (lease.expires_at - lease.leased_at).num_seconds();
    assert!((120..=121).contains(&ttl), "TTL {ttl}");
    assert_eq!(stored_lease(&lease.udid).unwrap().owner_process, None, "TTL only: no owner process");

    let renewed = c
        .request(Request::LeaseRenew(LeaseRenewParams { udid: lease.udid.to_lowercase(), ttl_seconds: Some(3600) }))
        .await
        .unwrap();
    let Response::LeaseRenewed(r) = renewed else { panic!("{renewed:?}") };
    assert_eq!(r.udid, lease.udid);
    assert!(r.expires_at > lease.expires_at);
    assert_eq!(stored_lease(&lease.udid).unwrap().expires_at, r.expires_at);
    next_matching(&mut sub, "lease_renewed", |e| matches!(e, Event::LeaseRenewed { .. })).await;

    let err =
        c.request(Request::LeaseRenew(LeaseRenewParams { udid: "NOPE".into(), ttl_seconds: None })).await.unwrap_err();
    assert_eq!(err.code(), "invalid_arguments");

    let out = c
        .lease_release(LeaseReleaseParams { udid: lease.udid.clone(), shutdown: true, ..Default::default() })
        .await
        .unwrap();
    assert!(out.released);
    assert_eq!(out.output.get("status").unwrap(), "released");
    assert_eq!(sim.device(&lease.udid).unwrap().state, "Shutdown");
    let e = next_matching(&mut sub, "lease_released", |e| matches!(e, Event::LeaseReleased { .. })).await;
    assert!(matches!(e.event, Event::LeaseReleased { reason: LeaseEndReason::Released, .. }));

    let again = c.lease_release(LeaseReleaseParams { udid: lease.udid.clone(), ..Default::default() }).await.unwrap();
    assert!(!again.released);
    assert_eq!(again.output.get("status").unwrap(), "not-leased");
}

#[tokio::test]
async fn a_lease_refused_for_memory_is_an_answer() {
    let _g = fresh().await;
    let sim = fake();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(critical()), |_| {});
    let c = d.client().await;
    let grant =
        c.lease_acquire(LeaseAcquireParams { wait_seconds: Some(0), ..lease_params(LeaseBind::Ttl) }).await.unwrap();
    assert_eq!(grant.status, GrantStatus::Refused);
    assert!(grant.lease.is_none());
    assert_eq!(grant.output.get("status").unwrap(), "refused");
    assert_eq!(grant.output.get("reason").unwrap(), "memory");
    assert!(store::load().leases.is_empty());
}

#[tokio::test]
async fn a_cancelled_lease_leaves_no_ticket_behind() {
    let _g = fresh().await;
    let sim = fake();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(critical()), |_| {});
    let c = d.client().await;
    // Memory stays short, so the request waits in the queue…
    let req = c.lease_acquire(LeaseAcquireParams { wait_seconds: Some(120), ..lease_params(LeaseBind::Ttl) });
    let waited = tokio::time::timeout(Duration::from_millis(500), req).await;
    assert!(waited.is_err(), "it should still be waiting");
    // …and dropping it (the client cancels) takes its ticket out.
    eventually("the ticket to be removed", || store::load().queue.is_empty()).await;
    assert!(store::load().leases.is_empty());
    let mut idle = false;
    for _ in 0..500 {
        if c.ping().await.unwrap().in_flight == 0 {
            idle = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(idle);
}

#[tokio::test]
async fn the_world_reflects_simulators_and_status_answers_from_it() {
    let _g = fresh().await;
    let sim = fake();
    let light = sim.add_device("iPhone 18 Pro", "Shutdown");
    let other = sim.add_device("iPhone 18 Pro Max", "Shutdown");
    let profile = fios_core::profile::full(&[]);
    disabled_store::apply(&light, &profile.disable_set()).unwrap();
    state_store::record(&light, &profile).unwrap();

    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |_| {});
    let c = d.client().await;
    let sub = c.subscribe(SubscribeParams { snapshot: true, ..Default::default() }).await.unwrap();
    let snap = sub.info.snapshot.clone().unwrap();
    assert_eq!(snap.simulators.len(), 2);
    let l = snap.simulators.iter().find(|s| s.udid == light).unwrap();
    assert_eq!(l.light, Some(true));
    assert!(l.disabled_count.unwrap() > 10);
    let o = snap.simulators.iter().find(|s| s.udid == other).unwrap();
    assert_eq!(o.light, Some(false));
    drop(sub);

    // status, from memory: the shape of `status --json`.
    let status = c.status(StatusParams::default()).await.unwrap();
    assert_eq!(status.get("schemaVersion").unwrap(), 1);
    assert!(status.get("deviceSet").unwrap().is_null());
    let rows = status.get("simulators").unwrap().as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let row = rows.iter().find(|r| r["udid"] == light.as_str()).unwrap();
    assert_eq!(row["slim"], true);
    assert_eq!(row["profileName"], "full");
    assert_eq!(row["runtime"], "iOS 27.0");
    let other_row = rows.iter().find(|r| r["udid"] == other.as_str()).unwrap();
    assert!(other_row["profileName"].is_null());

    // A simulator booted behind the daemon's back shows up on the next scan.
    let mut sub =
        c.subscribe(SubscribeParams { kinds: vec![EventKind::SimulatorBooted], ..Default::default() }).await.unwrap();
    sim.set_state(&other, "Booted");
    let fresh_status = c.status(StatusParams { refresh: true, ..Default::default() }).await.unwrap();
    let rows = fresh_status.get("simulators").unwrap().as_array().unwrap();
    assert_eq!(rows.iter().find(|r| r["udid"] == other.as_str()).unwrap()["state"], "Booted");
    let e = next_matching(&mut sub, "simulator_booted", |e| matches!(e, Event::SimulatorBooted { .. })).await;
    assert!(matches!(e.event, Event::SimulatorBooted { udid: ref u, .. } if *u == other));
}

fn write_device_folder(set: &Path, udid: &str, state: i64) {
    let folder = set.join(udid);
    std::fs::create_dir_all(&folder).unwrap();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>state</key>\n\t<integer>{state}</integer>\n\t<key>UDID</key>\n\t<string>{udid}</string>\n</dict>\n</plist>\n"
    );
    std::fs::write(folder.join("device.plist"), plist).unwrap();
}

#[tokio::test]
async fn a_new_simulator_is_made_light_before_its_first_start() {
    let _g = fresh().await;
    let sim = fake();
    let set_dir = tempfile::tempdir().unwrap();
    let set = set_dir.path().to_path_buf();
    let watched = set.clone();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), move |c| {
        c.watch_sets = vec![watched];
    });
    let c = d.client().await;
    let mut sub = subscribe_all(&c, vec![EventKind::SimulatorSlimmed, EventKind::Log]).await;

    let fresh_udid = "0A1B2C3D-0000-4000-8000-000000000001";
    let running_udid = "0A1B2C3D-0000-4000-8000-000000000002";
    write_device_folder(&set, fresh_udid, 1);
    write_device_folder(&set, running_udid, 3);
    // A refresh rescans the watched sets.
    c.status(StatusParams { refresh: true, ..Default::default() }).await.unwrap();

    let log = next_matching(&mut sub, "log", |e| matches!(e, Event::Log { .. })).await;
    match log.event {
        Event::Log { message, udid, .. } => {
            assert!(message.contains("new simulator made light before its first start"), "{message}");
            assert_eq!(udid.as_deref(), Some(fresh_udid));
        }
        other => panic!("{other:?}"),
    }
    let e = next_matching(&mut sub, "simulator_slimmed", |e| matches!(e, Event::SimulatorSlimmed { .. })).await;
    match e.event {
        Event::SimulatorSlimmed { udid, profile, disabled, live, reason } => {
            assert_eq!(udid, fresh_udid);
            assert_eq!(profile, "general");
            assert!(disabled > 10);
            assert!(!live);
            assert_eq!(reason, SlimReason::NewDevice);
        }
        other => panic!("{other:?}"),
    }
    assert!(!disabled_store::disabled_labels(fresh_udid).is_empty());
    assert_eq!(state_store::load().devices.get(fresh_udid).unwrap().profile_name, "general");
    // One that was already running is left alone.
    assert!(disabled_store::disabled_labels(running_udid).is_empty());
    assert!(!state_store::load().devices.contains_key(running_udid));
}

fn pool_device(udid: &str, idle_hours: i64) -> PoolDevice {
    let now = fios_host::clock::now();
    PoolDevice {
        udid: udid.into(),
        name: "fast-ios-lease-test".into(),
        device_set: String::new(),
        runtime: fios_fake::sim::RUNTIME.into(),
        device_type: fios_fake::sim::DEVICE_TYPE.into(),
        created_at: now - ChronoDuration::hours(idle_hours + 1),
        adopted: false,
        draining: false,
        idle_since: Some(now - ChronoDuration::hours(idle_hours)),
        environment: None,
    }
}

#[tokio::test]
async fn the_pool_trim_shuts_down_idle_simulators() {
    let _g = fresh().await;
    let sim = fake();
    let idle = sim.add_device("fast-ios-lease-test", "Booted");
    let mine = sim.add_device("iPhone 18 Pro", "Booted");
    store::with_lock(|s| {
        s.pool.insert(idle.clone(), pool_device(&idle, 2));
    })
    .unwrap();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |c| {
        c.schedule.trim_pool = Duration::from_millis(100);
    });
    eventually("the idle pool simulator to stop", || sim.device(&idle).unwrap().state == "Shutdown").await;
    assert_eq!(sim.device(&mine).unwrap().state, "Booted", "only pool simulators are trimmed");
    let c = d.client().await;
    let mut sub = subscribe_all(&c, vec![EventKind::PoolChanged, EventKind::Log]).await;
    let e = next_matching(&mut sub, "log", |e| matches!(e, Event::Log { .. })).await;
    let Event::Log { message, .. } = e.event else { unreachable!() };
    assert!(
        message.starts_with("Shutting down free pool simulator fast-ios-lease-test: nobody used it for"),
        "{message}"
    );
    next_matching(&mut sub, "pool_changed", |e| matches!(e, Event::PoolChanged { .. })).await;

    // The stop was expected, not a crash.
    let mut sub = subscribe_all(&c, vec![EventKind::SimulatorShutDown]).await;
    c.status(StatusParams { refresh: true, ..Default::default() }).await.unwrap();
    let e = next_matching(&mut sub, "simulator_shut_down", |e| matches!(e, Event::SimulatorShutDown { .. })).await;
    assert!(matches!(e.event, Event::SimulatorShutDown { expected: true, .. }), "{:?}", e.event);
}

fn lease_on(udid: &str, owner: Option<ProcessRef>, expires_in: i64) -> Lease {
    let now = fios_host::clock::now();
    Lease {
        udid: udid.into(),
        owner: format!("owner-of-{udid}"),
        owner_process: owner,
        preparer: fios_host::process::current(),
        device_set: String::new(),
        leased_at: now - ChronoDuration::minutes(10),
        expires_at: now + ChronoDuration::seconds(expires_in),
        profile_name: "full".into(),
        status: LeaseStatus::Ready,
    }
}

#[tokio::test]
async fn a_lease_ends_once_its_simulator_has_stayed_off() {
    let _g = fresh().await;
    let sim = fake();
    let off = sim.add_device("A", "Shutdown");
    let on = sim.add_device("B", "Booted");
    let starting = sim.add_device("C", "Booting");
    store::with_lock(|s| {
        for udid in [&off, &on, &starting] {
            s.leases.insert(udid.clone(), lease_on(udid, None, 3600));
        }
    })
    .unwrap();
    let engine = FiosEngine::new(None).with_memory(roomy()).with_off_limit(Duration::from_millis(300));
    let d = TestDaemon::start(&sim, engine, |c| {
        c.schedule.reap = Duration::from_millis(50);
    });
    let c = d.client().await;
    let mut sub = subscribe_all(&c, vec![EventKind::LeaseReleased]).await;
    let e = next_matching(&mut sub, "lease_released", |e| matches!(e, Event::LeaseReleased { .. })).await;
    assert!(
        matches!(&e.event, Event::LeaseReleased { udid, reason: LeaseEndReason::SimulatorOff, .. } if *udid == off),
        "{:?}",
        e.event
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    let left: BTreeSet<String> = store::load().leases.keys().cloned().collect();
    assert_eq!(left, BTreeSet::from([on, starting]), "running and starting simulators stay leased");

    // Its holder is told why, and how to get another.
    let renew = LeaseRenewParams { udid: off.clone(), ttl_seconds: None };
    let e = c.request(Request::LeaseRenew(renew)).await.unwrap_err();
    assert!(e.to_string().contains("had been off for"), "{e}");
    let out = fios_lease::commands::release(&off, false, &|_| {}).await.unwrap();
    assert_eq!(out.status, "not-leased");
    assert!(out.detail.unwrap().contains(&format!("fast-ios lease --udid {off}")));
}

#[tokio::test]
async fn leases_whose_time_or_owner_is_gone_are_reaped() {
    let _g = fresh().await;
    let sim = fake();
    let expired = sim.add_device("A", "Booted");
    let orphaned = sim.add_device("B", "Booted");
    let alive = sim.add_device("C", "Booted");
    let dead = ProcessRef { pid: 999_999_999, start_time: 1.0, name: "gone".into() };
    store::with_lock(|s| {
        s.leases.insert(expired.clone(), lease_on(&expired, None, -60));
        s.leases.insert(orphaned.clone(), lease_on(&orphaned, Some(dead), 3600));
        // Another process that keeps running (the daemon's own process would
        // count as the daemon's lease): the test runner's parent. Not pid 1:
        // macOS does not let a user process read launchd's info.
        let parent = fios_host::process::of(fios_host::sys::getppid());
        assert!(parent.is_some(), "the parent process is readable");
        s.leases.insert(alive.clone(), lease_on(&alive, parent, 3600));
    })
    .unwrap();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |c| {
        c.schedule.reap = Duration::from_millis(100);
    });
    let c = d.client().await;
    let mut sub = subscribe_all(&c, vec![EventKind::LeaseReleased]).await;
    let mut ended = Vec::new();
    for _ in 0..2 {
        let e = next_matching(&mut sub, "lease_released", |e| matches!(e, Event::LeaseReleased { .. })).await;
        if let Event::LeaseReleased { udid, reason, .. } = e.event {
            ended.push((udid, reason));
        }
    }
    ended.sort_by(|a, b| a.0.cmp(&b.0));
    let mut want = vec![(expired.clone(), LeaseEndReason::Expired), (orphaned.clone(), LeaseEndReason::OwnerExited)];
    want.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(ended, want);
    let left: BTreeSet<String> = store::load().leases.keys().cloned().collect();
    assert_eq!(left, BTreeSet::from([alive.clone()]));

    // The world shows who holds what, after the refresh the reap asked for.
    let mut snap = None;
    for _ in 0..200 {
        let s = c.subscribe(SubscribeParams { snapshot: true, ..Default::default() }).await.unwrap();
        let got = s.info.snapshot.clone().unwrap();
        if got.leases.len() == 1 {
            snap = Some(got);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let snap = snap.expect("the world to show one lease");
    assert!(matches!(snap.leases[0].bound_to, BoundTo::Process { .. }));
    let held = snap.simulators.iter().find(|s| s.udid == alive).unwrap();
    assert_eq!(held.leased_by.as_deref(), Some(format!("owner-of-{alive}").as_str()));
    assert!(snap.simulators.iter().find(|s| s.udid == expired).unwrap().leased_by.is_none());
}

#[tokio::test]
async fn slim_off_boot_and_shutdown_report_what_changed() {
    let _g = fresh().await;
    let sim = fake();
    let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |_| {});
    let c = d.client().await;
    let mut sub = subscribe_all(&c, vec![EventKind::SimulatorSlimmed, EventKind::SimulatorMadeFull]).await;

    let r = c
        .request(Request::Slim(SlimParams { simulator: udid.clone(), full: true, ..Default::default() }))
        .await
        .unwrap();
    let out = r.output().unwrap();
    assert_eq!(out.get("profile").unwrap()["name"], "full");
    assert!(!out.get("disabled").unwrap().as_array().unwrap().is_empty());
    let e = next_matching(&mut sub, "simulator_slimmed", |e| matches!(e, Event::SimulatorSlimmed { .. })).await;
    assert!(matches!(e.event, Event::SimulatorSlimmed { reason: SlimReason::Requested, live: false, .. }));

    let r = c.request(Request::Boot(BootParams { simulator: udid.clone(), device_set: None })).await.unwrap();
    assert_eq!(r.output().unwrap().get("changed").unwrap(), true);
    assert_eq!(sim.device(&udid).unwrap().state, "Booted");

    let r = c.request(Request::Off(OffParams { simulator: udid.clone(), ..Default::default() })).await.unwrap();
    assert_eq!(r.output().unwrap().get("alreadyStock").unwrap(), false);
    let e = next_matching(&mut sub, "simulator_made_full", |e| matches!(e, Event::SimulatorMadeFull { .. })).await;
    assert!(matches!(e.event, Event::SimulatorMadeFull { ref udid, .. } if *udid == udid.clone()));

    let r = c.request(Request::Shutdown(ShutdownParams { simulator: udid.clone(), device_set: None })).await.unwrap();
    let out = r.output().unwrap();
    assert_eq!(out.get("changed").unwrap(), true);
    assert_eq!(out.get("state").unwrap(), "Shutdown");
    assert_eq!(sim.device(&udid).unwrap().state, "Shutdown");

    let err =
        c.request(Request::Slim(SlimParams { simulator: "nope".into(), ..Default::default() })).await.unwrap_err();
    assert_eq!(err.code(), "simulator");
}

#[tokio::test]
async fn requests_honour_their_device_set() {
    let _g = fresh().await;
    let sim = fake();
    sim.add_device("iPhone 18 Pro", "Shutdown");
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |_| {});
    let c = d.client().await;
    let set_dir = tempfile::tempdir().unwrap();
    let set = set_dir.path().join("custom");
    let status =
        c.status(StatusParams { device_set: Some(set.display().to_string()), ..Default::default() }).await.unwrap();
    assert_eq!(status.get("deviceSet").unwrap(), set.display().to_string().as_str());
    assert!(set.is_dir(), "the set is created as --set does");
    let calls = sim.calls();
    assert!(!calls.is_empty());
    let pool = c.request(Request::PoolGet(DeviceSetParams::default())).await.unwrap();
    let Response::Pool(p) = pool else { panic!() };
    assert_eq!(p.config.size, 1);
    assert!(p.free.is_empty());
}

#[tokio::test]
async fn memory_samples_and_repairs() {
    let _g = fresh().await;
    let sim = fake();
    let d = TestDaemon::start(&sim, FiosEngine::new(None).with_memory(roomy()), |c| {
        c.schedule.memory_sample = Duration::from_millis(100);
    });
    let c = d.client().await;
    let mut sub = subscribe_all(&c, vec![EventKind::MemorySample]).await;
    let e = next_matching(&mut sub, "memory_sample", |e| matches!(e, Event::MemorySample { .. })).await;
    let Event::MemorySample { memory, .. } = e.event else { unreachable!() };
    assert_eq!(memory, roomy());

    let r = c.request(Request::Repairs(RepairsParams::default())).await.unwrap();
    let out = r.output().unwrap();
    assert_eq!(out.get("schemaVersion").unwrap(), 1);
    assert!(out.get("repairs").unwrap().as_array().unwrap().is_empty());
    assert!(out.get("learned").unwrap().is_object());
}
