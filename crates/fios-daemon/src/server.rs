//! The socket server.
//!
//! One thread, one `LocalSet`: an accept loop, a task per connection, a
//! task per request, a forwarder per subscription, the world model's jobs,
//! and a task serving in-process connections for mounts. Nothing here
//! blocks the thread: tools run through `fios_host::shell::run`, which is
//! async.
//!
//! # Lifecycle
//!
//! 1. Take `fiosd.lock` (a second daemon refuses to start), let the engine
//!    rebuild its state (`Engine::startup`), take the baseline scan.
//! 2. Replace a stale socket file, bind, `chmod 0600`, publish
//!    `daemon_started`, start the world jobs and the mounts.
//! 3. Serve until [`StopSignal::stop`] (SIGTERM, SIGINT, `shutdown_daemon`).
//! 4. Publish `daemon_stopping`; refuse new work; give running requests
//!    `shutdown_grace`; cancel the rest (they are answered `shutting_down`);
//!    stop the jobs and mounts; `Engine::shutdown`; remove the socket.
//!
//! Leases bound to connections are not ended at shutdown: the engine keeps
//! them (with the client's process from the handshake), so a daemon restart
//! does not take simulators away from agents that are still running.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fios_core::{FiosError, Result};
use fios_proto::error::ErrorBody;
use fios_proto::event::Event;
use fios_proto::frame::{self, FrameReader};
use fios_proto::handshake::{Welcome, capability};
use fios_proto::message::{ClientMessage, Progress, Reply, ServerMessage};
use fios_proto::request::{Request, ShutdownDaemonParams, SubscribeParams};
use fios_proto::response::{Pong, Response, ShuttingDown, Subscribed, Unsubscribed};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::bus::{EventBus, EventSink};
use crate::config::DaemonConfig;
use crate::context::HostContext;
use crate::engine::{ConnectionInfo, Cx, Engine, ProgressSink, dispatch};
use crate::mount::{DaemonHandle, DaemonInfo, LocalCall};
use crate::world::{WorldHandle, WorldJobs, publish_ended, refresh_once};

/// Every request method this daemon knows (for `unknown_method` answers).
const KNOWN_REQUESTS: &[&str] = &[
    "ping",
    "status",
    "leases",
    "lease_acquire",
    "lease_release",
    "lease_renew",
    "pool_get",
    "pool_set",
    "slim",
    "off",
    "shutdown",
    "run",
    "shot",
    "heal",
    "repairs",
    "savings",
    "measure",
    "subscribe",
    "unsubscribe",
    "shutdown_daemon",
];

/// Messages queued for one connection before writers wait (and event
/// forwarders start to lag).
const OUT_QUEUE: usize = 1024;

/// How the daemon ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Stopped on request; launchd leaves it stopped until the next login.
    Stopped,
    /// Asked to restart (after an upgrade): exit non-zero so launchd's
    /// `KeepAlive { SuccessfulExit = false }` starts a fresh daemon.
    Restart,
}

impl Exit {
    /// The process exit status.
    pub fn code(self) -> i32 {
        match self {
            Self::Stopped => 0,
            // EX_TEMPFAIL
            Self::Restart => 75,
        }
    }
}

/// Stops a running daemon. Cheap to clone, `Send + Sync`. The first
/// reason given wins.
#[derive(Clone, Default)]
pub struct StopSignal {
    token: CancellationToken,
    why: Arc<Mutex<Option<(String, bool)>>>,
}

impl StopSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stop(&self, reason: impl Into<String>, restart: bool) {
        {
            let mut why = self.why.lock().unwrap_or_else(|e| e.into_inner());
            if why.is_none() {
                *why = Some((reason.into(), restart));
            }
        }
        self.token.cancel();
    }

    pub fn is_stopped(&self) -> bool {
        self.token.is_cancelled()
    }

    pub async fn stopped(&self) {
        self.token.cancelled().await;
    }

    fn reason(&self) -> (String, bool) {
        self.why
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| ("The daemon was asked to stop.".into(), false))
    }
}

/// Runs a daemon until `stop` fires, on its own `LocalSet` (call it from a
/// tokio runtime; a current-thread one is enough).
pub async fn serve<E: Engine>(config: DaemonConfig, engine: E, stop: StopSignal) -> Result<Exit> {
    let host = config.host.clone();
    tokio::task::LocalSet::new().run_until(host.scope(serve_local(config, engine, stop))).await
}

/// [`serve`], stopping on SIGTERM or SIGINT: what `fast-ios daemon` runs.
pub async fn run<E: Engine>(config: DaemonConfig, engine: E) -> Result<Exit> {
    let stop = StopSignal::new();
    let watcher = tokio::spawn(stop_on_signals(stop.clone()));
    let exit = serve(config, engine, stop).await;
    watcher.abort();
    exit
}

async fn stop_on_signals(stop: StopSignal) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
            tracing::warn!("cannot listen for signals");
            return;
        };
        let name = tokio::select! {
            _ = term.recv() => "SIGTERM",
            _ = int.recv() => "SIGINT",
        };
        tracing::info!("{name}: stopping");
        stop.stop(format!("{name} received."), false);
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        stop.stop("Interrupted.", false);
    }
}

/// Holds `fiosd.lock` while the daemon runs.
struct LockGuard {
    _file: std::fs::File,
}

fn take_lock(path: &Path) -> Result<LockGuard> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            let holder = std::fs::read_to_string(path).unwrap_or_default();
            let holder = holder.trim();
            let who = if holder.is_empty() { String::new() } else { format!(" (pid {holder})") };
            return Err(FiosError::with_next_step(
                "daemon_running",
                format!("Another fast-ios daemon is already running{who}."),
                "Stop it with `fast-ios daemon stop`, or talk to it instead of starting a second one.",
            ));
        }
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    file.set_len(0)?;
    writeln!(file, "{}", std::process::id())?;
    Ok(LockGuard { _file: file })
}

fn bind(socket: &Path) -> Result<UnixListener> {
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // We hold the lock, so a socket file left here is from a daemon that died.
    match std::fs::remove_file(socket) {
        Ok(()) => tracing::info!(socket = %socket.display(), "removed a stale socket"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(socket)
        .map_err(|e| FiosError::internal(format!("Cannot listen on {}: {e}", socket.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(listener)
}

/// Shared by every task of one daemon.
struct Server<E: Engine> {
    engine: Rc<E>,
    cx: Cx,
    bus: EventBus,
    world: WorldHandle,
    host: HostContext,
    info: Arc<DaemonInfo>,
    capabilities: Vec<String>,
    handshake_timeout: Duration,
    started: Instant,
    stop: StopSignal,
    /// Fires after the grace period: cancel what still runs, close connections.
    hard: CancellationToken,
    shutting_down: Cell<bool>,
    in_flight: Cell<u32>,
    connections: Cell<u32>,
    next_connection: Cell<u64>,
}

impl<E: Engine> Server<E> {
    fn connection_id(&self) -> u64 {
        let id = self.next_connection.get() + 1;
        self.next_connection.set(id);
        id
    }

    fn pong(&self) -> Response {
        Response::Pong(Pong {
            daemon_version: self.info.version.clone(),
            uptime_seconds: self.started.elapsed().as_secs(),
            in_flight: self.in_flight.get(),
            connections: self.connections.get(),
        })
    }

    fn shutdown_reply(&self, p: ShutdownDaemonParams) -> Response {
        let reason = p.reason.unwrap_or_else(|| "A client asked the daemon to stop.".into());
        tracing::info!(%reason, restart = p.restart, "shutdown requested");
        self.stop.stop(reason, p.restart);
        Response::ShuttingDown(ShuttingDown { pid: self.info.pid, in_flight: self.in_flight.get(), restart: p.restart })
    }

    /// The `since` a subscription replays from: a resume from another
    /// daemon instance replays everything still buffered.
    fn since_for(&self, p: &SubscribeParams) -> Option<u64> {
        match (&p.since_seq, &p.instance) {
            (Some(_), Some(i)) if *i != self.info.instance => Some(0),
            (s, _) => *s,
        }
    }

    /// Runs one engine request, refreshing the world after mutations.
    async fn run_engine(&self, cx: &Cx, request: Request) -> std::result::Result<Response, ErrorBody> {
        let mutates = request.mutates();
        let method = request.method();
        let started = Instant::now();
        let result = dispatch(&*self.engine, cx, request).await;
        tracing::debug!(method, ms = started.elapsed().as_millis() as u64, ok = result.is_ok(), "request");
        if mutates {
            self.world.request_refresh();
        }
        result.map_err(|e| ErrorBody::from(&e))
    }

    async fn connection_closed(&self, info: &ConnectionInfo) {
        let ended = self.engine.connection_closed(&self.cx, info).await;
        if !ended.is_empty() {
            tracing::info!(connection = info.id, leases = ended.len(), "connection closed; leases released");
            publish_ended(&self.cx, ended);
            self.world.request_refresh();
        }
    }
}

/// Counts a running request; the count drops even when the request's
/// future is dropped (cancelled).
struct InFlight<'a>(&'a Cell<u32>);

impl<'a> InFlight<'a> {
    fn new(c: &'a Cell<u32>) -> Self {
        c.set(c.get() + 1);
        Self(c)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

async fn serve_local<E: Engine>(config: DaemonConfig, engine: E, stop: StopSignal) -> Result<Exit> {
    let lock = take_lock(&config.lock)?;
    let host = config.host.clone();
    let pid = std::process::id() as i32;
    let info = Arc::new(DaemonInfo {
        version: config.version.clone(),
        pid,
        instance: uuid::Uuid::new_v4().to_string(),
        started_at: host.now(),
    });
    let bus = EventBus::with_sizes(host.clone(), config.event_capacity, config.event_replay);
    let world = WorldHandle::default();
    world.set_expect_window(config.schedule.expect_window);
    let cx = Cx::new(EventSink::new(bus.clone()), world.clone());
    let engine = Rc::new(engine);

    engine.startup(&cx).await?;
    if let Err(e) = refresh_once(&*engine, &cx, config.schedule.scan_timeout).await {
        tracing::warn!("the first scan failed: {e}");
    }
    let listener = bind(&config.socket)?;
    tracing::info!(socket = %config.socket.display(), pid, instance = %info.instance, "fiosd listening");

    let mut capabilities: Vec<String> = [
        capability::EVENTS,
        capability::EVENT_REPLAY,
        capability::LEASES_BY_CONNECTION,
        capability::CANCEL,
        capability::PROGRESS,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    capabilities.extend(config.mounts.iter().filter_map(|m| m.capability().map(str::to_string)));

    let server = Rc::new(Server {
        engine: engine.clone(),
        cx: cx.clone(),
        bus: bus.clone(),
        world: world.clone(),
        host: host.clone(),
        info: info.clone(),
        capabilities,
        handshake_timeout: config.handshake_timeout,
        started: Instant::now(),
        stop: stop.clone(),
        hard: CancellationToken::new(),
        shutting_down: Cell::new(false),
        in_flight: Cell::new(0),
        connections: Cell::new(0),
        next_connection: Cell::new(0),
    });

    bus.publish(Event::DaemonStarted { version: info.version.clone(), pid, instance: info.instance.clone() });

    let jobs_stop = CancellationToken::new();
    let jobs = WorldJobs {
        engine: engine.clone(),
        cx: cx.clone(),
        schedule: config.schedule.clone(),
        host: host.clone(),
        sets: config.watch_sets.clone(),
        watch_fs: config.watch_fs,
        stop: jobs_stop.clone(),
    }
    .start();

    // In-process connections for mounts.
    let (local_tx, local_rx) = mpsc::unbounded_channel();
    let handle = DaemonHandle { tx: local_tx, bus: bus.clone(), world: world.clone(), info: info.clone() };
    let local_task = host.spawn_local(local_calls(server.clone(), local_rx));
    let mounts_stop = CancellationToken::new();
    let mut mounts = Vec::new();
    for m in &config.mounts {
        let (name, fut) = (m.name().to_string(), m.serve(handle.clone(), mounts_stop.clone()));
        let h = host.clone();
        mounts.push(tokio::spawn(async move {
            if let Err(e) = h.scope(fut).await {
                tracing::error!(mount = %name, "mount stopped: {e}");
            }
        }));
    }
    drop(handle);

    // Accept until asked to stop.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = stop.stopped() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let (s, h) = (server.clone(), host.clone());
                    connections.spawn_local(async move { h.scope(connection(s, stream)).await });
                }
                Err(e) => {
                    tracing::warn!("accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            // Reap finished connection tasks as we go.
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }

    // Shutdown.
    let (reason, restart) = stop.reason();
    tracing::info!(%reason, restart, "fiosd stopping");
    server.shutting_down.set(true);
    drop(listener);
    let _ = std::fs::remove_file(&config.socket);
    bus.publish(Event::DaemonStopping { reason });
    let deadline = Instant::now() + config.shutdown_grace;
    while server.in_flight.get() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    if server.in_flight.get() > 0 {
        tracing::warn!(in_flight = server.in_flight.get(), "cancelling requests still running");
    }
    server.hard.cancel();
    jobs_stop.cancel();
    mounts_stop.cancel();
    let _ =
        tokio::time::timeout(Duration::from_secs(2), async { while connections.join_next().await.is_some() {} }).await;
    connections.abort_all();
    for j in jobs {
        if tokio::time::timeout(Duration::from_secs(1), &mut { j }).await.is_err() {
            tracing::warn!("a background job did not stop in time");
        }
    }
    local_task.abort();
    for m in mounts {
        let abort = m.abort_handle();
        if tokio::time::timeout(Duration::from_secs(2), m).await.is_err() {
            abort.abort();
        }
    }
    engine.shutdown(&cx).await;
    drop(lock);
    tracing::info!("fiosd stopped");
    Ok(if restart { Exit::Restart } else { Exit::Stopped })
}

async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(r: &mut FrameReader<R>) -> Result<Option<Vec<u8>>> {
    Ok(r.next_line().await?.map(<[u8]>::to_vec))
}

fn line(msg: &ServerMessage) -> Option<String> {
    match frame::encode(msg) {
        Ok(l) => Some(l),
        Err(e) => {
            tracing::error!("cannot encode a message: {e}");
            None
        }
    }
}

/// One socket connection, from handshake to close.
async fn connection<E: Engine>(server: Rc<Server<E>>, stream: UnixStream) {
    let (rd, mut wr) = stream.into_split();
    let mut reader = FrameReader::new(BufReader::new(rd));

    // Handshake.
    let hello = match tokio::time::timeout(server.handshake_timeout, reader.next::<ClientMessage>()).await {
        Ok(Ok(Some(ClientMessage::Hello(h)))) => h,
        Ok(Ok(None)) => return,
        Ok(Ok(Some(_))) => {
            reject(&mut wr, ErrorBody::bad_message("The first message must be a hello.")).await;
            return;
        }
        Ok(Err(e)) => {
            reject(&mut wr, ErrorBody::bad_message(e.to_string())).await;
            return;
        }
        Err(_) => {
            reject(&mut wr, ErrorBody::bad_message("No hello within the handshake timeout.")).await;
            return;
        }
    };
    if server.shutting_down.get() {
        reject(&mut wr, ErrorBody::shutting_down()).await;
        return;
    }
    let protocol = match fios_proto::handshake::negotiate(
        &hello,
        fios_proto::MIN_PROTOCOL_VERSION,
        fios_proto::PROTOCOL_VERSION,
    ) {
        Ok(p) => p,
        Err(e) => {
            reject(&mut wr, e).await;
            return;
        }
    };
    let id = server.connection_id();
    let info = Arc::new(ConnectionInfo { id, client: hello.client });
    let welcome = ServerMessage::Welcome(Welcome {
        protocol,
        daemon_version: server.info.version.clone(),
        pid: server.info.pid,
        instance: server.info.instance.clone(),
        started_at: server.info.started_at,
        connection: id,
        capabilities: server.capabilities.clone(),
    });
    if frame::write_frame(&mut wr, &welcome).await.is_err() {
        return;
    }
    tracing::info!(connection = id, client = %info.client.name, kind = ?info.client.kind, "connected");
    server.connections.set(server.connections.get() + 1);

    // Writer.
    let (out, mut out_rx) = mpsc::channel::<String>(OUT_QUEUE);
    let writer = server.host.spawn_local(async move {
        while let Some(l) = out_rx.recv().await {
            if frame::write_line(&mut wr, &l).await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });

    let conn = Rc::new(Conn {
        server: server.clone(),
        info: info.clone(),
        out,
        requests: RefCell::new(HashMap::new()),
        subscriptions: RefCell::new(HashMap::new()),
    });

    // Reader.
    let mut by_daemon = false;
    loop {
        tokio::select! {
            _ = server.hard.cancelled() => {
                by_daemon = true;
                break;
            }
            r = read_line(&mut reader) => match r {
                Ok(Some(bytes)) => conn.clone().handle(&bytes).await,
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(connection = id, "read failed: {e}");
                    break;
                }
            },
        }
    }

    // Close.
    let pending: Vec<(u64, JoinHandle<()>)> = conn.requests.borrow_mut().drain().collect();
    for (rid, h) in pending {
        h.abort();
        if by_daemon {
            conn.send(ServerMessage::Response { id: rid, reply: Reply::Error(ErrorBody::shutting_down()) }).await;
        }
    }
    for (_, h) in conn.subscriptions.borrow_mut().drain() {
        h.abort();
    }
    server.connections.set(server.connections.get().saturating_sub(1));
    if by_daemon {
        // The engine keeps connection-bound leases across a restart.
        drop(conn);
        let _ = tokio::time::timeout(Duration::from_secs(1), writer).await;
    } else {
        tracing::info!(connection = id, "disconnected");
        drop(conn);
        writer.abort();
        server.connection_closed(&info).await;
    }
}

async fn reject(wr: &mut tokio::net::unix::OwnedWriteHalf, error: ErrorBody) {
    tracing::info!(code = %error.code, "handshake rejected: {}", error.message);
    let _ = frame::write_frame(wr, &ServerMessage::Rejected { error }).await;
    let _ = wr.shutdown().await;
}

struct Conn<E: Engine> {
    server: Rc<Server<E>>,
    info: Arc<ConnectionInfo>,
    out: mpsc::Sender<String>,
    requests: RefCell<HashMap<u64, JoinHandle<()>>>,
    subscriptions: RefCell<HashMap<u64, JoinHandle<()>>>,
}

impl<E: Engine> Conn<E> {
    async fn send(&self, msg: ServerMessage) {
        if let Some(l) = line(&msg) {
            let _ = self.out.send(l).await;
        }
    }

    async fn reply(&self, id: u64, r: std::result::Result<Response, ErrorBody>) {
        self.send(ServerMessage::Response { id, reply: r.into() }).await;
    }

    fn busy(&self, id: u64) -> bool {
        self.requests.borrow().contains_key(&id) || self.subscriptions.borrow().contains_key(&id)
    }

    async fn handle(self: Rc<Self>, bytes: &[u8]) {
        let msg: ClientMessage = match serde_json::from_slice(bytes) {
            Ok(m) => m,
            Err(e) => return self.bad_line(bytes, e).await,
        };
        match msg {
            ClientMessage::Hello(_) => {
                tracing::warn!(connection = self.info.id, "ignoring a second hello");
            }
            ClientMessage::Cancel { id } => {
                let req = self.requests.borrow_mut().remove(&id);
                if let Some(h) = req {
                    h.abort();
                    tracing::debug!(connection = self.info.id, id, "cancelled");
                    self.reply(id, Err(ErrorBody::cancelled())).await;
                } else if let Some(h) = self.subscriptions.borrow_mut().remove(&id) {
                    h.abort();
                }
            }
            ClientMessage::Request { id, request } => {
                if self.busy(id) {
                    let e = ErrorBody::bad_message(format!("Request id {id} is already in use on this connection."));
                    return self.reply(id, Err(e)).await;
                }
                self.request(id, request).await;
            }
        }
    }

    /// A line that is not a valid message: answer it when it names a
    /// request id, so the client does not wait forever.
    async fn bad_line(&self, bytes: &[u8], e: serde_json::Error) {
        let v: Option<Value> = serde_json::from_slice(bytes).ok();
        let id = v.as_ref().and_then(|v| v.get("id")).and_then(Value::as_u64);
        let method = v.as_ref().and_then(|v| v.pointer("/request/method")).and_then(Value::as_str);
        tracing::warn!(connection = self.info.id, "bad message: {e}");
        if let Some(id) = id {
            let body = match method {
                Some(m) if !KNOWN_REQUESTS.contains(&m) => ErrorBody::unknown_method(m),
                _ => ErrorBody::bad_message(e.to_string()),
            };
            self.reply(id, Err(body)).await;
        }
    }

    async fn request(self: Rc<Self>, id: u64, request: Request) {
        let server = self.server.clone();
        match request {
            Request::Ping => self.reply(id, Ok(server.pong())).await,
            Request::ShutdownDaemon(p) => self.reply(id, Ok(server.shutdown_reply(p))).await,
            Request::Subscribe(p) => self.subscribe(id, p).await,
            Request::Unsubscribe(p) => {
                let h = self.subscriptions.borrow_mut().remove(&p.subscription);
                let existed = h.map(|h| h.abort()).is_some();
                self.reply(id, Ok(Response::Unsubscribed(Unsubscribed { subscription: p.subscription, existed })))
                    .await;
            }
            _ if server.shutting_down.get() => self.reply(id, Err(ErrorBody::shutting_down())).await,
            request => {
                let me = self.clone();
                let task = server.host.spawn_local(async move {
                    let server = me.server.clone();
                    let _count = InFlight::new(&server.in_flight);
                    let (ptx, mut prx) = mpsc::unbounded_channel::<Progress>();
                    let cx = server.cx.for_request(me.info.clone(), id, Some(ProgressSink::new(ptx)));
                    let work = server.run_engine(&cx, request);
                    tokio::pin!(work);
                    let result = loop {
                        tokio::select! {
                            biased;
                            Some(p) = prx.recv() => me.send(ServerMessage::Progress { id, progress: p }).await,
                            r = &mut work => break r,
                        }
                    };
                    while let Ok(p) = prx.try_recv() {
                        me.send(ServerMessage::Progress { id, progress: p }).await;
                    }
                    // Answer only if nobody cancelled it meanwhile.
                    if me.requests.borrow_mut().remove(&id).is_some() {
                        me.reply(id, result).await;
                    }
                });
                self.requests.borrow_mut().insert(id, task);
            }
        }
    }

    async fn subscribe(self: Rc<Self>, id: u64, p: SubscribeParams) {
        let server = &self.server;
        let (mut stream, start) =
            server.bus.stream(server.since_for(&p), fios_proto::event::EventFilter::from_params(&p));
        let snapshot = p.snapshot.then(|| server.world.snapshot());
        self.reply(
            id,
            Ok(Response::Subscribed(Subscribed {
                subscription: id,
                instance: server.info.instance.clone(),
                last_seq: start.last_seq,
                replayed: start.replayed,
                missed: start.missed,
                snapshot,
            })),
        )
        .await;
        let out = self.out.clone();
        let forwarder = server.host.spawn_local(async move {
            while let Some(env) = stream.next().await {
                let Some(l) = line(&ServerMessage::Event { subscription: id, event: (*env).clone() }) else { continue };
                if out.send(l).await.is_err() {
                    break;
                }
            }
        });
        self.subscriptions.borrow_mut().insert(id, forwarder);
    }
}

/// Serves [`LocalCall`]s from mounts' [`crate::mount::LocalConnection`]s.
async fn local_calls<E: Engine>(server: Rc<Server<E>>, mut rx: mpsc::UnboundedReceiver<LocalCall>) {
    struct Local {
        info: Arc<ConnectionInfo>,
        tasks: Rc<RefCell<HashMap<u64, JoinHandle<()>>>>,
        next: u64,
    }
    let mut conns: HashMap<u64, Local> = HashMap::new();
    loop {
        let call = tokio::select! {
            _ = server.hard.cancelled() => break,
            c = rx.recv() => match c { Some(c) => c, None => break },
        };
        match call {
            LocalCall::Open { client, reply } => {
                if server.shutting_down.get() {
                    let _ = reply.send(Err(ErrorBody::shutting_down()));
                    continue;
                }
                let id = server.connection_id();
                tracing::info!(connection = id, client = %client.name, "in-process connection");
                conns.insert(
                    id,
                    Local {
                        info: Arc::new(ConnectionInfo { id, client }),
                        tasks: Rc::new(RefCell::new(HashMap::new())),
                        next: 0,
                    },
                );
                server.connections.set(server.connections.get() + 1);
                let _ = reply.send(Ok(id));
            }
            LocalCall::Request { connection, request, progress, mut reply } => {
                let Some(c) = conns.get_mut(&connection) else {
                    let _ = reply.send(Err(ErrorBody::disconnected()));
                    continue;
                };
                match request {
                    Request::Ping => {
                        let _ = reply.send(Ok(server.pong()));
                    }
                    Request::ShutdownDaemon(p) => {
                        let _ = reply.send(Ok(server.shutdown_reply(p)));
                    }
                    Request::Subscribe(_) | Request::Unsubscribe(_) => {
                        let _ = reply.send(Err(ErrorBody::bad_message(
                            "In-process connections subscribe with DaemonHandle::subscribe.",
                        )));
                    }
                    _ if server.shutting_down.get() => {
                        let _ = reply.send(Err(ErrorBody::shutting_down()));
                    }
                    request => {
                        c.next += 1;
                        let rid = c.next;
                        let (s, info, tasks) = (server.clone(), c.info.clone(), c.tasks.clone());
                        let task = server.host.spawn_local(async move {
                            let _count = InFlight::new(&s.in_flight);
                            let cx = s.cx.for_request(info, rid, Some(ProgressSink::new(progress)));
                            tokio::select! {
                                r = s.run_engine(&cx, request) => { let _ = reply.send(r); }
                                // The caller dropped its future: cancel.
                                _ = reply.closed() => {}
                            }
                            tasks.borrow_mut().remove(&rid);
                        });
                        c.tasks.borrow_mut().insert(rid, task);
                    }
                }
            }
            LocalCall::Close { connection } => {
                let Some(c) = conns.remove(&connection) else { continue };
                for (_, h) in c.tasks.borrow_mut().drain() {
                    h.abort();
                }
                server.connections.set(server.connections.get().saturating_sub(1));
                let s = server.clone();
                server.host.spawn_local(async move { s.connection_closed(&c.info).await });
            }
        }
    }
    for (_, c) in conns.drain() {
        for (_, h) in c.tasks.borrow_mut().drain() {
            h.abort();
        }
    }
}
