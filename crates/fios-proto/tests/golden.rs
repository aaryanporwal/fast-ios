//! Golden files for the wire format.
//!
//! `tests/golden/messages.ndjson` holds one sample of every message, every
//! request, every response and every event, as the protocol writes them.
//! `tests/golden/schema.json` holds the protocol's JSON Schema. A change to
//! either is a change to the protocol: if it is deliberate (and compatible,
//! or `PROTOCOL_VERSION` was bumped), regenerate with
//!
//! ```sh
//! FIOS_UPDATE_GOLDEN=1 cargo test -p fios-proto --test golden
//! ```

use std::path::PathBuf;

use fios_core::model::*;
use fios_proto::event::*;
use fios_proto::handshake::*;
use fios_proto::message::*;
use fios_proto::request::*;
use fios_proto::response::*;
use fios_proto::view::*;
use fios_proto::*;
use pretty_assertions::assert_eq;
use serde_json::json;

fn date(s: &str) -> fios_core::Date {
    fios_core::json::date::parse(s).unwrap()
}

fn process() -> ProcessRef {
    ProcessRef { pid: 4242, start_time: 1764738000.25, name: "node".into() }
}

fn lease() -> Lease {
    Lease {
        udid: "6F1C2A10-3B2D-4C5E-8F90-0123456789AB".into(),
        owner: "agent-1".into(),
        owner_process: Some(process()),
        preparer: ProcessRef { pid: 900, start_time: 1764738000.0, name: "fast-ios".into() },
        device_set: String::new(),
        leased_at: date("2026-12-03T05:00:00Z"),
        expires_at: date("2026-12-03T05:30:00Z"),
        profile_name: "auto: MyApp.app".into(),
        status: LeaseStatus::Ready,
    }
}

fn pool_device() -> PoolDevice {
    PoolDevice {
        udid: "6F1C2A10-3B2D-4C5E-8F90-0123456789AB".into(),
        name: "fast-ios-lease-1".into(),
        device_set: String::new(),
        runtime: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
        device_type: "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro".into(),
        created_at: date("2026-12-03T04:00:00Z"),
        adopted: false,
        draining: false,
        idle_since: None,
    }
}

fn simulator() -> SimulatorView {
    SimulatorView {
        udid: "6F1C2A10-3B2D-4C5E-8F90-0123456789AB".into(),
        name: "iPhone 18 Pro".into(),
        state: "Booted".into(),
        is_available: true,
        runtime_identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
        device_type_identifier: Some("com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro".into()),
        device_set: None,
        light: Some(true),
        disabled_count: Some(167),
        from_pool: true,
        leased_by: Some("agent-1".into()),
        memory_mb: Some(2974),
        processes: Some(85),
    }
}

fn memory() -> MemoryStatus {
    MemoryStatus { available_mb: 12000, total_mb: 36864, pressure: "normal".into() }
}

fn bound() -> BoundTo {
    BoundTo::Connection { connection: 3, client: ClientKind::Mcp, process: Some(process()) }
}

fn requests() -> Vec<Request> {
    vec![
        Request::Ping,
        Request::Status(StatusParams { device_set: None, refresh: true }),
        Request::Leases(DeviceSetParams { device_set: Some("/tmp/set".into()) }),
        Request::LeaseAcquire(LeaseAcquireParams {
            app: Some("build/MyApp.app".into()),
            ttl_seconds: Some(1800),
            owner: Some("agent-1".into()),
            bind: LeaseBind::Connection,
            wait_seconds: Some(300),
            need_mb: Some(1500),
            max_pressure: Some("warning".into()),
            ..Default::default()
        }),
        Request::LeaseAcquire(LeaseAcquireParams {
            bind: LeaseBind::Process { pid: 4242, start_time: Some(1764738000.25) },
            full: true,
            keep: vec!["photos".into()],
            ..Default::default()
        }),
        Request::LeaseRelease(LeaseReleaseParams { udid: "U".into(), shutdown: true, device_set: None }),
        Request::LeaseRenew(LeaseRenewParams { udid: "U".into(), ttl_seconds: Some(600) }),
        Request::PoolGet(DeviceSetParams::default()),
        Request::PoolSet(PoolSetParams { size: Some(2), idle_minutes: Some(15), ..Default::default() }),
        Request::Slim(SlimParams {
            simulator: "booted".into(),
            app: Some("MyApp.app".into()),
            strict: true,
            ..Default::default()
        }),
        Request::Off(OffParams { simulator: "U".into(), ..Default::default() }),
        Request::Shutdown(ShutdownParams { simulator: "U".into(), device_set: None }),
        Request::Run(RunParams {
            app: Some("MyApp.app".into()),
            url: Some("myapp://settings".into()),
            bind: LeaseBind::Connection,
            grant: vec!["photos".into()],
            ..Default::default()
        }),
        Request::Shot(ShotParams { udid: Some("U".into()), settle_seconds: Some(2.5), ..Default::default() }),
        Request::Heal(HealParams {
            simulator: "U".into(),
            app: Some("com.example.app".into()),
            seconds: Some(60),
            ..Default::default()
        }),
        Request::Repairs(RepairsParams { limit: Some(20), ..Default::default() }),
        Request::Savings(SavingsParams::default()),
        Request::Measure(MeasureParams { simulator: None, detailed: true, device_set: None }),
        Request::Subscribe(SubscribeParams {
            kinds: vec![EventKind::SimulatorBooted, EventKind::LeaseReleased],
            udid: None,
            since_seq: Some(40),
            instance: Some("i-1".into()),
            snapshot: true,
        }),
        Request::Unsubscribe(UnsubscribeParams { subscription: 9 }),
        Request::ShutdownDaemon(ShutdownDaemonParams { reason: Some("upgrade".into()), restart: true }),
        // Added after protocol 1 shipped; appended so earlier samples keep their ids.
        Request::Boot(BootParams { simulator: "U".into(), device_set: None }),
    ]
}

fn responses() -> Vec<Response> {
    let out = |v: serde_json::Value| Output(v);
    vec![
        Response::Pong(Pong { daemon_version: "1.0.0".into(), uptime_seconds: 3600, in_flight: 1, connections: 2 }),
        Response::Status(out(json!({"schemaVersion": 1, "simulators": []}))),
        Response::Leases(LeaseList {
            device_set: None,
            leases: vec![LeaseView { lease: lease(), bound_to: bound(), remaining_seconds: 1700, name: None }],
            pool: vec![pool_device()],
            queue: vec![LeaseTicket {
                id: "8E0A".into(),
                process: process(),
                owner: "agent-2".into(),
                enqueued_at: date("2026-12-03T05:01:00Z"),
                device_set: Some(String::new()),
            }],
            memory: Some(memory()),
            output: None,
        }),
        Response::LeaseAcquired(LeaseGrant {
            status: GrantStatus::Leased,
            lease: Some(lease()),
            bound_to: Some(bound()),
            output: out(json!({"schemaVersion": 1, "status": "leased", "udid": "U"})),
        }),
        Response::LeaseAcquired(LeaseGrant {
            status: GrantStatus::Refused,
            lease: None,
            bound_to: None,
            output: out(json!({"schemaVersion": 1, "status": "refused", "reason": "memory"})),
        }),
        Response::LeaseReleased(LeaseReleaseOutcome {
            udid: "U".into(),
            released: true,
            output: out(json!({"schemaVersion": 1, "status": "released", "udid": "U"})),
        }),
        Response::LeaseRenewed(LeaseRenewOutcome { udid: "U".into(), expires_at: date("2026-12-03T06:00:00Z") }),
        Response::Pool(PoolReport {
            config: PoolConfig { size: 2, idle_minutes: Some(15) },
            free: vec!["U".into()],
            booted: vec![],
            short_because: Some("memory pressure is warning".into()),
            output: None,
        }),
        Response::Slim(out(json!({"schemaVersion": 1}))),
        Response::Off(out(json!({"schemaVersion": 1}))),
        Response::Shutdown(out(json!({"schemaVersion": 1}))),
        Response::Run(out(json!({"schemaVersion": 1, "udid": "U", "launched": true}))),
        Response::Shot(out(json!({"schemaVersion": 1, "screenshot": "/tmp/shot.png"}))),
        Response::Heal(out(json!({"schemaVersion": 1, "repairs": 1}))),
        Response::Repairs(out(json!({"schemaVersion": 1, "repairs": []}))),
        Response::Savings(out(json!({"schemaVersion": 1}))),
        Response::Measure(out(json!({"schemaVersion": 1}))),
        Response::Subscribed(Subscribed {
            subscription: 7,
            instance: "i-1".into(),
            last_seq: 41,
            replayed: 1,
            missed: None,
            snapshot: Some(WorldSnapshot {
                simulators: vec![simulator()],
                leases: vec![],
                pool: vec![pool_device()],
                memory: Some(memory()),
                refreshed_at: Some(date("2026-12-03T05:02:00Z")),
            }),
        }),
        Response::Unsubscribed(Unsubscribed { subscription: 7, existed: true }),
        Response::ShuttingDown(ShuttingDown { pid: 900, in_flight: 0, restart: true }),
        Response::Boot(out(json!({"schemaVersion": 1}))),
    ]
}

fn events() -> Vec<Event> {
    let u = || "6F1C2A10-3B2D-4C5E-8F90-0123456789AB".to_string();
    vec![
        Event::DaemonStarted { version: "1.0.0".into(), pid: 900, instance: "i-1".into() },
        Event::DaemonStopping { reason: "SIGTERM".into() },
        Event::SimulatorAppeared { simulator: simulator() },
        Event::SimulatorRemoved { udid: u(), name: "iPhone 18 Pro".into() },
        Event::SimulatorBooted { udid: u(), name: "iPhone 18 Pro".into() },
        Event::SimulatorShutDown { udid: u(), name: "iPhone 18 Pro".into(), expected: true },
        Event::SimulatorCrashed { udid: u(), name: "iPhone 18 Pro".into(), detail: "stopped while leased".into() },
        Event::SimulatorChanged { simulator: simulator() },
        Event::SimulatorSlimmed {
            udid: u(),
            profile: "general".into(),
            disabled: 167,
            live: false,
            reason: SlimReason::NewDevice,
        },
        Event::SimulatorMadeFull { udid: u(), running: true },
        Event::Repair {
            udid: u(),
            bundle_identifier: "com.example.app".into(),
            outcome: RepairOutcome::Repaired,
            label: Some("com.apple.assetsd".into()),
            mach_service: Some("com.apple.photos.service".into()),
            process: Some("MyApp".into()),
            why: Some("MyApp failed to reach com.apple.photos.service".into()),
            repair_ms: Some(1180),
        },
        Event::AppCrashed {
            udid: u(),
            bundle_identifier: "com.example.app".into(),
            process: "MyApp".into(),
            detail: "SIGABRT".into(),
        },
        Event::LeaseAcquired {
            udid: u(),
            owner: "agent-1".into(),
            bound_to: bound(),
            expires_at: date("2026-12-03T05:30:00Z"),
        },
        Event::LeaseReleased { udid: u(), owner: "agent-1".into(), reason: LeaseEndReason::ConnectionClosed },
        Event::LeaseRenewed { udid: u(), expires_at: date("2026-12-03T06:00:00Z") },
        Event::LeaseQueued { owner: "agent-2".into(), position: 1 },
        Event::PoolChanged { config: PoolConfig { size: 1, idle_minutes: None }, free: vec![u()] },
        Event::MemorySample {
            memory: memory(),
            simulators: vec![SimulatorMemory { udid: u(), processes: 85, bytes: 3_118_465_024 }],
        },
        Event::Log { level: LogLevel::Warn, message: "could not make it light".into(), udid: Some(u()) },
        Event::Lagged { missed: 12 },
    ]
}

fn messages() -> Vec<serde_json::Value> {
    let mut client = ClientInfo::new("fast-ios", "1.0.0", ClientKind::Mcp);
    client.process = Some(process());
    client.label = Some("checkout-tests".into());
    let mut out = vec![
        serde_json::to_value(ClientMessage::Hello(Hello::new(client))).unwrap(),
        serde_json::to_value(ServerMessage::Welcome(Welcome {
            protocol: 1,
            daemon_version: "1.0.0".into(),
            pid: 900,
            instance: "i-1".into(),
            started_at: date("2026-12-03T04:59:00Z"),
            connection: 3,
            capabilities: vec!["events".into(), "leases.connection".into()],
        }))
        .unwrap(),
        serde_json::to_value(ServerMessage::Rejected {
            error: ErrorBody::protocol_mismatch("too old").with_next_step("Update fast-ios"),
        })
        .unwrap(),
        serde_json::to_value(ClientMessage::Cancel { id: 5 }).unwrap(),
        serde_json::to_value(ServerMessage::Progress {
            id: 5, progress: Progress::message("Booting iPhone 18 Pro…")
        })
        .unwrap(),
        serde_json::to_value(ServerMessage::Progress {
            id: 6,
            progress: Progress::data(json!({"event": "repaired", "label": "com.apple.assetsd"})),
        })
        .unwrap(),
        serde_json::to_value(ServerMessage::Response {
            id: 8,
            reply: Reply::Error(ErrorBody::from(&fios_core::FiosError::with_next_step(
                "memory_pressure",
                "No simulator was started",
                "Run fast-ios down",
            ))),
        })
        .unwrap(),
    ];
    for (i, r) in requests().into_iter().enumerate() {
        out.push(serde_json::to_value(ClientMessage::Request { id: 100 + i as u64, request: r }).unwrap());
    }
    for (i, r) in responses().into_iter().enumerate() {
        out.push(serde_json::to_value(ServerMessage::Response { id: 100 + i as u64, reply: Reply::Ok(r) }).unwrap());
    }
    for (i, e) in events().into_iter().enumerate() {
        let env = EventEnvelope { seq: i as u64 + 1, at: date("2026-12-03T05:05:00.250Z"), event: e };
        out.push(serde_json::to_value(ServerMessage::Event { subscription: 7, event: env }).unwrap());
    }
    out
}

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name)
}

fn check(name: &str, actual: &str) {
    let path = golden(name);
    if std::env::var_os("FIOS_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{} is missing; run with FIOS_UPDATE_GOLDEN=1", path.display()));
    assert_eq!(expected, actual, "{name} changed: the wire format changed");
}

#[test]
fn messages_match_golden() {
    let mut text = String::new();
    for m in messages() {
        text.push_str(&fios_proto::frame::encode(&m).unwrap());
    }
    check("messages.ndjson", &text);
}

#[test]
fn schema_matches_golden() {
    let text = fios_core::json::to_string_pretty(&fios_proto::schema::protocol_schema()).unwrap() + "\n";
    check("schema.json", &text);
}

/// Every golden line decodes into its typed envelope and encodes back to
/// the same bytes: nothing is lost or renamed on the way through.
#[test]
fn golden_lines_round_trip() {
    let text = std::fs::read_to_string(golden("messages.ndjson")).unwrap();
    let mut seen = 0;
    for line in text.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        let again = match v["type"].as_str().unwrap() {
            "hello" | "request" | "cancel" => {
                let m: ClientMessage = fios_proto::frame::decode(line.as_bytes()).unwrap();
                fios_core::json::to_string(&m).unwrap()
            }
            _ => {
                let m: ServerMessage = fios_proto::frame::decode(line.as_bytes()).unwrap();
                fios_core::json::to_string(&m).unwrap()
            }
        };
        assert_eq!(line, again);
        seen += 1;
    }
    assert!(seen > 60, "only {seen} golden lines");
}

#[test]
fn every_event_kind_has_a_sample() {
    let mut kinds: Vec<EventKind> = events().iter().map(Event::kind).collect();
    kinds.sort();
    kinds.dedup();
    // Every kind except Unknown.
    assert_eq!(kinds.len(), 20);
}

#[test]
fn every_request_has_a_sample() {
    let mut methods: Vec<&str> = requests().iter().map(Request::method).collect();
    methods.sort();
    methods.dedup();
    assert_eq!(methods.len(), 21);
    let mut answers: Vec<&str> = responses().iter().map(Response::method).collect();
    answers.sort();
    answers.dedup();
    assert_eq!(answers.len(), 20);
}

/// What a daemon newer than this client may send must not break it.
#[test]
fn newer_daemon_messages_decode() {
    let line = r#"{"type":"event","subscription":1,"event":{"seq":1,"at":"2026-12-03T05:00:00.000Z","event":{"type":"warp","x":1}}}"#;
    let m: ServerMessage = fios_proto::frame::decode(line.as_bytes()).unwrap();
    match m {
        ServerMessage::Event { event, .. } => assert_eq!(event.event, Event::Unknown),
        other => panic!("{other:?}"),
    }
    let line = r#"{"type":"response","id":1,"reply":{"ok":{"method":"warp","result":{}}}}"#;
    let m: ServerMessage = fios_proto::frame::decode(line.as_bytes()).unwrap();
    assert!(matches!(m, ServerMessage::Response { reply: Reply::Ok(Response::Unknown), .. }));
    let line = r#"{"type":"welcome","protocol":1,"daemonVersion":"1.1.0","pid":1,"instance":"i","startedAt":"2026-12-03T05:00:00Z","connection":1,"capabilities":[],"newField":true}"#;
    let _: ServerMessage = fios_proto::frame::decode(line.as_bytes()).unwrap();
}
