//! Lease state, the store, leasing end to end on a fake simctl, refusals,
//! replacement of broken simulators, idle trimming, templates and the pool
//! config (Swift's LeaseTests, PoolHealthTests lease parts and
//! TemplateStoreTests).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::Duration;
use fios_core::model::{
    AdmissionPolicy, Lease, LeaseState, LeaseStatus, LeaseTicket, MemoryStatus, PoolDevice, ProcessRef,
};
use fios_fake::FakeSim;
use fios_fake::sim::{DEVICE_TYPE, RUNTIME};
use fios_host::{clock, process};

use crate::manager::{self, Admission, LeaseError, LeaseRequest, Source};
use crate::{commands, store, templates, trim, with_memory};

/// A private state folder and disabled-store root for the whole test
/// process.
pub(crate) fn ready() -> PathBuf {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap());
    let state = dir.path().join("state");
    fios_host::paths::override_state_dir(Some(state.clone()));
    fios_sim::disabled_store::override_root(Some(dir.path().join("private-var-tmp")));
    state
}

static STATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Tests that use the state folder run one at a time, each from an empty
/// lease table.
async fn fresh() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = STATE_LOCK.lock().await;
    let dir = ready();
    let _ = std::fs::remove_file(dir.join("leases.json"));
    let _ = std::fs::remove_file(dir.join("templates.json"));
    let _ = std::fs::remove_file(dir.join("pool.json"));
    guard
}

fn roomy() -> MemoryStatus {
    MemoryStatus { available_mb: 16_000, total_mb: 24_576, pressure: "normal".into() }
}

fn critical() -> MemoryStatus {
    MemoryStatus { available_mb: 900, total_mb: 24_576, pressure: "critical".into() }
}

fn lease_of(
    udid: &str,
    owner: Option<ProcessRef>,
    status: LeaseStatus,
    expires_in: i64,
    preparer: ProcessRef,
) -> Lease {
    let now = clock::now();
    Lease {
        udid: udid.into(),
        owner: "test".into(),
        owner_process: owner,
        preparer,
        device_set: "default".into(),
        leased_at: now,
        expires_at: now + Duration::seconds(expires_in),
        profile_name: "full".into(),
        status,
    }
}

fn ticket(owner: &str, process: ProcessRef, set: Option<&str>) -> LeaseTicket {
    LeaseTicket::new(
        uuid::Uuid::new_v4().to_string().to_uppercase(),
        process,
        owner.into(),
        clock::now(),
        set.map(str::to_string),
    )
}

/// A process that runs now and can be killed on demand.
fn sleeper() -> std::process::Child {
    std::process::Command::new("sleep").arg("60").spawn().unwrap()
}

fn dead_process() -> ProcessRef {
    let mut child = sleeper();
    let r = process::of(child.id() as i32).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    r
}

/// A fake simctl whose runtime honours the disabled store, as the real
/// runtime does.
fn fake() -> FakeSim {
    let sim = FakeSim::new();
    sim.honour_with(|udid| fios_sim::disabled_store::disabled_labels(udid).into_iter().collect());
    sim
}

fn full_request() -> LeaseRequest {
    let mut req = LeaseRequest::new(fios_core::profile::full(&[]));
    req.owner = Some("test-agent".into());
    req.owner_pid = Some(fios_host::sys::getpid());
    req
}

fn collect() -> (Arc<Mutex<Vec<String>>>, impl Fn(&str) + Send + Sync) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let l = lines.clone();
    (lines, move |s: &str| l.lock().unwrap().push(s.to_string()))
}

// MARK: - Lease state

#[test]
fn parallel_with_lock_calls_never_lose_an_update() {
    let _g = STATE_LOCK.blocking_lock();
    ready();
    store::with_lock(|s| *s = LeaseState::default()).unwrap();
    let me = process::current();
    let threads: Vec<_> = (0..48)
        .map(|i| {
            let me = me.clone();
            std::thread::spawn(move || {
                store::with_lock(|s| s.queue.push(ticket(&format!("t{i}"), me, None))).unwrap();
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(store::with_lock(|s| s.queue.len()).unwrap(), 48);
    store::with_lock(|s| *s = LeaseState::default()).unwrap();
}

#[test]
fn a_lease_ends_when_its_owner_process_exits() {
    let mut child = sleeper();
    let owner = process::of(child.id() as i32).unwrap();
    let mut state = LeaseState::default();
    state.leases.insert("A".into(), lease_of("A", Some(owner), LeaseStatus::Ready, 600, process::current()));
    assert!(store::reap(&mut state).is_empty(), "a live owner keeps the lease");
    child.kill().unwrap();
    child.wait().unwrap();
    let released: Vec<String> = store::reap(&mut state).into_iter().map(|l| l.udid).collect();
    assert_eq!(released, vec!["A"]);
    assert!(state.leases.is_empty());
}

#[test]
fn a_reused_pid_with_another_start_time_is_not_the_owner() {
    let me = process::current();
    assert!(process::is_alive(&me));
    assert!(!process::is_alive(&ProcessRef { start_time: me.start_time - 1000.0, ..me }));
}

#[test]
fn expired_and_orphaned_leases_are_reaped_and_healthy_ones_stay() {
    let dead = dead_process();
    let me = process::current();
    let mut state = LeaseState::default();
    state.leases.insert("expired".into(), lease_of("expired", None, LeaseStatus::Ready, -1, me.clone()));
    state.leases.insert(
        "preparing-orphan".into(),
        lease_of("preparing-orphan", None, LeaseStatus::Preparing, 600, dead.clone()),
    );
    state
        .leases
        .insert("preparing-live".into(), lease_of("preparing-live", None, LeaseStatus::Preparing, -1, me.clone()));
    state.leases.insert("healthy".into(), lease_of("healthy", Some(me.clone()), LeaseStatus::Ready, 600, me.clone()));
    state.queue = vec![ticket("gone", dead, None), ticket("me", me, None)];
    let released: BTreeSet<String> = store::reap(&mut state).into_iter().map(|l| l.udid).collect();
    assert_eq!(released, ["expired", "preparing-orphan"].iter().map(|s| s.to_string()).collect());
    let kept: BTreeSet<&str> = state.leases.keys().map(String::as_str).collect();
    assert_eq!(
        kept,
        ["healthy", "preparing-live"].into(),
        "a preparing lease outlives its TTL while its preparer lives"
    );
    let owners: Vec<&str> = state.queue.iter().map(|t| t.owner.as_str()).collect();
    assert_eq!(owners, vec!["me"]);
}

#[tokio::test]
async fn release_ends_the_lease_once_and_says_whether_there_was_one() {
    let _g = fresh().await;
    let me = process::current();
    store::with_lock(|s| {
        s.leases.insert("SIM-1".into(), lease_of("SIM-1", Some(me.clone()), LeaseStatus::Ready, 600, me));
    })
    .unwrap();
    let sim = fake();
    sim.run(async {
        assert!(manager::release("SIM-1", false, &|_| {}).await.unwrap());
        assert!(store::with_lock(|s| s.leases.get("SIM-1").cloned()).unwrap().is_none());
        assert!(!manager::release("SIM-1", false, &|_| {}).await.unwrap());
        let out = commands::release("SIM-1", false, &|_| {}).await.unwrap();
        assert_eq!(
            fios_core::json::to_string(&out).unwrap(),
            r#"{"schemaVersion":1,"status":"not-leased","udid":"SIM-1"}"#
        );
    })
    .await;
}

#[tokio::test]
async fn lease_state_survives_a_save_and_load() {
    let _g = fresh().await;
    let device = PoolDevice {
        udid: "P1".into(),
        name: "pool-1".into(),
        device_set: "default".into(),
        runtime: "iOS-27-0".into(),
        device_type: "iPhone-18-Pro".into(),
        created_at: fios_core::json::date::from_unix_f64(1_800_000_000.0),
        adopted: false,
        draining: false,
        idle_since: None,
        environment: None,
    };
    store::with_lock(|s| {
        s.pool.insert("P1".into(), device.clone());
    })
    .unwrap();
    assert_eq!(store::load().pool["P1"], device);
    let text = std::fs::read_to_string(store::path()).unwrap();
    assert!(text.contains(r#""createdAt" : "2027-01-15T08:00:00Z""#), "{text}");
}

#[test]
fn the_swift_leases_file_reads_and_writes_back_unchanged() {
    let golden = include_str!("../../../tests/golden/swift/state/app-support/leases.json");
    let state: LeaseState = serde_json::from_str(golden).unwrap();
    assert_eq!(state.pool.len(), 5);
    assert_eq!(state.leases["109F2FBD-9D9A-4E13-83CC-938C59710A83"].owner, "claude[97736]");
    let again: LeaseState = serde_json::from_str(&fios_core::json::to_string_pretty(&state).unwrap()).unwrap();
    assert_eq!(again, state);
}

// MARK: - Admission

#[test]
fn admission_counts_pending_boots_and_respects_memory_pressure() {
    let policy = AdmissionPolicy { need_mb: 1500, reserve_mb: 2000, max_pressure: "normal".into() };
    let roomy = MemoryStatus { available_mb: 8000, total_mb: 24000, pressure: "normal".into() };
    assert!(policy.admits(&roomy, 0));
    assert!(policy.admits(&roomy, 3));
    assert!(!policy.admits(&roomy, 4), "8000 - 4*1500 - 1500 < 2000");
    let warning = MemoryStatus { pressure: "warning".into(), ..roomy.clone() };
    assert!(!policy.admits(&warning, 0));
    let lenient = AdmissionPolicy { max_pressure: "warning".into(), ..policy.clone() };
    assert!(lenient.admits(&warning, 0));
    assert!(!lenient.admits(&MemoryStatus { pressure: "critical".into(), ..roomy.clone() }, 0));

    assert_eq!(manager::admission(0, 0, &roomy, &policy, None), Admission::Go);
    assert_eq!(manager::admission(0, 4, &roomy, &policy, Some("IDLE")), Admission::Reclaim("IDLE".into()));
    let Admission::Wait { reason, detail } = manager::admission(0, 4, &roomy, &policy, None) else { panic!() };
    assert_eq!(reason, "queue");
    assert_eq!(detail, "4 other simulators were still starting, and there is memory for only one more at a time");
    let Admission::Wait { reason, detail } = manager::admission(2, 0, &roomy, &policy, None) else { panic!() };
    assert_eq!(
        (reason.as_str(), detail.as_str()),
        ("queue", "2 other requests for a new simulator were still ahead in the queue")
    );
    let Admission::Wait { reason, .. } = manager::admission(1, 0, &warning, &policy, None) else { panic!() };
    assert_eq!(reason, "memory", "behind others while the Mac itself is short: a memory wait");
}

#[test]
fn wait_limits_follow_the_reason() {
    let mut req = full_request();
    req.memory_wait = 30.0;
    assert_eq!(manager::wait_limit("memory", &req), 30.0);
    assert_eq!(manager::wait_limit("queue", &req), manager::DEFAULT_QUEUE_WAIT);
    req.memory_wait = 600.0;
    assert_eq!(manager::wait_limit("queue", &req), 600.0);
}

// MARK: - Runtime and device type

#[test]
fn the_target_is_the_newest_runtime_with_an_iphone_pro() {
    let json = serde_json::json!({"runtimes": [
        {"identifier": "rt.26", "name": "iOS 26.5", "version": "26.5", "platform": "iOS", "isAvailable": true,
         "supportedDeviceTypes": [{"identifier": "dt.17pro", "name": "iPhone 17 Pro", "productFamily": "iPhone"}]},
        {"identifier": "rt.27", "name": "iOS 27.0", "version": "27.0", "platform": "iOS", "isAvailable": true,
         "supportedDeviceTypes": [
            {"identifier": "dt.9pro", "name": "iPhone 9 Pro", "productFamily": "iPhone"},
            {"identifier": "dt.18pro", "name": "iPhone 18 Pro", "productFamily": "iPhone"},
            {"identifier": "dt.18max", "name": "iPhone 18 Pro Max", "productFamily": "iPhone"},
            {"identifier": "dt.ipad", "name": "iPad Pro", "productFamily": "iPad"}]},
        {"identifier": "rt.28b", "name": "iOS 28.0", "version": "28.0", "platform": "iOS", "isAvailable": true,
         "supportedDeviceTypes": [{"identifier": "dt.duo", "name": "iPhone Duo", "productFamily": "iPhone"}]},
        {"identifier": "rt.watch", "name": "watchOS 13.0", "version": "13.0", "platform": "watchOS", "isAvailable": true}
    ]})
    .to_string();
    let pick = |rt: Option<&str>, dt: Option<&str>| manager::pick_target(json.as_bytes(), rt, dt);
    assert_eq!(pick(None, None).unwrap(), ("rt.27".into(), "dt.18pro".into()));
    assert_eq!(pick(Some("26.5"), None).unwrap(), ("rt.26".into(), "dt.17pro".into()));
    assert_eq!(pick(Some("iOS 28.0"), None).unwrap(), ("rt.28b".into(), "dt.duo".into()));
    assert_eq!(pick(None, Some("iPhone 18 Pro Max")).unwrap().1, "dt.18max");
    assert_eq!(pick(Some("1.0"), None).unwrap_err().to_string(), "No available iOS runtime matches 1.0.");
    assert_eq!(pick(None, Some("Pixel")).unwrap_err().to_string(), "iOS 27.0 has no device type Pixel.");
    assert_eq!(manager::numeric_cmp("iPhone 18 Pro", "iPhone 9 Pro"), std::cmp::Ordering::Greater);
    assert_eq!(manager::numeric_cmp("27.0", "26.10"), std::cmp::Ordering::Greater);
}

// MARK: - Leasing on a fake simctl

#[tokio::test]
async fn a_cold_lease_creates_then_a_warm_one_reuses_the_booted_simulator() {
    let _g = fresh().await;
    let sim = fake();
    let (lines, log) = collect();
    with_memory(
        roomy(),
        sim.run(async {
            let first = manager::lease(&full_request(), &log).await.unwrap();
            assert_eq!(first.source, Source::Created);
            assert!(!first.cloned);
            assert_eq!(first.runtime, RUNTIME);
            assert_eq!(first.device_type, DEVICE_TYPE);
            assert_eq!(first.owner, "test-agent");
            assert!(first.replaced.is_empty());
            assert_eq!(sim.device(&first.udid).unwrap().state, "Booted");
            assert!(sim.device(&first.udid).unwrap().name.starts_with(manager::POOL_PREFIX));
            let state = store::load();
            assert_eq!(state.leases[&first.udid].status, LeaseStatus::Ready);
            assert!(!state.pool[&first.udid].adopted);
            assert!(state.queue.is_empty(), "the ticket leaves the queue");

            assert!(manager::release(&first.udid, false, &log).await.unwrap());
            assert_eq!(sim.device(&first.udid).unwrap().state, "Booted", "released warm");
            let second = manager::lease(&full_request(), &log).await.unwrap();
            assert_eq!(second.udid, first.udid);
            assert_eq!(second.source, Source::ReusedBooted);
            let out = crate::output::LeaseToolOutput::leased(&second);
            let v = fios_core::json::to_value(&out).unwrap();
            assert_eq!(v["source"], "reused-booted");
            assert_eq!(v["status"], "leased");
            assert!(v["reason"].is_null() && v["memory"].is_null(), "refusal fields are null: {v}");
            assert!(v["expiresAt"].as_str().unwrap().ends_with('Z'));

            manager::release(&second.udid, true, &log).await.unwrap();
            assert_eq!(sim.device(&second.udid).unwrap().state, "Shutdown");
            let third = manager::lease(&full_request(), &log).await.unwrap();
            assert_eq!((third.udid.as_str(), third.source), (first.udid.as_str(), Source::BootedShutdown));
        }),
    )
    .await;
    let lines = lines.lock().unwrap().clone();
    assert!(lines.iter().any(|l| l.starts_with("Creating a new simulator, fast-ios-lease-")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("already running; making it light")), "{lines:?}");
}

#[tokio::test]
async fn a_memory_refusal_answers_at_once_with_the_reason_and_the_choices() {
    let _g = fresh().await;
    let sim = fake();
    let mut req = full_request();
    req.memory_wait = 0.0;
    let err = with_memory(critical(), sim.run(manager::lease(&req, &|_| {}))).await.unwrap_err();
    let LeaseError::Refused(r) = err else { panic!("expected a refusal: {err}") };
    assert_eq!(r.reason, "memory");
    assert_eq!(r.waited_seconds, 0.0);
    assert!(
        r.headline().starts_with("No simulator was started: macOS reports memory pressure as critical (900 MB free)")
    );
    assert!(
        r.next_step
            .ends_with("Or wait for memory with `--wait-for-memory 5m` (a line about every 20 s while it waits).")
    );
    assert!(!sim.subcommands().iter().any(|c| c == "create" || c == "bootstatus"), "nothing was started");
    assert!(store::load().queue.is_empty());

    let tool = crate::output::LeaseToolOutput::refused(&r, None);
    let v = fios_core::json::to_value(&tool).unwrap();
    assert_eq!(v["status"], "refused");
    assert!(v["udid"].is_null());
    assert!(v["simulators"].is_array() && v["largestApps"].is_array());
    assert_eq!(v["memory"]["pressure"], "critical");

    let e: fios_core::FiosError = (*r).into();
    assert_eq!(e.code(), "memory_pressure");
    let j = e.to_json();
    let mut keys: Vec<&str> = j["error"].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec!["code", "largestApps", "memory", "message", "nextStep", "reason", "simulators", "waitedSeconds"]
    );
    assert!(fios_core::json::to_string(&j).unwrap().contains(r#""waitedSeconds":0"#));
    assert!(j["error"]["message"].as_str().unwrap().contains("\nNext: "));
}

#[tokio::test]
async fn behind_others_in_the_queue_the_wait_is_a_queue_timeout() {
    let _g = fresh().await;
    // Another request of this set is ahead (this process, so it is alive).
    store::with_lock(|s| s.queue.push(ticket("ahead", process::current(), Some("")))).unwrap();
    let sim = fake();
    let mut req = full_request();
    req.queue_wait = 0.0;
    req.memory_wait = 0.0;
    let err = with_memory(roomy(), sim.run(manager::lease(&req, &|_| {}))).await.unwrap_err();
    let LeaseError::Refused(r) = err else { panic!("expected a refusal") };
    assert_eq!(r.reason, "queue");
    assert_eq!(r.queue_position, Some(1));
    assert_eq!(
        r.headline(),
        "No simulator was started: 1 other request for a new simulator was still ahead in the queue."
    );
    assert_eq!(
        r.next_step,
        "Try again in a minute, or wait longer with `--wait-for-memory 10m`. `fast-ios leases` shows the queue."
    );
    let e: fios_core::FiosError = (*r).into();
    assert_eq!(e.code(), "queue_timeout");
    assert!(e.to_json()["error"].get("simulators").is_none(), "only memory refusals list simulators");
    assert_eq!(store::load().queue.len(), 1, "only this call's ticket left the queue");
}

#[tokio::test]
async fn a_simulator_that_fails_to_boot_is_retired_and_another_is_leased() {
    let _g = fresh().await;
    let sim = fake();
    sim.fail_boots(1);
    let (lines, log) = collect();
    let r = with_memory(roomy(), sim.run(manager::lease(&full_request(), &log))).await.unwrap();
    assert_eq!(r.replaced.len(), 1);
    let gone = &r.replaced[0];
    assert_eq!(gone.reason, "boot-failed");
    assert!(gone.deleted, "fast-ios created it, so it is deleted");
    assert!(sim.device(&gone.udid).is_none());
    assert_ne!(gone.udid, r.udid);
    let state = store::load();
    assert!(!state.pool.contains_key(&gone.udid) && !state.leases.contains_key(&gone.udid));
    let lines = lines.lock().unwrap().clone();
    assert!(lines.contains(&"attempt 2 of 3".to_string()), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with(&format!("Simulator {} did not start properly (failed to boot:", gone.udid)))
    );
}

#[tokio::test]
async fn after_every_attempt_fails_the_lease_fails_with_each_replacement() {
    let _g = fresh().await;
    let sim = fake();
    sim.fail_boots(10);
    let err = with_memory(roomy(), sim.run(manager::lease(&full_request(), &|_| {}))).await.unwrap_err();
    let LeaseError::Failed(e) = err else { panic!("expected a failure") };
    assert!(
        e.to_string().starts_with("3 simulator(s) in a row failed to boot (boot-failed, boot-failed, boot-failed).")
    );
    assert!(e.to_string().contains("fast-ios doctor"));
    assert!(sim.devices().is_empty(), "every failed simulator was deleted");
    assert!(store::load().leases.is_empty());
}

#[tokio::test]
async fn allow_existing_adopts_a_stopped_simulator_and_never_deletes_it() {
    let _g = fresh().await;
    let sim = fake();
    let mine = sim.add_device("My iPhone", "Shutdown");
    let mut req = full_request();
    req.allow_existing = true;
    let r = with_memory(roomy(), sim.run(manager::lease(&req, &|_| {}))).await.unwrap();
    assert_eq!((r.udid.as_str(), r.source), (mine.as_str(), Source::BootedShutdown));
    assert!(store::load().pool[&mine].adopted);
    assert!(manager::is_adopted(&mine));
}

#[tokio::test]
async fn the_trim_stops_a_free_simulator_idle_past_the_limit() {
    let _g = fresh().await;
    let sim = fake();
    let udid = sim.add_device("fast-ios-lease-aaaa", "Booted");
    let old = clock::now() - Duration::hours(2);
    store::with_lock(|s| {
        s.pool.insert(
            udid.clone(),
            PoolDevice {
                udid: udid.clone(),
                name: "fast-ios-lease-aaaa".into(),
                device_set: String::new(),
                runtime: RUNTIME.into(),
                device_type: DEVICE_TYPE.into(),
                created_at: old,
                adopted: false,
                draining: false,
                idle_since: Some(old),
                environment: None,
            },
        );
    })
    .unwrap();
    let (lines, log) = collect();
    let stopped = with_memory(roomy(), sim.run(manager::trim_idle(&log))).await;
    assert_eq!(stopped, vec![trim::Decision::new(udid.clone(), trim::Reason::Idle)]);
    assert_eq!(sim.device(&udid).unwrap().state, "Shutdown");
    assert!(!store::load().pool[&udid].draining);
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec!["Shutting down free pool simulator fast-ios-lease-aaaa: nobody used it for 30 min.".to_string()]
    );
}

/// simctl's device list, as Xcode 27.3 prints it, with a last use for each.
fn listing(devices: &[(&str, &str, &str, chrono::DateTime<chrono::Utc>)]) -> String {
    let rows: Vec<_> = devices
        .iter()
        .map(|(udid, name, state, booted)| {
            serde_json::json!({
                "udid": udid, "name": name, "state": state, "isAvailable": true,
                "deviceTypeIdentifier": DEVICE_TYPE, "lastUsedAt": fios_core::json::date::format(booted),
            })
        })
        .collect();
    serde_json::json!({ "devices": { RUNTIME: rows } }).to_string()
}

#[tokio::test]
async fn the_sweep_deletes_only_old_leftovers_and_forgets_them() {
    let _g = fresh().await;
    let sim = fake();
    let pool = |udid: &str, name: &str, since| PoolDevice {
        udid: udid.into(),
        name: name.into(),
        device_set: String::new(),
        runtime: RUNTIME.into(),
        device_type: DEVICE_TYPE.into(),
        created_at: since,
        adopted: false,
        draining: false,
        idle_since: Some(since),
        environment: None,
    };
    let (old, recent) = (clock::now() - Duration::hours(30), clock::now() - Duration::hours(20));
    let name = "fast-ios-lease-0123abcd";
    let gone = sim.add_device(name, "Shutdown");
    let fresh_one = sim.add_device("fast-ios-lease-0123abce", "Shutdown");
    let unlisted = sim.add_device("fast-ios-lease-0123abcf", "Shutdown");
    let mine = sim.add_device("iPad (A16)", "Shutdown");
    // Its lease ended long ago, but someone started it today without one.
    let (reopened, reopened_name) = (sim.add_device("fast-ios-lease-0123abd0", "Shutdown"), "fast-ios-lease-0123abd0");
    store::with_lock(|s| {
        s.pool.insert(gone.clone(), pool(&gone, name, old));
        s.pool.insert(reopened.clone(), pool(&reopened, reopened_name, old));
        s.pool.insert(fresh_one.clone(), pool(&fresh_one, "fast-ios-lease-0123abce", recent));
    })
    .unwrap();
    let json = listing(&[
        (&gone, name, "Shutdown", old),
        (&fresh_one, "fast-ios-lease-0123abce", "Shutdown", old),
        (&unlisted, "fast-ios-lease-0123abcf", "Shutdown", old),
        (&mine, "iPad (A16)", "Shutdown", old),
        (&reopened, reopened_name, "Shutdown", clock::now() - Duration::minutes(5)),
    ]);
    sim.on(&["list", "devices"], move |_| (0, json.clone()));

    // Turned off: nothing goes.
    crate::PoolConfig { delete_after_days: Some(0), ..Default::default() }.save().unwrap();
    assert!(sim.run(crate::leftovers::sweep(&|_| {})).await.is_empty());
    crate::PoolConfig::default().save().unwrap();

    let (lines, log) = collect();
    assert_eq!(sim.run(crate::leftovers::sweep(&log)).await, vec![gone.clone()]);
    let left: Vec<String> = sim.devices().into_iter().map(|d| d.udid).collect();
    assert_eq!(left, vec![fresh_one.clone(), unlisted, mine, reopened], "a private state folder leaves unknown ones");
    let state = store::load();
    assert!(!state.pool.contains_key(&gone) && !state.pool[&fresh_one].draining);
    assert_eq!(
        lines.lock().unwrap().clone(),
        vec![format!("Deleted {name}, a leftover simulator fast-ios made: nobody used it for 1 day.")]
    );
}

#[tokio::test]
async fn a_leftover_that_cannot_be_deleted_can_be_leased_again() {
    let _g = fresh().await;
    let sim = fake();
    let old = clock::now() - Duration::days(3);
    let name = "fast-ios-lease-0123abcd";
    let udid = sim.add_device(name, "Shutdown");
    store::with_lock(|s| {
        s.pool.insert(
            udid.clone(),
            PoolDevice {
                udid: udid.clone(),
                name: name.into(),
                device_set: String::new(),
                runtime: RUNTIME.into(),
                device_type: DEVICE_TYPE.into(),
                created_at: old,
                adopted: false,
                draining: false,
                idle_since: None,
                environment: None,
            },
        );
    })
    .unwrap();
    let json = listing(&[(&udid, name, "Shutdown", old)]);
    sim.on(&["list", "devices"], move |_| (0, json.clone()));
    sim.on(&["delete"], |_| (1, "busy".into()));
    assert!(sim.run(crate::leftovers::sweep(&|_| {})).await.is_empty());
    assert!(sim.subcommands().contains(&"delete".to_string()), "it was tried");
    assert!(!store::load().pool[&udid].draining);
}

#[tokio::test]
async fn listing_frees_dead_leases_and_forgets_deleted_pool_simulators() {
    let _g = fresh().await;
    let sim = fake();
    let alive = sim.add_device("fast-ios-lease-live", "Booted");
    let me = process::current();
    let dead = dead_process();
    store::with_lock(|s| {
        for (udid, name) in [(alive.as_str(), "fast-ios-lease-live"), ("DELETED", "fast-ios-lease-gone")] {
            s.pool.insert(
                udid.into(),
                PoolDevice {
                    udid: udid.into(),
                    name: name.into(),
                    device_set: String::new(),
                    runtime: RUNTIME.into(),
                    device_type: DEVICE_TYPE.into(),
                    created_at: clock::now(),
                    adopted: false,
                    draining: false,
                    idle_since: None,
                    environment: None,
                },
            );
        }
        s.leases.insert(alive.clone(), lease_of(&alive, Some(dead), LeaseStatus::Ready, 600, me.clone()));
    })
    .unwrap();
    let out = with_memory(roomy(), sim.run(commands::leases())).await.unwrap();
    // The trim that listing runs first already freed the dead owner's lease
    // (Swift's order), so this call's own reap finds nothing more.
    assert!(out.released.is_empty(), "{:?}", out.released);
    assert!(out.leases.is_empty());
    assert!(store::load().leases.is_empty());
    let pool: Vec<&str> = out.pool.iter().map(|p| p.udid.as_str()).collect();
    assert_eq!(pool, vec![alive.as_str()]);
    assert!(out.pool[0].device_set.is_none(), "the default set is null");
    assert_eq!(out.pool_status.len(), 1);
    assert!(
        out.pool_status[0].starts_with("fast-ios-lease-live: running, free 0 min, kept warm"),
        "{:?}",
        out.pool_status
    );
    let v = fios_core::json::to_value(&out).unwrap();
    for key in ["deviceSet", "leases", "pool", "queue", "released", "memory", "shutDown", "poolStatus", "schemaVersion"]
    {
        assert!(v.get(key).is_some(), "{key} missing: {v}");
    }
}

// MARK: - Templates and pool config

#[tokio::test]
async fn template_records_persist_under_the_lock_keyed_by_set_runtime_and_device_type() {
    let _g = fresh().await;
    let k = templates::key("/tmp/set", "rt", "dt");
    assert_eq!(k, "/tmp/set|rt|dt");
    templates::with_lock(|s| {
        s.templates.insert(
            k.clone(),
            templates::TemplateRecord {
                udid: "U".into(),
                name: "fast-ios-template-rt-dt".into(),
                device_set: "/tmp/set".into(),
                runtime: "rt".into(),
                device_type: "dt".into(),
                created_at: clock::now(),
                ready: true,
                builder: None,
                build_seconds: Some(12.5),
            },
        );
    })
    .unwrap();
    let back = templates::with_lock(|s| s.templates.get(&k).cloned()).unwrap().unwrap();
    assert!(back.ready && back.build_seconds == Some(12.5));
    assert!(templates::list().iter().any(|t| t.udid == "U"));
    assert_eq!(
        templates::name(
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0",
            "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro"
        ),
        "fast-ios-template-ios-27-0-iphone-18-pro"
    );
}

#[tokio::test]
async fn template_json_matches_the_swift_output() {
    let _g = fresh().await;
    let state = ready();
    std::fs::create_dir_all(&state).unwrap();
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/golden/swift/state/app-support/templates.json"),
        state.join("templates.json"),
    )
    .unwrap();
    let text = fios_core::json::to_string_pretty(&templates::output()).unwrap();
    let golden = include_str!("../../../tests/golden/swift/json/template.json");
    assert_eq!(text, golden.trim_end());
}

#[tokio::test]
async fn a_template_is_built_once_then_new_pool_simulators_are_clones() {
    let _g = fresh().await;
    let sim = fake();
    let (lines, log) = collect();
    with_memory(
        roomy(),
        sim.run(async {
            let rec = templates::build(RUNTIME, DEVICE_TYPE, &log).await.unwrap();
            assert!(rec.ready && rec.builder.is_none() && rec.build_seconds.is_some());
            assert_eq!(sim.device(&rec.udid).unwrap().state, "Shutdown");
            assert_eq!(templates::ready(RUNTIME, DEVICE_TYPE).await, Some(rec.udid.clone()));
            let again = templates::build(RUNTIME, DEVICE_TYPE, &log).await.unwrap();
            assert_eq!(again.udid, rec.udid, "a ready template is not built twice");

            let r = manager::lease(&full_request(), &log).await.unwrap();
            assert!(r.cloned);
            assert_eq!(r.source, Source::Created);
            assert_eq!(sim.device(&rec.udid).unwrap().state, "Shutdown", "the template itself never boots for a lease");

            templates::remove(RUNTIME, DEVICE_TYPE, &log).await;
            assert!(sim.device(&rec.udid).is_none());
            assert!(templates::list().is_empty());
        }),
    )
    .await;
    let lines = lines.lock().unwrap().clone();
    assert!(
        lines.iter().any(|l| l.starts_with("Copied fast-ios-lease-") && l.ends_with("skips first-start setup.")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn a_failed_template_build_leaves_nothing_behind() {
    let _g = fresh().await;
    let sim = fake();
    sim.fail_boots(1);
    let e = with_memory(roomy(), sim.run(templates::build(RUNTIME, DEVICE_TYPE, &|_| {}))).await.unwrap_err();
    assert!(e.boot_failure().is_some() || e.code() == "command_failed", "{e}");
    assert!(sim.devices().is_empty());
    assert!(templates::list().is_empty());
}

#[tokio::test]
async fn pool_size_defaults_to_one_and_persists() {
    let _g = fresh().await;
    assert_eq!(crate::PoolConfig::load().size, 1);
    crate::PoolConfig { size: 3, idle_minutes: Some(45), delete_after_days: None }.save().unwrap();
    assert_eq!(crate::PoolConfig::load().size, 3);
    assert_eq!(trim::idle_limit(), 45.0 * 60.0);
    assert_eq!(manager::warm_size(), 3);
    assert_eq!(manager::with_warm_size(1, async { manager::warm_size() }).await, 1);
}

#[tokio::test]
async fn the_pool_boots_up_to_its_size_and_leaves_them_free() {
    let _g = fresh().await;
    let sim = fake();
    let input = commands::PoolInput { size: 2, full: true, ..Default::default() };
    let out = with_memory(roomy(), sim.run(commands::pool(&input, &|_| {}))).await.unwrap();
    assert_eq!(out.size, 2);
    assert_eq!(out.booted.len(), 2);
    assert_eq!(out.free.len(), 2, "{out:?}");
    assert!(out.short_because.is_none());
    assert!(store::load().leases.is_empty());
    assert_eq!(crate::PoolConfig::load().size, 2);
    let v = fios_core::json::to_value(&out).unwrap();
    assert!(v["shortBecause"].is_null());

    // Short of memory: the pool stops and says why.
    let input = commands::PoolInput { size: 3, full: true, timeout: Some("0s".into()), ..Default::default() };
    let out = with_memory(critical(), sim.run(commands::pool(&input, &|_| {}))).await.unwrap();
    assert!(out.short_because.as_deref().unwrap().starts_with("memory pressure is critical"), "{out:?}");
    assert!(out.log.iter().any(|l| l.starts_with("stopping at 2 of 3: memory pressure is critical")), "{:?}", out.log);
}

#[tokio::test]
async fn delete_device_stops_a_running_simulator_and_accepts_one_already_gone() {
    let _g = fresh().await;
    let sim = fake();
    let running = sim.add_device("fast-ios-lease-left", "Booted");
    let stopped = sim.add_device("iPhone Old", "Shutdown");
    sim.run(fios_sim::simctl::delete_device(&running)).await.unwrap();
    sim.run(fios_sim::simctl::delete_device(&stopped)).await.unwrap();
    assert!(sim.device(&running).is_none());
    assert!(sim.device(&stopped).is_none());
    // Gone already (deleted elsewhere meanwhile): nothing to do.
    sim.run(fios_sim::simctl::delete_device(&running)).await.unwrap();
}

// MARK: - Queue, explicit leases, environments

fn named(owner: &str) -> LeaseRequest {
    let mut req = full_request();
    req.owner = Some(owner.into());
    req
}

#[tokio::test]
async fn three_agents_at_once_wait_in_order_and_each_gets_the_released_simulator() {
    let _g = fresh().await;
    let sim = fake();
    let (lines, log) = collect();
    let log = Arc::new(log);
    sim.run(async {
        // Agent A holds the only simulator; then memory runs out.
        let a = with_memory(roomy(), manager::lease(&named("agent-a"), &*log)).await.unwrap();
        with_memory(critical(), async {
            let b = async {
                let mut req = named("agent-b");
                req.memory_wait = 60.0;
                manager::lease(&req, &*log).await
            };
            let c = async {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                let mut req = named("agent-c");
                req.memory_wait = 60.0;
                manager::lease(&req, &*log).await
            };
            let d = async {
                tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                let mut req = named("agent-d");
                req.memory_wait = 60.0;
                manager::lease(&req, &*log).await
            };
            let holder = async {
                tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
                // Everyone waits, in order, and the notice says so.
                let q: Vec<String> = store::load().queue.iter().map(|t| t.owner.clone()).collect();
                assert_eq!(q, vec!["agent-b", "agent-c", "agent-d"]);
                assert!(store::load().queue.iter().all(|t| t.waiting_for.as_deref() == Some("memory")));
                let n = crate::notice::current().expect("a live notice while agents wait");
                assert!(
                    n.title.starts_with("Mac memory is low (critical, 900 MB free): 3 agents are waiting"),
                    "{}",
                    n.title
                );
                let mut st = fios_core::output::StatusOutput::new(None, Vec::new());
                crate::status::annotate(&mut st);
                assert_eq!(st.queue.len(), 3);
                assert!(st.notice.is_some());
                manager::release(&a.udid, false, &*log).await.unwrap();
            };
            let (b, c, d, ()) = tokio::join!(
                async {
                    let r = b.await.unwrap();
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    manager::release(&r.udid, false, &*log).await.unwrap();
                    r
                },
                async {
                    let r = c.await.unwrap();
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    manager::release(&r.udid, false, &*log).await.unwrap();
                    r
                },
                d,
                holder
            );
            let d = d.unwrap();
            for r in [&b, &c, &d] {
                assert_eq!(r.udid, a.udid, "the one simulator is handed on");
                assert_eq!(r.source, Source::ReusedBooted);
            }
            assert!(
                b.waited_seconds < c.waited_seconds && c.waited_seconds < d.waited_seconds,
                "first come, first served"
            );
        })
        .await;
    })
    .await;
    assert!(store::load().queue.is_empty());
    assert!(crate::notice::current().is_none(), "the notice ends with the wait");
    assert!(!sim.subcommands().iter().any(|c| c == "shutdown"), "the freed simulator is kept for the waiters");
    let lines = lines.lock().unwrap().clone();
    assert!(
        lines.iter().any(|l| l.starts_with("Mac memory is low, so fast-ios cannot start a new simulator yet.")),
        "{lines:?}"
    );
    assert!(lines.iter().any(|l| l.contains("Place in line: 3 of 3.")), "{lines:?}");
}

#[tokio::test]
async fn by_default_a_request_waits_for_memory_instead_of_failing() {
    let _g = fresh().await;
    let req = full_request();
    assert_eq!(req.memory_wait, manager::DEFAULT_MEMORY_WAIT);
    assert_eq!(manager::wait_limit("memory", &req), 300.0);
}

#[tokio::test]
async fn a_request_for_a_specific_simulator_waits_while_another_agent_holds_it() {
    let _g = fresh().await;
    let sim = fake();
    let log = |_: &str| {};
    with_memory(
        roomy(),
        sim.run(async {
            let a = manager::lease(&named("agent-a"), &log).await.unwrap();
            let mut want = named("agent-b");
            want.udid = Some(a.udid.clone());
            want.queue_wait = 0.0;
            want.memory_wait = 0.0;
            let err = manager::lease(&want, &log).await.unwrap_err();
            let LeaseError::Refused(r) = err else { panic!("expected a refusal") };
            assert_eq!(r.reason, "held");
            assert!(r.detail.contains("is held by agent-a"), "{}", r.detail);
            assert_eq!(fios_core::FiosError::from(*r).code(), "queue_timeout");

            want.queue_wait = 30.0;
            let (got, ()) = tokio::join!(manager::lease(&want, &log), async {
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                manager::release(&a.udid, false, &log).await.unwrap();
            });
            let got = got.unwrap();
            assert_eq!((got.udid.as_str(), got.owner.as_str()), (a.udid.as_str(), "agent-b"));
        }),
    )
    .await;
}

#[tokio::test]
async fn a_simulator_signed_in_to_the_environment_is_preferred_and_reused() {
    let _g = fresh().await;
    let sim = fake();
    let log = |_: &str| {};
    with_memory(
        roomy(),
        sim.run(async {
            // Two warm simulators; the second is signed in to staging.
            let one = manager::lease(&named("a"), &log).await.unwrap();
            let mut staging = named("b");
            staging.environment = Some("staging".into());
            let two = manager::lease(&staging, &log).await.unwrap();
            assert_ne!(one.udid, two.udid);
            assert_eq!(two.environment.as_deref(), Some("staging"));
            assert!(!two.environment_matched, "a new one still needs signing in");
            manager::release(&one.udid, false, &log).await.unwrap();
            manager::release(&two.udid, false, &log).await.unwrap();

            let again = manager::lease(&staging, &log).await.unwrap();
            assert_eq!(again.udid, two.udid, "the staging one, though the other is older");
            assert!(again.environment_matched);
            let plain = manager::lease(&named("c"), &log).await.unwrap();
            assert_eq!(plain.udid, one.udid);
            assert_eq!(plain.environment, None);
        }),
    )
    .await;
}

#[tokio::test]
async fn a_running_template_is_shut_down_to_free_memory() {
    let _g = fresh().await;
    let sim = fake();
    let udid = sim.add_device("fast-ios-template-ios-27-0-iphone-18-pro", "Booted");
    let actions = sim.run(crate::reclaim::stop_idle_templates(&|_| {})).await;
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert_eq!(sim.device(&udid).unwrap().state, "Shutdown");
}

/// A Duo left open, or turned, by whoever had it is closed again before the
/// next agent gets it.
#[tokio::test]
async fn a_borrowed_duo_is_handed_out_closed() {
    const DUO: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-Duo";
    let _g = fresh().await;
    let sim = fake();
    let angle = std::sync::Arc::new(std::sync::Mutex::new(180.0));
    let (hinge, lit) = (angle.clone(), angle.clone());
    sim.on(&["spawn"], move |args| {
        if let Some(i) = args.iter().position(|a| a == "set") {
            *hinge.lock().unwrap() = args[i + 1].parse().unwrap();
        }
        (0, format!("{}\n", hinge.lock().unwrap()))
    });
    sim.on_program("/usr/bin/xcrun", move |args| {
        let open = *lit.lock().unwrap() > 90.0;
        let screen = |primary: bool, active: bool| serde_json::json!({"name": "LCD", "primary": primary, "active": active, "type": {"integrated": {}}});
        let out = if args.iter().any(|a| a == "displays") {
            serde_json::json!({"result": {"displays": [screen(true, !open), screen(false, open)]}})
        } else {
            serde_json::json!({"result": {"deviceOrientationNonFlat": "portrait"}})
        };
        (0, out.to_string())
    });
    sim.set_runtimes(fios_fake::sim::default_runtimes().replace(DEVICE_TYPE, DUO));
    let mut req = full_request();
    req.device_type = Some(DUO.into());
    with_memory(
        roomy(),
        sim.run(async {
            let first = manager::lease(&req, &|_| {}).await.unwrap();
            assert_eq!(*angle.lock().unwrap(), 180.0, "a new one is not touched");
            manager::release(&first.udid, false, &|_| {}).await.unwrap();
            let second = manager::lease(&req, &|_| {}).await.unwrap();
            assert_eq!((second.udid, second.source), (first.udid, Source::ReusedBooted));
            assert_eq!(*angle.lock().unwrap(), 0.0);
        }),
    )
    .await;
}
