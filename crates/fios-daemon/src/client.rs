//! Talking to the daemon: connect, handshake, requests, subscriptions, and
//! the decision to work without it.
//!
//! # Direct mode
//!
//! The daemon is an optimisation, never a requirement. [`connect_or_direct`]
//! tries the socket with a short timeout and returns
//! [`Connection::Direct`] when there is no daemon (not installed, not
//! running, an incompatible protocol, `FASTIOS_DAEMON=off`); the caller then
//! does the work in-process exactly as before. Only `FASTIOS_DAEMON=require`
//! turns a missing daemon into an error.
//!
//! # Threads
//!
//! [`Client`] is `Send + Sync`: a reader task and a writer task (spawned with
//! `tokio::spawn`) own the socket halves, and requests are matched to
//! answers by id. Dropping a request's future sends `cancel`, so Ctrl-C in
//! the CLI or an MCP `notifications/cancelled` stops the daemon-side work.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fios_core::{FiosError, Result};
use fios_proto::error::ErrorBody;
use fios_proto::event::EventEnvelope;
use fios_proto::frame::{self, FrameReader};
use fios_proto::handshake::{ClientInfo, ClientKind, Hello, Welcome};
use fios_proto::message::{ClientMessage, Progress, Reply, ServerMessage};
use fios_proto::request::*;
use fios_proto::response::*;
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Whether to use the daemon (`FASTIOS_DAEMON`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DaemonPolicy {
    /// Use it when it answers; otherwise work directly. The default.
    #[default]
    Auto,
    /// Never use it (`off`, `0`, `false`, `no`, `direct`).
    Off,
    /// Fail when it does not answer (`require`, `on`, `1`, `true`, `yes`).
    Require,
}

impl DaemonPolicy {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Self::Auto),
            "off" | "0" | "false" | "no" | "direct" => Some(Self::Off),
            "require" | "required" | "on" | "1" | "true" | "yes" => Some(Self::Require),
            _ => None,
        }
    }

    /// From `FASTIOS_DAEMON`; unknown values mean `Auto`.
    pub fn from_environment() -> Self {
        std::env::var("FASTIOS_DAEMON").ok().and_then(|v| Self::parse(&v)).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct ClientOptions {
    pub socket: PathBuf,
    /// How long to wait for the socket to accept. Short: a missing daemon
    /// must not slow the CLI down.
    pub connect_timeout: Duration,
    /// How long to wait for the welcome after connecting.
    pub handshake_timeout: Duration,
    pub client: ClientInfo,
    pub policy: DaemonPolicy,
}

impl ClientOptions {
    pub fn new(client: ClientInfo) -> Self {
        Self {
            socket: fios_host::paths::daemon_socket(),
            connect_timeout: Duration::from_millis(250),
            handshake_timeout: Duration::from_secs(2),
            client,
            policy: DaemonPolicy::from_environment(),
        }
    }

    /// The CLI's options: this binary's version, `kind: cli`, and the
    /// process the CLI runs in (leases fall back to it after a daemon
    /// restart).
    pub fn cli() -> Self {
        let mut client = ClientInfo::new("fast-ios", fios_proto::BINARY_VERSION, ClientKind::Cli);
        client.process = Some(fios_host::process::current());
        Self::new(client)
    }

    pub fn at(mut self, socket: impl Into<PathBuf>) -> Self {
        self.socket = socket.into();
        self
    }

    pub fn policy(mut self, policy: DaemonPolicy) -> Self {
        self.policy = policy;
        self
    }
}

/// Why the caller works without the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoDaemonReason {
    /// `FASTIOS_DAEMON=off`.
    Disabled,
    /// No socket file.
    NotInstalled,
    /// The socket exists but nothing accepts (a crashed daemon).
    NotRunning,
    /// It did not accept or welcome in time (busy or hung).
    Timeout,
    /// It speaks a protocol this client does not.
    Incompatible,
    /// Anything else (permissions, a broken handshake).
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoDaemon {
    pub reason: NoDaemonReason,
    pub detail: String,
}

impl NoDaemon {
    fn new(reason: NoDaemonReason, detail: impl Into<String>) -> Self {
        Self { reason, detail: detail.into() }
    }

    /// The error `FASTIOS_DAEMON=require` reports.
    pub fn into_error(self) -> FiosError {
        FiosError::with_next_step(
            "daemon_unavailable",
            format!("The fast-ios daemon is not available: {}", self.detail),
            "Start it with `fast-ios daemon install`, or unset FASTIOS_DAEMON to work without it.",
        )
    }
}

/// The outcome of [`connect_or_direct`].
pub enum Connection {
    Daemon(Client),
    Direct(NoDaemon),
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Daemon(c) => f.debug_tuple("Daemon").field(&c.welcome().connection).finish(),
            Self::Direct(n) => f.debug_tuple("Direct").field(n).finish(),
        }
    }
}

/// Connects when the policy allows and the daemon answers; otherwise says
/// why not. Errors only under `DaemonPolicy::Require`.
pub async fn connect_or_direct(opts: &ClientOptions) -> Result<Connection> {
    if opts.policy == DaemonPolicy::Off {
        return Ok(Connection::Direct(NoDaemon::new(NoDaemonReason::Disabled, "FASTIOS_DAEMON=off")));
    }
    match Client::connect(opts).await {
        Ok(c) => Ok(Connection::Daemon(c)),
        Err(no) if opts.policy == DaemonPolicy::Require => Err(no.into_error()),
        Err(no) => {
            tracing::debug!(reason = ?no.reason, "working without the daemon: {}", no.detail);
            Ok(Connection::Direct(no))
        }
    }
}

enum Pending {
    Request {
        progress: Option<mpsc::UnboundedSender<Progress>>,
        reply: oneshot::Sender<Reply>,
    },
    /// The reply goes to `reply` (once); events go to `events` until the
    /// subscription is cancelled.
    Subscription {
        reply: Option<oneshot::Sender<Reply>>,
        events: mpsc::UnboundedSender<EventEnvelope>,
    },
}

#[derive(Default)]
struct Routes {
    pending: HashMap<u64, Pending>,
    closed: bool,
}

struct Inner {
    out: mpsc::UnboundedSender<String>,
    routes: Mutex<Routes>,
    next_id: AtomicU64,
    welcome: Welcome,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Inner {
    fn routes(&self) -> std::sync::MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn send(&self, msg: &ClientMessage) -> Result<()> {
        let l = frame::encode(msg)?;
        self.out.send(l).map_err(|_| ErrorBody::disconnected().into_error())
    }

    fn cancel(&self, id: u64) {
        let removed = self.routes().pending.remove(&id).is_some();
        if removed {
            let _ = self.send(&ClientMessage::Cancel { id });
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        for t in self.tasks.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            t.abort();
        }
    }
}

/// A connection to the daemon. Cheap to clone; `Send + Sync`.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    /// Connects and shakes hands.
    pub async fn connect(opts: &ClientOptions) -> std::result::Result<Self, NoDaemon> {
        use NoDaemonReason as R;
        let stream = match tokio::time::timeout(opts.connect_timeout, UnixStream::connect(&opts.socket)).await {
            Err(_) => return Err(NoDaemon::new(R::Timeout, "the daemon did not accept the connection in time")),
            Ok(Err(e)) => {
                let reason = match e.kind() {
                    std::io::ErrorKind::NotFound => R::NotInstalled,
                    std::io::ErrorKind::ConnectionRefused => R::NotRunning,
                    _ => R::Failed,
                };
                return Err(NoDaemon::new(reason, format!("{}: {e}", opts.socket.display())));
            }
            Ok(Ok(s)) => s,
        };
        let (rd, mut wr) = stream.into_split();
        let mut reader = FrameReader::new(BufReader::new(rd));
        let hello = ClientMessage::Hello(Hello::new(opts.client.clone()));
        let handshake = async {
            frame::write_frame(&mut wr, &hello).await?;
            reader.next::<ServerMessage>().await
        };
        let welcome = match tokio::time::timeout(opts.handshake_timeout, handshake).await {
            Err(_) => return Err(NoDaemon::new(R::Timeout, "the daemon did not answer the handshake in time")),
            Ok(Err(e)) => return Err(NoDaemon::new(R::Failed, format!("handshake failed: {e}"))),
            Ok(Ok(None)) => return Err(NoDaemon::new(R::Failed, "the daemon closed the connection")),
            Ok(Ok(Some(ServerMessage::Welcome(w)))) => w,
            Ok(Ok(Some(ServerMessage::Rejected { error }))) => {
                let reason =
                    if error.code == fios_proto::error::codes::PROTOCOL_MISMATCH { R::Incompatible } else { R::Failed };
                return Err(NoDaemon::new(reason, error.message));
            }
            Ok(Ok(Some(other))) => {
                return Err(NoDaemon::new(R::Failed, format!("unexpected first message: {other:?}")));
            }
        };
        if let Some(skew) = welcome.version_skew(&opts.client.version) {
            tracing::debug!(daemon = %skew.daemon, client = %skew.client, "the daemon runs another release");
        }

        let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
        let inner = Arc::new(Inner {
            out,
            routes: Mutex::new(Routes::default()),
            next_id: AtomicU64::new(1),
            welcome,
            tasks: Mutex::new(Vec::new()),
        });
        let writer = tokio::spawn(async move {
            while let Some(l) = out_rx.recv().await {
                if frame::write_line(&mut wr, &l).await.is_err() {
                    break;
                }
            }
        });
        let weak = Arc::downgrade(&inner);
        let reader = tokio::spawn(async move {
            loop {
                let msg = match reader.next::<ServerMessage>().await {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(e) => {
                        tracing::debug!("daemon connection: {e}");
                        break;
                    }
                };
                let Some(inner) = weak.upgrade() else { break };
                route(&inner, msg);
            }
            if let Some(inner) = weak.upgrade() {
                let mut routes = inner.routes();
                routes.closed = true;
                for (_, p) in routes.pending.drain() {
                    match p {
                        Pending::Request { reply, .. } | Pending::Subscription { reply: Some(reply), .. } => {
                            let _ = reply.send(Reply::Error(ErrorBody::disconnected()));
                        }
                        // Dropping the sender ends the subscription's stream.
                        Pending::Subscription { reply: None, .. } => {}
                    }
                }
            }
        });
        inner.tasks.lock().unwrap_or_else(|e| e.into_inner()).extend([writer, reader]);
        Ok(Self { inner })
    }

    pub fn welcome(&self) -> &Welcome {
        &self.inner.welcome
    }

    /// True once the daemon closed the connection.
    pub fn is_closed(&self) -> bool {
        self.inner.routes().closed
    }

    fn next_id(&self) -> u64 {
        self.inner.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Runs a request. Dropping the future cancels it on the daemon.
    pub async fn request(&self, request: Request) -> Result<Response> {
        self.request_with_progress(request, |_| {}).await
    }

    /// Runs a request, handing each progress step to `on_progress`.
    pub async fn request_with_progress(
        &self,
        request: Request,
        mut on_progress: impl FnMut(Progress),
    ) -> Result<Response> {
        let id = self.next_id();
        let (reply, mut reply_rx) = oneshot::channel();
        let (ptx, mut prx) = mpsc::unbounded_channel();
        {
            let mut routes = self.inner.routes();
            if routes.closed {
                return Err(ErrorBody::disconnected().into_error());
            }
            routes.pending.insert(id, Pending::Request { progress: Some(ptx), reply });
        }
        let guard = CancelOnDrop { inner: &self.inner, id, armed: true };
        self.inner.send(&ClientMessage::Request { id, request })?;
        let reply = loop {
            tokio::select! {
                biased;
                Some(p) = prx.recv() => on_progress(p),
                r = &mut reply_rx => break r,
            }
        };
        while let Ok(p) = prx.try_recv() {
            on_progress(p);
        }
        let mut guard = guard;
        guard.armed = false;
        let reply = reply.map_err(|_| ErrorBody::disconnected().into_error())?;
        reply.into_result().map_err(ErrorBody::into_error)
    }

    pub async fn ping(&self) -> Result<Pong> {
        match self.request(Request::Ping).await? {
            Response::Pong(p) => Ok(p),
            other => Err(unexpected("ping", &other)),
        }
    }

    /// The engine's `status --json` object, answered from the world model.
    pub async fn status(&self, params: StatusParams) -> Result<Output> {
        match self.request(Request::Status(params)).await? {
            Response::Status(o) => Ok(o),
            other => Err(unexpected("status", &other)),
        }
    }

    pub async fn lease_acquire(&self, params: LeaseAcquireParams) -> Result<LeaseGrant> {
        match self.request(Request::LeaseAcquire(params)).await? {
            Response::LeaseAcquired(g) => Ok(g),
            other => Err(unexpected("lease_acquire", &other)),
        }
    }

    pub async fn lease_release(&self, params: LeaseReleaseParams) -> Result<LeaseReleaseOutcome> {
        match self.request(Request::LeaseRelease(params)).await? {
            Response::LeaseReleased(r) => Ok(r),
            other => Err(unexpected("lease_release", &other)),
        }
    }

    pub async fn leases(&self, params: DeviceSetParams) -> Result<LeaseList> {
        match self.request(Request::Leases(params)).await? {
            Response::Leases(l) => Ok(l),
            other => Err(unexpected("leases", &other)),
        }
    }

    pub async fn shutdown_daemon(&self, params: ShutdownDaemonParams) -> Result<ShuttingDown> {
        match self.request(Request::ShutdownDaemon(params)).await? {
            Response::ShuttingDown(s) => Ok(s),
            other => Err(unexpected("shutdown_daemon", &other)),
        }
    }

    /// Subscribes to events. Dropping the [`Subscription`] ends it.
    pub async fn subscribe(&self, params: SubscribeParams) -> Result<Subscription> {
        let id = self.next_id();
        let (reply, reply_rx) = oneshot::channel();
        let (events, events_rx) = mpsc::unbounded_channel();
        {
            let mut routes = self.inner.routes();
            if routes.closed {
                return Err(ErrorBody::disconnected().into_error());
            }
            routes.pending.insert(id, Pending::Subscription { reply: Some(reply), events });
        }
        let mut guard = CancelOnDrop { inner: &self.inner, id, armed: true };
        self.inner.send(&ClientMessage::Request { id, request: Request::Subscribe(params) })?;
        let reply = reply_rx.await.map_err(|_| ErrorBody::disconnected().into_error())?;
        match reply.into_result().map_err(ErrorBody::into_error) {
            Ok(Response::Subscribed(info)) => {
                guard.armed = false;
                Ok(Subscription { info, events: events_rx, inner: self.inner.clone(), id })
            }
            Ok(other) => Err(unexpected("subscribe", &other)),
            Err(e) => {
                guard.armed = false;
                self.inner.routes().pending.remove(&id);
                Err(e)
            }
        }
    }
}

fn unexpected(method: &str, got: &Response) -> FiosError {
    FiosError::internal(format!("The daemon answered {method} with {}.", got.method()))
}

struct CancelOnDrop<'a> {
    inner: &'a Arc<Inner>,
    id: u64,
    armed: bool,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.inner.cancel(self.id);
        }
    }
}

fn route(inner: &Inner, msg: ServerMessage) {
    let mut routes = inner.routes();
    match msg {
        ServerMessage::Response { id, reply } => match routes.pending.remove(&id) {
            Some(Pending::Request { reply: tx, .. }) => {
                let _ = tx.send(reply);
            }
            Some(Pending::Subscription { reply: tx, events }) => {
                if let Some(tx) = tx {
                    let _ = tx.send(reply);
                }
                routes.pending.insert(id, Pending::Subscription { reply: None, events });
            }
            None => {}
        },
        ServerMessage::Progress { id, progress } => {
            if let Some(Pending::Request { progress: Some(tx), .. }) = routes.pending.get(&id) {
                let _ = tx.send(progress);
            }
        }
        ServerMessage::Event { subscription, event } => {
            if let Some(Pending::Subscription { events, .. }) = routes.pending.get(&subscription) {
                let _ = events.send(event);
            }
        }
        ServerMessage::Welcome(_) | ServerMessage::Rejected { .. } => {}
    }
}

/// A live subscription. Dropping it ends it on the daemon.
pub struct Subscription {
    pub info: Subscribed,
    events: mpsc::UnboundedReceiver<EventEnvelope>,
    inner: Arc<Inner>,
    id: u64,
}

impl Subscription {
    /// The next event; None when the connection closed.
    pub async fn next(&mut self) -> Option<EventEnvelope> {
        self.events.recv().await
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.inner.cancel(self.id);
    }
}

/// Exponential backoff between reconnects: 100 ms doubling to 5 s.
#[derive(Debug, Clone, PartialEq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
    pub factor: u32,
    current: Option<Duration>,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(Duration::from_millis(100), Duration::from_secs(5))
    }
}

impl Backoff {
    pub fn new(initial: Duration, max: Duration) -> Self {
        Self { initial, max, factor: 2, current: None }
    }

    /// The next wait.
    pub fn next_delay(&mut self) -> Duration {
        let next = match self.current {
            None => self.initial,
            Some(d) => (d * self.factor).min(self.max),
        };
        self.current = Some(next);
        next
    }

    /// The wait chosen last; None right after a success.
    pub fn current(&self) -> Option<Duration> {
        self.current
    }

    /// After a success: start from `initial` again.
    pub fn reset(&mut self) {
        self.current = None;
    }
}

/// What a [`Subscriber`] yields.
#[derive(Debug, Clone, PartialEq)]
pub enum SubscriberItem {
    /// (Re)connected and subscribed. `info.missed` is `Some` when events
    /// were lost while away: resynchronise from `info.snapshot` (asked for
    /// with `SubscribeParams::snapshot`) or a `status` request.
    Connected(Subscribed),
    Event(EventEnvelope),
    /// The connection is gone or could not be made; the next call waits
    /// `retry_in` and tries again.
    Disconnected {
        detail: String,
        retry_in: Duration,
    },
}

/// A subscription that survives daemon restarts: it reconnects with
/// backoff and resumes from the last event it saw (`sinceSeq` plus the
/// daemon instance), so a menu bar or `fast-ios events --json` keeps going.
pub struct Subscriber {
    opts: ClientOptions,
    params: SubscribeParams,
    backoff: Backoff,
    current: Option<(Client, Subscription)>,
    resume: Option<(String, u64)>,
}

impl Subscriber {
    pub fn new(opts: ClientOptions, params: SubscribeParams) -> Self {
        Self { opts, params, backoff: Backoff::default(), current: None, resume: None }
    }

    pub fn with_backoff(mut self, backoff: Backoff) -> Self {
        self.backoff = backoff;
        self
    }

    /// The next item. Never ends: drop the subscriber to stop.
    pub async fn next(&mut self) -> SubscriberItem {
        if let Some((_, sub)) = self.current.as_mut() {
            return match sub.next().await {
                Some(env) => {
                    if env.seq > 0
                        && let Some((_, seq)) = self.resume.as_mut()
                    {
                        *seq = env.seq;
                    }
                    SubscriberItem::Event(env)
                }
                None => {
                    self.current = None;
                    let retry_in = self.backoff.next_delay();
                    SubscriberItem::Disconnected { detail: "the daemon closed the connection".into(), retry_in }
                }
            };
        }
        if let Some(wait) = self.backoff.current() {
            tokio::time::sleep(wait).await;
        }
        let mut params = self.params.clone();
        if let Some((instance, seq)) = &self.resume {
            params.instance = Some(instance.clone());
            params.since_seq = Some(*seq);
        }
        let attempt = async {
            let client = Client::connect(&self.opts).await.map_err(|n| n.detail)?;
            let sub = client.subscribe(params).await.map_err(|e| e.to_string())?;
            Ok::<_, String>((client, sub))
        };
        match attempt.await {
            Ok((client, sub)) => {
                self.backoff.reset();
                let info = sub.info.clone();
                self.resume = Some((info.instance.clone(), info.last_seq));
                self.current = Some((client, sub));
                SubscriberItem::Connected(info)
            }
            Err(detail) => {
                let retry_in = self.backoff.next_delay();
                SubscriberItem::Disconnected { detail, retry_in }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_parses() {
        assert_eq!(DaemonPolicy::parse("off"), Some(DaemonPolicy::Off));
        assert_eq!(DaemonPolicy::parse(" Require "), Some(DaemonPolicy::Require));
        assert_eq!(DaemonPolicy::parse(""), Some(DaemonPolicy::Auto));
        assert_eq!(DaemonPolicy::parse("maybe"), None);
    }

    #[test]
    fn backoff_doubles_to_the_cap_and_resets() {
        let mut b = Backoff::new(Duration::from_millis(100), Duration::from_millis(500));
        let d: Vec<u64> = (0..5).map(|_| b.next_delay().as_millis() as u64).collect();
        assert_eq!(d, vec![100, 200, 400, 500, 500]);
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_millis(100));
    }

    fn opts(socket: PathBuf, policy: DaemonPolicy) -> ClientOptions {
        ClientOptions::new(ClientInfo::new("test", "0", ClientKind::Test)).at(socket).policy(policy)
    }

    #[tokio::test]
    async fn no_daemon_means_direct_mode() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("none.sock");
        match connect_or_direct(&opts(sock.clone(), DaemonPolicy::Auto)).await.unwrap() {
            Connection::Direct(n) => assert_eq!(n.reason, NoDaemonReason::NotInstalled),
            other => panic!("{other:?}"),
        }
        match connect_or_direct(&opts(sock.clone(), DaemonPolicy::Off)).await.unwrap() {
            Connection::Direct(n) => assert_eq!(n.reason, NoDaemonReason::Disabled),
            other => panic!("{other:?}"),
        }
        let err = connect_or_direct(&opts(sock.clone(), DaemonPolicy::Require)).await.unwrap_err();
        assert_eq!(err.code(), "daemon_unavailable");
        // A socket file nobody listens on: a crashed daemon.
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        match connect_or_direct(&opts(sock, DaemonPolicy::Auto)).await.unwrap() {
            Connection::Direct(n) => assert_eq!(n.reason, NoDaemonReason::NotRunning),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_silent_listener_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("silent.sock");
        let _listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let mut o = opts(sock, DaemonPolicy::Auto);
        o.handshake_timeout = Duration::from_millis(50);
        match connect_or_direct(&o).await.unwrap() {
            Connection::Direct(n) => assert_eq!(n.reason, NoDaemonReason::Timeout),
            other => panic!("{other:?}"),
        }
    }
}
