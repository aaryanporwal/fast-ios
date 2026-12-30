//! MCP through the daemon: the tools as requests to `fast-ios daemon`; the
//! lane tools run in this process (crate::lanes) and lease through it.
//!
//! `fast-ios mcp` calls [`serve_stdio`]. When a daemon answers (and
//! `FASTIOS_DAEMON` allows it), every tool the protocol has a request for
//! goes to the daemon over ONE connection held for the server's life, so
//! the leases an agent takes (`lease`, `run`) are bound to that connection
//! and end the moment its MCP server exits, even when it crashes. Without a
//! daemon it serves [`crate::direct::DirectBackend`] instead, exactly as
//! before.
//!
//! # API
//!
//! ```text
//! serve_stdio(device_set: Option<String>) -> Result<()>                 (fast-ios mcp)
//! serve_io(&ClientOptions, device_set, reader, writer) -> Result<()>   (any byte stream)
//! connect(&ClientOptions, device_set) -> Result<Mode>                  (Daemon or Direct)
//! client_options() -> ClientOptions                                     (kind mcp, FASTIOS_DAEMON)
//! DaemonBackend::connected(Client, ClientOptions) -> DaemonBackend<SocketLink>
//! DaemonBackend::over(link: L, direct: DirectBackend) -> DaemonBackend<L>
//! DaemonBackend::with_device_set(Option<String>)   (the server's --set, for resource reads)
//! DaemonBackend::link() -> &L,  DaemonBackend::hub() -> &ResourceHub
//! trait DaemonLink { inherits_device_set(); request(Request, on_progress) }
//! SocketLink::new(Client, ClientOptions), SocketLink::client() -> Result<Client>
//! ```
//!
//! # Which tool goes where
//!
//! | Tool | Daemon request |
//! |---|---|
//! | status | `status` |
//! | slim, off, measure | `slim`, `off`, `measure` (one simulator) |
//! | lease, release, leases | `lease_acquire` (bound to the connection, or to `pid`), `lease_release`, `leases` |
//! | pool | `pool_set` |
//! | heal, repairs | `heal` (each event as progress), `repairs` |
//! | shot, run | `shot`, `run` (its lease bound to the connection) |
//! | profile, catalog, apps, doctor | none: [`DirectBackend`] in this process |
//!
//! The daemon answers each engine request with the object direct mode
//! returns, so `structuredContent` is the same JSON either way. Arguments
//! are checked here first with direct mode's functions (see `params`), so
//! bad arguments fail with the same code and message without a round trip.
//!
//! # Per call
//!
//! - Device set: the call's (`deviceSet`, else `--set`), resolved here like
//!   direct mode does (tilde, relative path, folder created); with none, a
//!   socket link sends this process's set (`FASTIOS_DEVICE_SET`) when it
//!   has one, else the daemon uses its own.
//! - Progress: each daemon progress line goes to `cx.progress`, preceded by
//!   its [`fios_mcp::Phase`] as in direct mode, and to the activity log
//!   resource; heal events arrive as data and become direct mode's lines.
//! - Cancellation: `cx.cancel`, or dropping the call's future, cancels the
//!   daemon request (`cancel` on the wire) and ends the call with
//!   `FiosError::Cancelled`.
//! - The daemon restarting: the connection's leases are gone with it. The
//!   next call reconnects (with [`Backoff`] between failed attempts); while
//!   it cannot, calls fail with `daemon_unavailable` and a next step.

mod params;
#[cfg(test)]
pub(crate) mod tests;

use std::future::Future;
use std::sync::{Arc, Mutex};

use fios_core::FiosError;
use fios_daemon::Client;
use fios_daemon::client::{Backoff, ClientOptions, Connection, NoDaemon, connect_or_direct};
use fios_mcp::args::*;
use fios_mcp::resources::{self, ResourceBody, ResourceChange, ResourceEntry, Screenshot};
use fios_mcp::{Phase, Progress, ResourceBackend, ResourceHub, ServeOptions, ToolBackend, ToolContext, ToolResult};
use fios_proto::handshake::{ClientInfo, ClientKind};
use fios_proto::message::Progress as DaemonProgress;
use fios_proto::request::{LeaseBind, Request, SavingsParams};
use fios_proto::response::Response;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::broadcast;
use tokio::time::Instant;

use crate::direct::{self, DirectBackend};

/// How a [`DaemonBackend`] reaches the daemon: a socket ([`SocketLink`]) or,
/// inside the daemon, an in-process connection
/// ([`crate::mount::LocalLink`]). One link is one daemon connection, and
/// leases bound to it end with it.
pub trait DaemonLink: Send + Sync + 'static {
    /// Whether a call without a device set sends this process's set
    /// (`--set`, `FASTIOS_DEVICE_SET`). True for a separate process, false
    /// inside the daemon, whose own set is the default.
    fn inherits_device_set(&self) -> bool;

    /// Runs one request, handing each progress step to `on_progress`.
    /// Dropping the future cancels the request on the daemon.
    fn request<F>(&self, request: Request, on_progress: F) -> impl Future<Output = Result<Response, FiosError>> + Send
    where
        F: FnMut(DaemonProgress) + Send;
}

/// The daemon over its Unix socket: one [`Client`] for the life of the
/// link, reconnected after the daemon restarts.
pub struct SocketLink {
    opts: ClientOptions,
    state: tokio::sync::Mutex<LinkState>,
}

struct LinkState {
    client: Option<Client>,
    backoff: Backoff,
    retry_at: Option<Instant>,
    last_error: String,
}

impl SocketLink {
    /// A link over a connected client; `opts` are for reconnecting.
    pub fn new(client: Client, opts: ClientOptions) -> Self {
        Self {
            opts,
            state: tokio::sync::Mutex::new(LinkState {
                client: Some(client),
                backoff: Backoff::default(),
                retry_at: None,
                last_error: String::new(),
            }),
        }
    }

    /// The live client, reconnecting when the daemon closed the connection.
    /// Between failed attempts it waits as [`Backoff`] says, failing calls
    /// at once meanwhile.
    pub async fn client(&self) -> Result<Client, FiosError> {
        let mut st = self.state.lock().await;
        if let Some(c) = &st.client {
            if !c.is_closed() {
                return Ok(c.clone());
            }
            tracing::info!("the fast-ios daemon closed the connection; its leases ended with it");
            st.client = None;
        }
        if st.retry_at.is_some_and(|at| Instant::now() < at) {
            return Err(daemon_gone(&st.last_error));
        }
        match Client::connect(&self.opts).await {
            Ok(c) => {
                tracing::info!(connection = c.welcome().connection, "reconnected to the fast-ios daemon");
                st.backoff.reset();
                st.retry_at = None;
                st.client = Some(c.clone());
                Ok(c)
            }
            Err(no) => {
                let wait = st.backoff.next_delay();
                st.retry_at = Some(Instant::now() + wait);
                st.last_error = no.detail.clone();
                Err(daemon_gone(&no.detail))
            }
        }
    }
}

/// A call while the daemon is gone and does not come back.
fn daemon_gone(detail: &str) -> FiosError {
    let detail = if detail.is_empty() { "it does not answer" } else { detail };
    FiosError::with_next_step(
        "daemon_unavailable",
        format!("The fast-ios daemon stopped and has not come back: {detail}"),
        "Start it again with `fast-ios on` (or `fast-ios daemon` in a terminal), or restart the MCP server to work without it.",
    )
}

impl DaemonLink for SocketLink {
    fn inherits_device_set(&self) -> bool {
        true
    }

    async fn request<F>(&self, request: Request, on_progress: F) -> Result<Response, FiosError>
    where
        F: FnMut(DaemonProgress) + Send,
    {
        let client = self.client().await?;
        client.request_with_progress(request, on_progress).await
    }
}

/// The MCP tools through the daemon (see the module docs). Tools without a
/// daemon request run on the [`DirectBackend`] it holds; its resource hub
/// is this backend's too.
pub struct DaemonBackend<L = SocketLink> {
    link: L,
    direct: DirectBackend,
    /// The server's device set (`fast-ios mcp --set`), for resource reads.
    device_set: Option<String>,
    /// A client that exits right after the call (the CLI): leases bind to
    /// the calling agent process instead of this connection.
    one_shot: bool,
}

impl DaemonBackend<SocketLink> {
    /// Over a connected socket client; `opts` are for reconnecting.
    pub fn connected(client: Client, opts: ClientOptions) -> Self {
        Self::over(SocketLink::new(client, opts), DirectBackend::new())
    }
}

impl<L: DaemonLink> DaemonBackend<L> {
    /// Over any link. `direct` serves the tools the daemon has no request
    /// for; clones of one `DirectBackend` share their resource hub.
    pub fn over(link: L, direct: DirectBackend) -> Self {
        Self { link, direct, device_set: None, one_shot: false }
    }

    /// The device set resource reads use (tool calls use their context's).
    pub fn with_device_set(mut self, set: Option<String>) -> Self {
        let set = set.filter(|s| !s.is_empty());
        self.direct = self.direct.with_device_set(set.clone());
        self.device_set = set;
        self
    }

    /// For one-shot clients such as `fast-ios lease`: a lease that would
    /// bind to the connection binds to the first ancestor that is not a
    /// shell (direct mode's owner), so it outlives this process.
    pub fn one_shot(mut self) -> Self {
        self.one_shot = true;
        self
    }

    pub fn link(&self) -> &L {
        &self.link
    }

    /// The in-memory resources: activity log and last screenshot.
    pub fn hub(&self) -> &ResourceHub {
        self.direct.hub()
    }

    fn device_set(&self, cx: &ToolContext) -> Result<Option<String>, FiosError> {
        match cx.device_set.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => Ok(Some(fios_sim::simctl::resolve_device_set(s)?)),
            None if self.link.inherits_device_set() => Ok(fios_sim::simctl::device_set()),
            None => Ok(None),
        }
    }

    /// Sends `request`, forwarding progress, and returns the tool's JSON
    /// from a response of kind `expect`.
    async fn call(&self, cx: &ToolContext, mut request: Request, expect: &'static str) -> ToolResult<Value> {
        if self.one_shot {
            let bind = match &mut request {
                Request::LeaseAcquire(p) => Some(&mut p.bind),
                Request::Run(p) => Some(&mut p.bind),
                _ => None,
            };
            if let Some(bind) = bind.filter(|b| matches!(b, LeaseBind::Connection)) {
                *bind = match fios_host::process::owner_ancestor() {
                    Some(owner) => LeaseBind::Process { pid: owner.pid, start_time: Some(owner.start_time) },
                    None => LeaseBind::Ttl,
                };
            }
        }
        // The daemon can't see this process's session; name it here.
        let owner = match &mut request {
            Request::LeaseAcquire(p) => Some(&mut p.owner),
            Request::Run(p) => Some(&mut p.owner),
            _ => None,
        };
        if let Some(owner) = owner.filter(|o| o.is_none()) {
            *owner = fios_lease::session::label();
        }
        let reporter = Reporter::new(cx.progress.clone(), self.hub().clone());
        let method = request.method();
        let sent = self.link.request(request, |p| reporter.daemon(p));
        let response = tokio::select! {
            biased;
            () = cx.cancel.cancelled() => return Err(FiosError::Cancelled),
            r = sent => r?,
        };
        tool_output(method, expect, response)
    }
}

/// The tool's JSON in a daemon response: the command's `--json` object.
fn tool_output(method: &str, expect: &str, response: Response) -> ToolResult<Value> {
    if response.method() != expect {
        return Err(FiosError::internal(format!("The daemon answered {method} with {}.", response.method())));
    }
    match response {
        Response::Status(o)
        | Response::Slim(o)
        | Response::Off(o)
        | Response::Measure(o)
        | Response::Heal(o)
        | Response::Repairs(o)
        | Response::Shot(o)
        | Response::Run(o) => Ok(o.into_value()),
        Response::LeaseAcquired(g) => Ok(g.output.into_value()),
        Response::LeaseReleased(r) => Ok(r.output.into_value()),
        Response::Leases(l) => l.output.map(|o| o.into_value()).ok_or_else(|| no_output(method)),
        Response::Pool(p) => p.output.map(|o| o.into_value()).ok_or_else(|| no_output(method)),
        other => Err(FiosError::internal(format!("The daemon answered {method} with {}.", other.method()))),
    }
}

fn no_output(method: &str) -> FiosError {
    FiosError::internal(format!("The daemon answered {method} without the command's output."))
}

/// Daemon progress to the caller's progress and the activity log, as
/// direct mode reports engine lines.
struct Reporter {
    progress: Progress,
    hub: ResourceHub,
    phase: Mutex<Option<Phase>>,
}

impl Reporter {
    fn new(progress: Progress, hub: ResourceHub) -> Self {
        Self { progress, hub, phase: Mutex::new(None) }
    }

    fn daemon(&self, p: DaemonProgress) {
        if let Some(data) = p.data {
            // A heal event: the line direct mode reports for it.
            if let Ok(event) = serde_json::from_value::<fios_ops::heal_store::HealEvent>(data.clone()) {
                let line = fios_ops::healer::event_line(&event);
                self.progress.step(line.clone());
                self.hub.log(line);
                return;
            }
            if p.message.is_none() {
                let line = fios_core::json::to_string(&data).unwrap_or_default();
                self.progress.step(line.clone());
                self.hub.log(line);
                return;
            }
        }
        if let Some(line) = p.message {
            self.line(&line);
        }
    }

    fn line(&self, line: &str) {
        if line.is_empty() {
            return;
        }
        if let Some(p) = direct::phase_of(line) {
            let changed = {
                let mut last = self.phase.lock().unwrap_or_else(|e| e.into_inner());
                let changed = *last != Some(p);
                *last = Some(p);
                changed
            };
            if changed {
                self.progress.phase(p);
            }
        }
        self.progress.step(line);
        self.hub.log(line);
    }
}

impl<L: DaemonLink> ToolBackend for DaemonBackend<L> {
    type Status = Value;
    type Profile = <DirectBackend as ToolBackend>::Profile;
    type Slim = Value;
    type Off = Value;
    type Measure = Value;
    type Catalog = <DirectBackend as ToolBackend>::Catalog;
    type Lease = Value;
    type Release = Value;
    type Leases = Value;
    type Fold = <DirectBackend as ToolBackend>::Fold;
    type Heal = Value;
    type Repairs = Value;
    type Shot = Value;
    type Run = Value;
    type Apps = <DirectBackend as ToolBackend>::Apps;
    type Pool = Value;
    type Doctor = <DirectBackend as ToolBackend>::Doctor;

    async fn status(&self, _args: StatusArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        let out = self.call(&cx, params::status(set), "status").await?;
        self.hub().set_simulators(out.clone());
        Ok(out)
    }

    async fn profile(&self, args: ProfileArgs, cx: ToolContext) -> ToolResult<Self::Profile> {
        self.direct.profile(args, cx).await
    }

    async fn slim(&self, args: SlimArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::slim(args, set), "slim").await
    }

    async fn off(&self, args: OffArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::off(args, set), "off").await
    }

    async fn measure(&self, args: MeasureArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::measure(args, set), "measure").await
    }

    async fn catalog(&self, args: CatalogArgs, cx: ToolContext) -> ToolResult<Self::Catalog> {
        self.direct.catalog(args, cx).await
    }

    async fn lease(&self, args: LeaseArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::lease(args, set)?, "lease_acquired").await
    }

    async fn release(&self, args: ReleaseArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::release(args, set), "lease_released").await
    }

    async fn leases(&self, _args: LeasesArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::leases(set), "leases").await
    }

    /// In this process: the daemon keeps nothing about folds.
    async fn fold(&self, args: FoldArgs, cx: ToolContext) -> ToolResult<Self::Fold> {
        let set = self.device_set(&cx)?;
        self.direct.fold(args, cx.with_device_set(set)).await
    }

    async fn heal(&self, args: HealArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::heal(args, set)?, "heal").await
    }

    async fn repairs(&self, args: RepairsArgs, cx: ToolContext) -> ToolResult<Value> {
        self.call(&cx, params::repairs(args), "repairs").await
    }

    async fn shot(&self, args: ShotArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        let out = self.call(&cx, params::shot(args, set)?, "shot").await?;
        let png = out.get("screenshot").and_then(Value::as_str).and_then(|p| std::fs::read(p).ok());
        self.hub().set_screenshot(Screenshot { result: out.clone(), png });
        Ok(out)
    }

    async fn run(&self, args: RunArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::run(args, set)?, "run").await
    }

    async fn apps(&self, args: AppsArgs, cx: ToolContext) -> ToolResult<Self::Apps> {
        self.direct.apps(args, cx).await
    }

    async fn pool(&self, args: PoolArgs, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        self.call(&cx, params::pool(args, set)?, "pool").await
    }

    async fn doctor(&self, args: DoctorArgs, cx: ToolContext) -> ToolResult<Self::Doctor> {
        self.direct.doctor(args, cx).await
    }

    async fn lane(&self, call: LaneCall, cx: ToolContext) -> ToolResult<Value> {
        crate::lanes::call(self, call, cx).await
    }

    /// The daemon's own figure (`summary` of its `savings` request), so a
    /// result says what the daemon sees. A daemon without it: no field.
    async fn savings(&self, cx: ToolContext) -> ToolResult<Value> {
        let set = self.device_set(&cx)?;
        let request = Request::Savings(SavingsParams { device_set: set, quick: true });
        let out = self.call(&cx, request, "savings").await?;
        Ok(out.get("summary").cloned().unwrap_or(Value::Null))
    }
}

impl<L: DaemonLink> ResourceBackend for DaemonBackend<L> {
    async fn list_resources(&self) -> Result<Vec<ResourceEntry>, FiosError> {
        self.hub().list_resources().await
    }

    async fn read_resource(&self, uri: &str) -> Result<Vec<ResourceBody>, FiosError> {
        if uri == resources::SIMULATORS_URI {
            let cx = ToolContext::new().with_device_set(self.device_set.clone());
            if let Ok(out) = self.status(StatusArgs::default(), cx).await {
                return Ok(vec![ResourceBody::Json(out)]);
            }
        }
        self.hub().read_resource(uri).await
    }

    fn watch(&self) -> broadcast::Receiver<ResourceChange> {
        self.hub().watch()
    }
}

/// The options `fast-ios mcp` connects with: this binary's version,
/// `kind: mcp`, this process (a lease bound to the connection falls back to
/// its lifetime after a daemon restart), and `FASTIOS_DAEMON`.
pub fn client_options() -> ClientOptions {
    let mut client = ClientInfo::new("fast-ios", fios_proto::BINARY_VERSION, ClientKind::Mcp);
    client.process = Some(fios_host::process::current());
    ClientOptions::new(client)
}

/// What `fast-ios mcp` serves.
pub enum Mode {
    /// Through the daemon, over one connection.
    Daemon(Arc<DaemonBackend>),
    /// In this process, and why.
    Direct(Arc<DirectBackend>, NoDaemon),
}

impl std::fmt::Debug for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Daemon(_) => f.write_str("Daemon"),
            Self::Direct(_, no) => f.debug_tuple("Direct").field(no).finish(),
        }
    }
}

/// Connects to the daemon when `opts.policy` allows and it answers;
/// otherwise direct mode. Errors only under `FASTIOS_DAEMON=require`.
pub async fn connect(opts: &ClientOptions, device_set: Option<String>) -> Result<Mode, FiosError> {
    Ok(match connect_or_direct(opts).await? {
        Connection::Daemon(client) => {
            tracing::info!(connection = client.welcome().connection, "MCP through the fast-ios daemon");
            Mode::Daemon(Arc::new(DaemonBackend::connected(client, opts.clone()).with_device_set(device_set)))
        }
        Connection::Direct(no) => {
            tracing::info!(reason = ?no.reason, "MCP in direct mode: {}", no.detail);
            Mode::Direct(Arc::new(DirectBackend::new().with_device_set(device_set)), no)
        }
    })
}

/// `fast-ios mcp`: MCP over stdin and stdout until stdin closes, through
/// the daemon when one answers, else in this process. `device_set` is
/// `--set`.
pub async fn serve_stdio(device_set: Option<String>) -> Result<(), FiosError> {
    let options = ServeOptions { device_set: device_set.clone() };
    match connect(&client_options(), device_set).await? {
        Mode::Daemon(backend) => fios_mcp::serve_stdio(backend, options).await,
        Mode::Direct(backend, _) => fios_mcp::serve_stdio(backend, options).await,
    }
}

/// [`serve_stdio`] over any byte stream, with explicit client options.
pub async fn serve_io<R, W>(
    opts: &ClientOptions,
    device_set: Option<String>,
    reader: R,
    writer: W,
) -> Result<(), FiosError>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let options = ServeOptions { device_set: device_set.clone() };
    match connect(opts, device_set).await? {
        Mode::Daemon(backend) => fios_mcp::serve_io(backend, options, reader, writer).await,
        Mode::Direct(backend, _) => fios_mcp::serve_io(backend, options, reader, writer).await,
    }
}
