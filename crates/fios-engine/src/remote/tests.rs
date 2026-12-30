//! [`DaemonBackend`] against a real daemon on a temporary socket, with
//! fios-daemon's `MemoryEngine` behind it: tools through
//! `fios_mcp::tools::dispatch` and the stdio server, leases bound to the
//! connection, progress, cancellation, reconnecting, and the fall back to
//! direct mode. These tests touch no fast-ios state on disk.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fios_core::Result as FiosResult;
use fios_daemon::client::{ClientOptions, DaemonPolicy};
use fios_daemon::{Client, DaemonConfig, Exit, HttpMount, MemoryEngine, Schedule, StopSignal};
use fios_mcp::ProgressUpdate;
use fios_proto::handshake::{ClientInfo, ClientKind};
use fios_proto::request::*;
use fios_proto::response::Output;
use fios_proto::view::BoundTo;
use serde_json::{Map, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf};
use tokio_util::sync::CancellationToken;

use super::*;

// MARK: - A daemon on its own thread

pub(crate) struct TestDaemon {
    _dir: Option<tempfile::TempDir>,
    pub socket: PathBuf,
    stop: StopSignal,
    thread: Option<std::thread::JoinHandle<FiosResult<Exit>>>,
}

impl TestDaemon {
    pub fn start(engine: MemoryEngine) -> Self {
        Self::start_with(engine, Vec::new())
    }

    pub fn start_with(engine: MemoryEngine, mounts: Vec<Arc<dyn HttpMount>>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("fiosd.sock");
        Self::start_at(Some(dir), socket, engine, mounts)
    }

    pub fn start_at(
        dir: Option<tempfile::TempDir>,
        socket: PathBuf,
        engine: MemoryEngine,
        mounts: Vec<Arc<dyn HttpMount>>,
    ) -> Self {
        let mut config = DaemonConfig::at(&socket);
        config.schedule = Schedule::quiet();
        config.watch_fs = false;
        config.shutdown_grace = Duration::from_millis(300);
        config.mounts = mounts;
        let stop = StopSignal::new();
        let s = stop.clone();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(fios_daemon::serve(config, engine, s))
        });
        wait_for(&socket);
        Self { _dir: dir, socket, stop, thread: Some(thread) }
    }

    /// `fast-ios mcp`'s options, at this daemon, which must answer.
    pub fn opts(&self) -> ClientOptions {
        client_options().at(&self.socket).policy(DaemonPolicy::Require)
    }

    pub async fn client(&self) -> Client {
        let opts = ClientOptions::new(ClientInfo::new("test", "0", ClientKind::Test)).at(&self.socket);
        Client::connect(&opts).await.unwrap()
    }

    pub fn stop(mut self) {
        self.stop.stop("test over", false);
        self.thread.take().unwrap().join().unwrap().unwrap();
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

fn wait_for(socket: &Path) {
    for _ in 0..500 {
        if std::os::unix::net::UnixStream::connect(socket).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the daemon did not start");
}

pub(crate) async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

pub(crate) fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

async fn daemon_backend(d: &TestDaemon) -> Arc<DaemonBackend> {
    match connect(&d.opts(), None).await.unwrap() {
        Mode::Daemon(b) => b,
        other => panic!("{other:?}"),
    }
}

fn collector() -> (Progress, Arc<Mutex<Vec<ProgressUpdate>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    (Progress::new(move |u| s.lock().unwrap().push(u)), seen)
}

fn messages(seen: &Mutex<Vec<ProgressUpdate>>) -> Vec<String> {
    seen.lock().unwrap().iter().filter_map(|u| u.message.clone()).collect()
}

fn connection_bound(engine: &MemoryEngine) -> Vec<String> {
    engine
        .leases()
        .into_iter()
        .filter(|l| matches!(l.bound_to, BoundTo::Connection { client: ClientKind::Mcp, .. }))
        .map(|l| l.lease.udid)
        .collect()
}

// MARK: - Through the daemon

#[tokio::test]
async fn a_lease_over_mcp_is_bound_to_the_connection_and_ends_with_it() {
    let engine = MemoryEngine::new();
    let d = TestDaemon::start(engine.clone());
    let backend = daemon_backend(&d).await;

    let out = fios_mcp::tools::dispatch(&*backend, "lease", &args(json!({"owner": "agent-1"})), ToolContext::new())
        .await
        .unwrap();
    let udid = out["udid"].as_str().unwrap().to_string();
    assert_eq!(out["owner"], "agent-1");
    assert_eq!(out["schemaVersion"], 1);
    assert_eq!(connection_bound(&engine), vec![udid.clone()]);

    // The same connection sees and releases it.
    let listed = fios_mcp::tools::dispatch(&*backend, "leases", &Map::new(), ToolContext::new()).await.unwrap();
    assert_eq!(listed["leases"][0]["udid"], udid);

    // A second lease, then the MCP server goes away: both end.
    fios_mcp::tools::dispatch(&*backend, "lease", &Map::new(), ToolContext::new()).await.unwrap();
    assert_eq!(connection_bound(&engine).len(), 2);
    drop(backend);
    eventually("the leases to end with the connection", || engine.leases().is_empty()).await;
}

#[tokio::test]
async fn release_through_the_daemon() {
    let engine = MemoryEngine::new();
    let d = TestDaemon::start(engine.clone());
    let backend = daemon_backend(&d).await;
    let out = fios_mcp::tools::dispatch(&*backend, "lease", &Map::new(), ToolContext::new()).await.unwrap();
    let udid = out["udid"].as_str().unwrap();
    let released = fios_mcp::tools::dispatch(&*backend, "release", &args(json!({"udid": udid})), ToolContext::new())
        .await
        .unwrap();
    assert_eq!(released, json!({"schemaVersion": 1, "udid": udid, "released": true}));
    assert!(engine.leases().is_empty());
}

#[tokio::test]
async fn structured_content_is_the_daemon_output_byte_for_byte() {
    let engine = MemoryEngine::new();
    engine.add_simulator("iPhone A", true);
    engine.add_simulator("iPhone B", false);
    let d = TestDaemon::start(engine.clone());
    let backend = daemon_backend(&d).await;
    let ours = fios_mcp::tools::dispatch(&*backend, "status", &Map::new(), ToolContext::new()).await.unwrap();
    let raw: Output = d.client().await.status(StatusParams::default()).await.unwrap();
    assert_eq!(fios_core::json::to_string(&ours).unwrap(), fios_core::json::to_string(&raw.0).unwrap());
    // status also feeds the simulators resource.
    let body = backend.hub().read_resource(fios_mcp::resources::SIMULATORS_URI).await.unwrap();
    assert!(matches!(&body[0], ResourceBody::Json(v) if *v == ours));
}

#[tokio::test]
async fn engine_tools_reach_the_daemon_and_the_rest_run_here() {
    let engine = MemoryEngine::new();
    let udid = engine.add_simulator("iPhone A", true);
    let d = TestDaemon::start(engine.clone());
    let backend = daemon_backend(&d).await;
    let call = |name: &'static str, a: Value| {
        let backend = backend.clone();
        async move { fios_mcp::tools::dispatch(&*backend, name, &args(a), ToolContext::new()).await }
    };
    let slim = call("slim", json!({"simulator": udid})).await.unwrap();
    assert_eq!(slim, json!({"schemaVersion": 1, "udid": udid, "light": true}));
    let off = call("off", json!({"simulator": udid})).await.unwrap();
    assert_eq!(off["light"], false);
    let measure = call("measure", json!({"simulator": udid})).await.unwrap();
    assert_eq!(measure["simulator"], udid.as_str());
    let pool = call("pool", json!({"size": 2, "idle": "2h"})).await.unwrap();
    assert_eq!(pool["pool"]["size"], 2);
    assert_eq!(pool["pool"]["idleMinutes"], 120);
    let repairs = call("repairs", json!({"limit": 5})).await.unwrap();
    assert!(repairs["repairs"].is_array(), "{repairs}");
    // No daemon request: the catalog comes from this process.
    let catalog = call("catalog", json!({})).await.unwrap();
    let direct = fios_mcp::tools::dispatch(&DirectBackend::new(), "catalog", &Map::new(), ToolContext::new()).await;
    assert_eq!(catalog, direct.unwrap());
    // A daemon error keeps its code and message.
    let err = call("slim", json!({"simulator": "nope"})).await.unwrap_err();
    assert_ne!(err.code(), "internal", "{err}");
}

#[tokio::test]
async fn progress_reaches_the_caller_with_direct_mode_phases() {
    let engine = MemoryEngine::new();
    let d = TestDaemon::start(engine.clone());
    let backend = daemon_backend(&d).await;
    let (progress, seen) = collector();
    let out = fios_mcp::tools::dispatch(&*backend, "lease", &Map::new(), ToolContext::new().with_progress(progress))
        .await
        .unwrap();
    let name = out["name"].as_str().unwrap();
    assert_eq!(messages(&seen), vec!["Booting the simulator".to_string(), format!("Booting {name}…")]);
    let log = backend.hub().read_resource(fios_mcp::resources::LOGS_URI).await.unwrap();
    match &log[0] {
        ResourceBody::Text { text, .. } => assert!(text.contains(&format!("Booting {name}…")), "{text}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn heal_reports_each_daemon_step() {
    let engine = MemoryEngine::new();
    let udid = engine.add_simulator("iPhone A", true);
    let d = TestDaemon::start(engine.clone());
    let backend = daemon_backend(&d).await;
    let (progress, seen) = collector();
    let a = json!({"simulator": udid, "app": "com.example.MyApp", "seconds": 1});
    let out = fios_mcp::tools::dispatch(&*backend, "heal", &args(a), ToolContext::new().with_progress(progress))
        .await
        .unwrap();
    assert_eq!(out["seconds"], 1);
    // The memory engine's steps are not heal events: their JSON is the line.
    assert_eq!(messages(&seen), vec![format!(r#"{{"event":"watching","seconds":1,"udid":"{udid}"}}"#)]);
}

#[test]
fn heal_events_become_direct_mode_lines() {
    let (progress, seen) = collector();
    let reporter = Reporter::new(progress, ResourceHub::new());
    let event = fios_ops::heal_store::HealEvent {
        schema_version: 1,
        event: "repaired".into(),
        time: "12:00:01".into(),
        udid: "U".into(),
        bundle_identifier: "com.example.MyApp".into(),
        label: Some("com.apple.chronod".into()),
        mach_service: None,
        process: None,
        why: Some("widgets".into()),
        evidence: None,
        repair_ms: Some(420),
        ..serde_json::from_value(json!({"event": "x", "time": "", "udid": "", "bundleIdentifier": ""})).unwrap()
    };
    let line = fios_ops::healer::event_line(&event);
    reporter.daemon(DaemonProgress::data(fios_core::json::to_value(&event).unwrap()));
    reporter.daemon(DaemonProgress::message("Installing MyApp…"));
    reporter.daemon(DaemonProgress::message(""));
    assert_eq!(messages(&seen), vec![line, "Installing the app".into(), "Installing MyApp…".into()]);
}

#[tokio::test]
async fn cancelling_a_call_cancels_the_daemon_request() {
    let engine = MemoryEngine::new().with_boot_delay(Duration::from_secs(30));
    let d = TestDaemon::start(engine.clone());
    let backend = daemon_backend(&d).await;

    // notifications/cancelled: the token.
    let cancel = CancellationToken::new();
    let (progress, seen) = collector();
    let cx = ToolContext::new().with_progress(progress).with_cancel(cancel.clone());
    let b = backend.clone();
    let call = tokio::spawn(async move { fios_mcp::tools::dispatch(&*b, "lease", &Map::new(), cx).await });
    eventually("the lease to start booting", || !seen.lock().unwrap().is_empty()).await;
    assert_eq!(engine.leases().len(), 1);
    cancel.cancel();
    let err = tokio::time::timeout(Duration::from_secs(5), call).await.unwrap().unwrap().unwrap_err();
    assert!(matches!(err, FiosError::Cancelled), "{err}");
    eventually("the preparing lease to be undone", || engine.leases().is_empty()).await;

    // Dropping the call's future does the same.
    let (progress, seen) = collector();
    let cx = ToolContext::new().with_progress(progress);
    let empty = Map::new();
    let call = fios_mcp::tools::dispatch(&*backend, "lease", &empty, cx);
    let mut call = Box::pin(call);
    tokio::select! {
        _ = &mut call => panic!("the lease finished"),
        () = eventually("the second lease to start", || !seen.lock().unwrap().is_empty()) => {}
    }
    assert_eq!(engine.leases().len(), 1);
    drop(call);
    eventually("the dropped lease to be undone", || engine.leases().is_empty()).await;
    // The connection is still good.
    let status = fios_mcp::tools::dispatch(&*backend, "status", &Map::new(), ToolContext::new()).await;
    assert!(status.is_ok(), "{status:?}");
}

#[tokio::test]
async fn calls_reconnect_after_the_daemon_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("fiosd.sock");
    let engine = MemoryEngine::new();
    let first = TestDaemon::start_at(None, socket.clone(), engine.clone(), Vec::new());
    let backend = daemon_backend(&first).await;
    fios_mcp::tools::dispatch(&*backend, "lease", &Map::new(), ToolContext::new()).await.unwrap();
    first.stop();

    // While it is gone: a clear error.
    let err = fios_mcp::tools::dispatch(&*backend, "status", &Map::new(), ToolContext::new()).await.unwrap_err();
    assert!(["daemon_unavailable", "disconnected"].contains(&err.code()), "{err}");
    let err = fios_mcp::tools::dispatch(&*backend, "status", &Map::new(), ToolContext::new()).await.unwrap_err();
    assert_eq!(err.code(), "daemon_unavailable", "{err}");
    assert!(err.to_string().contains("stopped and has not come back"), "{err}");

    // Back: the next calls reconnect (after the backoff).
    let second_engine = MemoryEngine::new();
    let _second = TestDaemon::start_at(None, socket, second_engine.clone(), Vec::new());
    let mut ok = None;
    for _ in 0..100 {
        match fios_mcp::tools::dispatch(&*backend, "lease", &Map::new(), ToolContext::new()).await {
            Ok(v) => {
                ok = Some(v);
                break;
            }
            Err(e) => {
                assert_eq!(e.code(), "daemon_unavailable", "{e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
    assert!(ok.is_some(), "never reconnected");
    assert_eq!(connection_bound(&second_engine).len(), 1);
    drop(backend);
    eventually("the new connection's lease to end", || second_engine.leases().is_empty()).await;
}

// MARK: - Without a daemon

#[tokio::test]
async fn no_daemon_means_direct_mode() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("none.sock");
    let opts = client_options().at(&socket).policy(DaemonPolicy::Auto);
    let backend = match connect(&opts, None).await.unwrap() {
        Mode::Direct(b, _) => b,
        other => panic!("{other:?}"),
    };
    let out = fios_mcp::tools::dispatch(&*backend, "catalog", &Map::new(), ToolContext::new()).await.unwrap();
    assert!(out["categories"].is_array(), "{out}");
    match connect(&opts.clone().policy(DaemonPolicy::Off), None).await.unwrap() {
        Mode::Direct(..) => {}
        other => panic!("{other:?}"),
    }
    let err = connect(&opts.policy(DaemonPolicy::Require), None).await.unwrap_err();
    assert_eq!(err.code(), "daemon_unavailable");

    // The stdio server answers in direct mode.
    let mut c = StdioClient::start(client_options().at(&socket).policy(DaemonPolicy::Auto));
    c.initialize().await;
    let id = c.request("tools/call", json!({"name": "catalog", "arguments": {}})).await;
    let reply = c.response(id).await;
    assert!(reply["result"]["structuredContent"]["categories"].is_array(), "{reply}");
}

// MARK: - The stdio server

/// A line-delimited JSON-RPC client for [`serve_io`].
struct StdioClient {
    writer: WriteHalf<DuplexStream>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    next_id: i64,
    backlog: VecDeque<Value>,
    server: tokio::task::JoinHandle<Result<(), FiosError>>,
}

impl StdioClient {
    fn start(opts: ClientOptions) -> Self {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        let server = tokio::spawn(async move { serve_io(&opts, None, sr, sw).await });
        let (cr, cw) = tokio::io::split(client);
        Self { writer: cw, lines: BufReader::new(cr).lines(), next_id: 1, backlog: VecDeque::new(), server }
    }

    async fn send(&mut self, m: Value) {
        let mut line = serde_json::to_string(&m).unwrap();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await;
        id
    }

    async fn initialize(&mut self) {
        let params =
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}});
        let id = self.request("initialize", params).await;
        self.response(id).await;
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
    }

    async fn read(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(10), self.lines.next_line())
            .await
            .expect("the server answered in time")
            .unwrap()
            .expect("the server closed the pipe");
        serde_json::from_str(&line).unwrap()
    }

    async fn response(&mut self, id: i64) -> Value {
        loop {
            let m = self.read().await;
            if m["id"] == id && m.get("method").is_none() {
                return m;
            }
            self.backlog.push_back(m);
        }
    }

    /// Closes stdin and waits for the server to return.
    async fn close(self) -> Result<(), FiosError> {
        drop(self.writer);
        drop(self.lines);
        tokio::time::timeout(Duration::from_secs(5), self.server).await.expect("the server stopped").unwrap()
    }
}

#[tokio::test]
async fn the_stdio_server_leases_with_progress_and_its_exit_ends_the_lease() {
    let engine = MemoryEngine::new();
    let d = TestDaemon::start(engine.clone());
    let mut c = StdioClient::start(d.opts());
    c.initialize().await;
    let id = c
        .request(
            "tools/call",
            json!({"name": "lease", "arguments": {"owner": "agent-7"}, "_meta": {"progressToken": "p1"}}),
        )
        .await;
    let reply = c.response(id).await;
    let out = &reply["result"]["structuredContent"];
    assert_eq!(out["owner"], "agent-7", "{reply}");
    let udid = out["udid"].as_str().unwrap().to_string();
    let progress: Vec<String> = c
        .backlog
        .iter()
        .filter(|m| m["method"] == "notifications/progress")
        .filter_map(|m| m["params"]["message"].as_str().map(str::to_string))
        .collect();
    assert_eq!(progress.first().map(String::as_str), Some("Booting the simulator"), "{:?}", c.backlog);
    assert_eq!(connection_bound(&engine), vec![udid]);

    c.close().await.unwrap();
    eventually("the lease to end with the MCP server", || engine.leases().is_empty()).await;
}

// MARK: - Arguments

/// Records requests and answers each with `answer`.
struct RecordingLink {
    seen: Mutex<Vec<Request>>,
    answer: fn(&Request) -> Response,
}

impl RecordingLink {
    fn new(answer: fn(&Request) -> Response) -> Self {
        Self { seen: Mutex::new(Vec::new()), answer }
    }

    /// The last request, apart from the `savings` read that follows the
    /// tools that report it.
    fn last(&self) -> Request {
        self.seen.lock().unwrap().iter().rev().find(|r| !matches!(r, Request::Savings(_))).cloned().expect("a request")
    }
}

impl DaemonLink for RecordingLink {
    fn inherits_device_set(&self) -> bool {
        false
    }

    async fn request<F>(&self, request: Request, _on_progress: F) -> Result<Response, FiosError>
    where
        F: FnMut(DaemonProgress) + Send,
    {
        let r = (self.answer)(&request);
        self.seen.lock().unwrap().push(request);
        Ok(r)
    }
}

fn echo(request: &Request) -> Response {
    let out = Output(json!({"schemaVersion": 1, "method": request.method()}));
    match request {
        Request::Slim(_) => Response::Slim(out),
        Request::Shot(_) => Response::Shot(out),
        Request::Run(_) => Response::Run(out),
        Request::Heal(_) => Response::Heal(out),
        Request::Repairs(_) => Response::Repairs(out),
        Request::Status(_) => Response::Status(out),
        Request::PoolSet(_) => Response::Pool(fios_proto::response::PoolReport {
            config: Default::default(),
            free: Vec::new(),
            booted: Vec::new(),
            short_because: None,
            output: Some(out),
        }),
        Request::LeaseAcquire(_) => Response::LeaseAcquired(fios_proto::response::LeaseGrant {
            status: fios_proto::response::GrantStatus::Refused,
            lease: None,
            bound_to: None,
            output: out,
        }),
        _ => Response::Off(out),
    }
}

fn recording() -> DaemonBackend<RecordingLink> {
    DaemonBackend::over(RecordingLink::new(echo), DirectBackend::new())
}

async fn send(backend: &DaemonBackend<RecordingLink>, name: &str, a: Value) -> Result<Value, FiosError> {
    fios_mcp::tools::dispatch(backend, name, &args(a), ToolContext::new()).await
}

fn cwd() -> PathBuf {
    std::env::current_dir().unwrap()
}

#[tokio::test]
async fn arguments_become_requests() {
    let b = recording();
    send(&b, "slim", json!({"simulator": "booted", "app": "build/MyApp.app", "full": true, "boot": true}))
        .await
        .unwrap();
    let Request::Slim(p) = b.link().last() else { panic!() };
    assert_eq!(p.app.as_deref(), Some(cwd().join("build/MyApp.app").to_str().unwrap()));
    assert!(p.full && p.boot && !p.restart);

    send(
        &b,
        "shot",
        json!({"app": "/tmp/MyApp.app", "wait": "Welcome", "noSession": true, "scale": 0.5, "buildTimeout": "2m", "noRelaunch": true, "tap": ["Continue"], "steps": ["swipe up"]}),
    )
    .await
    .unwrap();
    let Request::Shot(p) = b.link().last() else { panic!() };
    assert_eq!(p.wait_for.as_deref(), Some("Welcome"));
    assert_eq!(p.settle_seconds, None);
    assert!(p.no_session && p.no_relaunch);
    assert_eq!((p.tap, p.steps), (vec!["Continue".to_string()], vec!["swipe up".to_string()]));
    assert_eq!(p.scale, Some(0.5));
    assert_eq!(p.cache.build_timeout_seconds, Some(120));
    send(&b, "shot", json!({"app": "/tmp/MyApp.app", "wait": "2.5"})).await.unwrap();
    let Request::Shot(p) = b.link().last() else { panic!() };
    assert_eq!((p.settle_seconds, p.wait_for), (Some(2.5), None));

    send(&b, "run", json!({"ttl": "2h", "waitForMemory": "90s", "configuration": "Release"})).await.unwrap();
    let Request::Run(p) = b.link().last() else { panic!() };
    assert_eq!(p.folder.as_deref(), Some(cwd().to_str().unwrap()), "the daemon gets this process's folder");
    assert_eq!((p.ttl_seconds, p.wait_seconds), (Some(7200), Some(90)));
    assert_eq!(p.bind, LeaseBind::Connection);
    assert_eq!(p.cache.configuration.as_deref(), Some("Release"));

    send(&b, "lease", json!({"pid": 4242, "ttl": "90s", "full": true})).await.unwrap();
    let Request::LeaseAcquire(p) = b.link().last() else { panic!() };
    assert_eq!(p.bind, LeaseBind::Process { pid: 4242, start_time: None });
    assert_eq!(p.ttl_seconds, Some(90));
    send(&b, "lease", json!({"full": true})).await.unwrap();
    let Request::LeaseAcquire(p) = b.link().last() else { panic!() };
    assert_eq!((p.bind, p.ttl_seconds, p.wait_seconds), (LeaseBind::Connection, None, None));

    send(&b, "heal", json!({"simulator": "U", "app": "com.example.MyApp", "seconds": 30, "cooldown": -5}))
        .await
        .unwrap();
    let Request::Heal(p) = b.link().last() else { panic!() };
    assert_eq!(p.app.as_deref(), Some("com.example.MyApp"));
    assert_eq!((p.seconds, p.cooldown_seconds), (Some(30), Some(0)));

    send(&b, "repairs", json!({"udid": "U", "bundleId": "com.example.MyApp", "limit": 3})).await.unwrap();
    let Request::Repairs(p) = b.link().last() else { panic!() };
    assert_eq!(p, RepairsParams { udid: Some("U".into()), app: Some("com.example.MyApp".into()), limit: Some(3) });

    send(&b, "pool", json!({"size": 3, "full": true, "timeout": "90s", "idle": "45m"})).await.unwrap();
    let Request::PoolSet(p) = b.link().last() else { panic!() };
    assert_eq!((p.size, p.wait_seconds, p.idle_minutes), (Some(3), Some(90), Some(45)));
}

#[tokio::test]
async fn the_device_set_is_resolved_here() {
    let b = recording();
    let dir = tempfile::tempdir().unwrap();
    let set = dir.path().join("sets/one");
    let cx = ToolContext::new().with_device_set(Some(set.display().to_string()));
    fios_mcp::tools::dispatch(&b, "status", &Map::new(), cx).await.unwrap();
    let Request::Status(p) = b.link().last() else { panic!() };
    assert_eq!(p.device_set.as_deref(), Some(set.to_str().unwrap()));
    assert!(set.is_dir(), "created like direct mode does");
    // deviceSet in the arguments wins over the server's.
    let other = dir.path().join("two");
    let cx = ToolContext::new().with_device_set(Some(set.display().to_string()));
    let a = args(json!({"simulator": "booted", "deviceSet": other.to_str().unwrap()}));
    fios_mcp::tools::dispatch(&b, "slim", &a, cx).await.unwrap();
    let Request::Slim(p) = b.link().last() else { panic!() };
    assert_eq!(p.device_set.as_deref(), Some(other.to_str().unwrap()));
}

#[tokio::test]
async fn bad_arguments_fail_like_direct_mode_before_reaching_the_daemon() {
    let b = recording();
    let cases = [
        ("lease", json!({"full": true, "ttl": "soon"})),
        ("lease", json!({"full": true, "waitForMemory": "later"})),
        ("lease", json!({"keep": ["no-such-service"]})),
        ("run", json!({"ttl": "soon"})),
        ("run", json!({"grant": ["camera"]})),
        ("shot", json!({"app": "/tmp/MyApp.app", "scale": 2.0})),
        ("shot", json!({"app": "/tmp/MyApp.app", "timeout": -1})),
        ("shot", json!({"app": "/tmp/MyApp.app", "buildTimeout": "later"})),
        ("pool", json!({"size": 9})),
        ("pool", json!({"size": 1, "full": true, "maxPressure": "high"})),
        ("pool", json!({"size": 1, "full": true, "idle": "30s"})),
        ("heal", json!({"simulator": "U", "app": "com.example.MyApp", "seconds": 0})),
    ];
    for (name, a) in cases {
        let ours = send(&b, name, a.clone()).await.unwrap_err();
        let direct = fios_mcp::tools::dispatch(&DirectBackend::new(), name, &args(a.clone()), ToolContext::new())
            .await
            .unwrap_err();
        assert_eq!(ours.to_json(), direct.to_json(), "{name} {a}");
    }
    assert!(b.link().seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_answer_of_the_wrong_kind_is_an_internal_error() {
    let b = DaemonBackend::over(RecordingLink::new(|_| Response::Off(Output(json!({})))), DirectBackend::new());
    let err = send(&b, "status", json!({})).await.unwrap_err();
    assert_eq!(err.code(), "internal");
    assert_eq!(err.to_string(), "The daemon answered status with off.");
}
