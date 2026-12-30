//! A raw JSON-RPC client over an in-process pipe, and a scriptable backend.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fios_core::FiosError;
use fios_mcp::args::*;
use fios_mcp::resources::{ResourceBody, ResourceChange, ResourceEntry};
use fios_mcp::stub::not_ready;
use fios_mcp::{Phase, ResourceBackend, ResourceHub, ServeOptions, ToolBackend, ToolContext, ToolResult};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf};
use tokio::sync::{Notify, broadcast, mpsc};

pub const WAIT: Duration = Duration::from_secs(10);

/// A line-delimited JSON-RPC client talking to one in-process server.
pub struct Client {
    writer: WriteHalf<DuplexStream>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    next_id: i64,
    /// Messages read while waiting for something else.
    pub backlog: VecDeque<Value>,
}

impl Client {
    pub async fn start<B: fios_mcp::Backend>(backend: Arc<B>) -> Self {
        Self::start_with(backend, ServeOptions::default()).await
    }

    pub async fn start_with<B: fios_mcp::Backend>(backend: Arc<B>, options: ServeOptions) -> Self {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        tokio::spawn(async move {
            if let Err(e) = fios_mcp::serve_io(backend, options, sr, sw).await {
                eprintln!("server ended: {e}");
            }
        });
        let (cr, cw) = tokio::io::split(client);
        Self { writer: cw, lines: BufReader::new(cr).lines(), next_id: 1, backlog: VecDeque::new() }
    }

    /// Starts and completes the handshake.
    pub async fn ready<B: fios_mcp::Backend>(backend: Arc<B>) -> Self {
        let mut c = Self::start(backend).await;
        c.initialize("2025-06-18").await;
        c
    }

    pub async fn initialize(&mut self, version: &str) -> Value {
        let reply = self
            .request(
                "initialize",
                json!({"protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "fast-ios-test", "version": "1"}}),
            )
            .await;
        self.notify("notifications/initialized", None).await;
        reply
    }

    pub async fn send(&mut self, message: &Value) {
        let mut line = serde_json::to_string(message).unwrap();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    /// Sends a request and returns its id without waiting.
    pub async fn send_request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await;
        id
    }

    pub async fn notify(&mut self, method: &str, params: Option<Value>) {
        let mut m = json!({"jsonrpc": "2.0", "method": method});
        if let Some(p) = params {
            m["params"] = p;
        }
        self.send(&m).await;
    }

    /// The next message from the server (backlog first).
    pub async fn next(&mut self) -> Value {
        if let Some(m) = self.backlog.pop_front() {
            return m;
        }
        self.read().await
    }

    async fn read(&mut self) -> Value {
        let line = tokio::time::timeout(WAIT, self.lines.next_line())
            .await
            .expect("server answered in time")
            .expect("read")
            .expect("server closed the pipe");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("server wrote something that is not JSON ({e}): {line}"))
    }

    /// Waits for the response to `id`; other messages go to the backlog.
    pub async fn response(&mut self, id: i64) -> Value {
        if let Some(pos) = self.backlog.iter().position(|m| m["id"] == id && m.get("method").is_none()) {
            return self.backlog.remove(pos).unwrap();
        }
        loop {
            let m = self.read().await;
            if m["id"] == id && m.get("method").is_none() {
                return m;
            }
            self.backlog.push_back(m);
        }
    }

    /// Waits for a notification named `method`; other messages go to the backlog.
    pub async fn notification(&mut self, method: &str) -> Value {
        if let Some(pos) = self.backlog.iter().position(|m| m["method"] == method && m.get("id").is_none()) {
            return self.backlog.remove(pos).unwrap();
        }
        loop {
            let m = self.read().await;
            if m["method"] == method && m.get("id").is_none() {
                return m;
            }
            self.backlog.push_back(m);
        }
    }

    /// Whatever arrives within `within`, without blocking past it.
    pub async fn drain(&mut self, within: Duration) -> Vec<Value> {
        let mut out: Vec<Value> = self.backlog.drain(..).collect();
        while let Ok(Ok(Some(line))) = tokio::time::timeout(within, self.lines.next_line()).await {
            out.push(serde_json::from_str(&line).unwrap());
        }
        out
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params).await;
        let reply = self.response(id).await;
        assert_eq!(reply["jsonrpc"], "2.0", "{reply}");
        assert!(reply.get("result").is_some() != reply.get("error").is_some(), "result xor error: {reply}");
        reply
    }

    pub async fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": arguments})).await
    }
}

/// `tests/golden/swift/<path>` when the golden files are checked out.
pub fn golden(path: &str) -> Option<Value> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/swift");
    let file = root.join(path);
    match std::fs::read_to_string(&file) {
        Ok(text) => Some(serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))),
        Err(_) => {
            assert!(
                std::env::var_os("FIOS_REQUIRE_GOLDEN").is_none(),
                "golden file {} is missing and FIOS_REQUIRE_GOLDEN is set",
                file.display()
            );
            eprintln!("skipping the comparison: {} is not checked out", file.display());
            None
        }
    }
}

/// Every golden file whose name starts with `prefix` in `tests/golden/swift/<dir>`.
pub fn golden_files(dir: &str, prefix: &str) -> Vec<(String, Value)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/swift").join(dir);
    let Ok(entries) = std::fs::read_dir(&root) else { return vec![] };
    let mut out: Vec<(String, Value)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
        .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
        .filter_map(|e| {
            let text = std::fs::read_to_string(e.path()).ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), serde_json::from_str(&text).ok()?))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Fires once when dropped: proof that a tool's future was dropped.
pub struct DropFlag(pub Arc<AtomicBool>, pub Option<mpsc::UnboundedSender<()>>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
        if let Some(tx) = self.1.take() {
            let _ = tx.send(());
        }
    }
}

/// A backend whose tools are scripted for the tests:
/// - `shot` reports the boot, install, launch and read-the-screen phases,
///   then waits for `release_shot` (when `hold_shot` is set) and answers.
/// - `heal` never finishes; dropping it fires `heal_dropped`.
/// - `run` runs `sh -c 'echo $$ > pidfile; exec sleep 30'` through
///   `fios_host::shell::run` and never finishes on its own.
/// - `leases` and `catalog` answer at once; `status` echoes the device set.
pub struct FakeBackend {
    pub hub: ResourceHub,
    pub hold_shot: AtomicBool,
    pub release_shot: Notify,
    pub started: mpsc::UnboundedSender<&'static str>,
    pub heal_dropped: Arc<AtomicBool>,
    pub heal_dropped_tx: Mutex<Option<mpsc::UnboundedSender<()>>>,
    pub pid_file: PathBuf,
}

impl FakeBackend {
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<&'static str>) {
        let (started, rx) = mpsc::unbounded_channel();
        let pid_file = std::env::temp_dir().join(format!("fios-mcp-test-{}-{}.pid", std::process::id(), rand_suffix()));
        let backend = Self {
            hub: ResourceHub::new(),
            hold_shot: AtomicBool::new(false),
            release_shot: Notify::new(),
            started,
            heal_dropped: Arc::new(AtomicBool::new(false)),
            heal_dropped_tx: Mutex::new(None),
            pid_file,
        };
        (Arc::new(backend), rx)
    }
}

fn rand_suffix() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

pub fn shot_output() -> Value {
    json!({
        "schemaVersion": 1,
        "simulator": {"udid": "U1", "name": "iPhone", "runtime": "iOS 27.0", "runtimeIdentifier": "com.apple.CoreSimulator.SimRuntime.iOS-27-0", "deviceType": null, "state": "Booted"},
        "simulatorSource": "given", "bundleId": "com.example.app", "appPath": "/tmp/App.app", "installed": true,
        "url": null, "openPromptAccepted": null, "urlNote": null, "screenshot": "/tmp/shot.png",
        "screenshotBytes": 10, "screenshotWidth": 300, "screenshotHeight": 600, "pixelsPerPoint": 1,
        "treeSession": null, "granted": [], "screenStable": true, "screenStability": "identical",
        "changedPercent": null, "waitText": null, "waitTextFound": null, "treeStatus": "skipped",
        "treeNote": null, "tree": null, "treeElements": null, "appCache": null,
        "timings": [{"step": "launch", "ms": 5}], "totalMs": 5, "log": ["a/b"],
    })
}

pub fn leases_output() -> Value {
    json!({
        "schemaVersion": 1, "deviceSet": null, "leases": [], "pool": [], "queue": [], "released": [],
        "memory": {"availableMB": 8000, "totalMB": 16000, "pressure": "normal"}, "shutDown": [], "poolStatus": [],
    })
}

macro_rules! not_ready {
    ($($method:ident: $Args:ty),* $(,)?) => {
        $(
            async fn $method(&self, _args: $Args, _cx: ToolContext) -> ToolResult<Value> {
                Err(not_ready(stringify!($method)))
            }
        )*
    };
}

impl ToolBackend for FakeBackend {
    type Status = Value;
    type Profile = Value;
    type Slim = Value;
    type Off = Value;
    type Measure = Value;
    type Catalog = Value;
    type Lease = Value;
    type Release = Value;
    type Leases = Value;
    type Fold = Value;
    type Heal = Value;
    type Repairs = Value;
    type Shot = Value;
    type Run = Value;
    type Apps = Value;
    type Pool = Value;
    type Doctor = Value;

    async fn status(&self, _args: StatusArgs, cx: ToolContext) -> ToolResult<Value> {
        Ok(json!({"schemaVersion": 1, "deviceSet": cx.device_set, "simulators": []}))
    }

    async fn catalog(&self, _args: CatalogArgs, _cx: ToolContext) -> ToolResult<Value> {
        Ok(json!({"schemaVersion": 1, "slimmableCount": 0, "categories": [], "neverDisabled": []}))
    }

    async fn leases(&self, _args: LeasesArgs, _cx: ToolContext) -> ToolResult<Value> {
        Ok(leases_output())
    }

    async fn shot(&self, _args: ShotArgs, cx: ToolContext) -> ToolResult<Value> {
        let _ = self.started.send("shot");
        cx.progress.phase(Phase::Booting);
        cx.progress.phase(Phase::Installing);
        cx.progress.phase(Phase::Launching);
        if self.hold_shot.load(Ordering::SeqCst) {
            self.release_shot.notified().await;
        }
        cx.progress.phase(Phase::ReadingScreen);
        Ok(shot_output())
    }

    async fn heal(&self, _args: HealArgs, _cx: ToolContext) -> ToolResult<Value> {
        let tx = self.heal_dropped_tx.lock().unwrap().take();
        let _flag = DropFlag(self.heal_dropped.clone(), tx);
        let _ = self.started.send("heal");
        std::future::pending::<()>().await;
        unreachable!()
    }

    async fn run(&self, _args: RunArgs, _cx: ToolContext) -> ToolResult<Value> {
        let script = format!("echo $$ > '{}'; exec sleep 30", self.pid_file.display());
        let _ = self.started.send("run");
        fios_host::shell::run(fios_host::Cmd::new("sh").arg("-c").arg(script)).await?;
        Err(FiosError::internal("sleep finished: the run was not cancelled"))
    }

    not_ready!(
        profile: ProfileArgs,
        slim: SlimArgs,
        off: OffArgs,
        measure: MeasureArgs,
        lease: LeaseArgs,
        release: ReleaseArgs,
        fold: FoldArgs,
        repairs: RepairsArgs,
        apps: AppsArgs,
        pool: PoolArgs,
        doctor: DoctorArgs,
    );
}

impl ResourceBackend for FakeBackend {
    async fn list_resources(&self) -> Result<Vec<ResourceEntry>, FiosError> {
        self.hub.list_resources().await
    }
    async fn read_resource(&self, uri: &str) -> Result<Vec<ResourceBody>, FiosError> {
        self.hub.read_resource(uri).await
    }
    fn watch(&self) -> broadcast::Receiver<ResourceChange> {
        self.hub.watch()
    }
}
