//! Mounting other servers inside the daemon: the hook for MCP over
//! Streamable HTTP (fios-mcp).
//!
//! A mount gets a [`DaemonHandle`], which is `Send + Sync + Clone`, so an
//! HTTP stack running on `tokio::spawn` can use it from any task. Through it
//! a mount opens [`LocalConnection`]s, which are daemon connections without
//! a socket: requests run on the daemon's own thread with the same engine,
//! cancellation and progress as socket requests, and leases bound to the
//! connection (`LeaseBind::Connection`) end when the connection is dropped,
//! exactly as when a socket closes. One MCP session maps to one
//! `LocalConnection`.
//!
//! ```ignore
//! struct McpHttp { port: u16 }
//!
//! impl HttpMount for McpHttp {
//!     fn name(&self) -> &str { "mcp-http" }
//!     fn capability(&self) -> Option<&str> { Some(fios_proto::handshake::capability::MCP_HTTP) }
//!     fn serve(&self, daemon: DaemonHandle, stop: CancellationToken) -> BoxFuture<'static, Result<()>> {
//!         Box::pin(async move {
//!             // bind 127.0.0.1:port; per MCP session:
//!             let conn = daemon.connect(ClientInfo::new("mcp", "1", ClientKind::Mcp)).await?;
//!             let reply = conn.request(Request::Status(Default::default())).await?;
//!             // …until stop.cancelled()
//!             Ok(())
//!         })
//!     }
//! }
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fios_core::{Date, FiosError, Result};
use fios_proto::error::ErrorBody;
use fios_proto::event::EventFilter;
use fios_proto::handshake::ClientInfo;
use fios_proto::message::Progress;
use fios_proto::request::{Request, SubscribeParams};
use fios_proto::response::Response;
use fios_proto::view::WorldSnapshot;
use futures::future::BoxFuture;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::bus::{EventBus, EventStream, StreamStart};
use crate::world::WorldHandle;

/// A server started with the daemon and stopped with it.
pub trait HttpMount: Send + Sync + 'static {
    /// For logs.
    fn name(&self) -> &str;

    /// A capability to advertise in the handshake while this mount runs,
    /// such as `mcp.http`.
    fn capability(&self) -> Option<&str> {
        None
    }

    /// Serves until `stop` fires, then returns. An error is logged and does
    /// not stop the daemon.
    fn serve(&self, daemon: DaemonHandle, stop: CancellationToken) -> BoxFuture<'static, Result<()>>;
}

/// Who the daemon is.
#[derive(Debug, Clone, PartialEq)]
pub struct DaemonInfo {
    pub version: String,
    pub pid: i32,
    /// Changes at every start.
    pub instance: String,
    pub started_at: Date,
}

// Each call lives for one channel send; boxing the request buys nothing.
#[allow(clippy::large_enum_variant)]
pub(crate) enum LocalCall {
    Open {
        client: ClientInfo,
        reply: oneshot::Sender<std::result::Result<u64, ErrorBody>>,
    },
    Request {
        connection: u64,
        request: Request,
        progress: mpsc::UnboundedSender<Progress>,
        reply: oneshot::Sender<std::result::Result<Response, ErrorBody>>,
    },
    Close {
        connection: u64,
    },
}

/// The daemon, from inside the process. Cheap to clone; `Send + Sync`.
#[derive(Clone)]
pub struct DaemonHandle {
    pub(crate) tx: mpsc::UnboundedSender<LocalCall>,
    pub(crate) bus: EventBus,
    pub(crate) world: WorldHandle,
    pub(crate) info: Arc<DaemonInfo>,
}

impl DaemonHandle {
    pub fn info(&self) -> &DaemonInfo {
        &self.info
    }

    /// Opens a connection. Leases bound to it end when it is dropped.
    pub async fn connect(&self, client: ClientInfo) -> Result<LocalConnection> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(LocalCall::Open { client, reply }).map_err(|_| gone())?;
        let id = rx.await.map_err(|_| gone())?.map_err(ErrorBody::into_error)?;
        Ok(LocalConnection { id, tx: self.tx.clone(), closed: AtomicBool::new(false) })
    }

    /// Events matching `params` (replay included), as a socket subscriber
    /// gets them.
    pub fn subscribe(&self, params: &SubscribeParams) -> (EventStream, StreamStart) {
        let since = match (&params.since_seq, &params.instance) {
            (Some(_), Some(i)) if *i != self.info.instance => Some(0),
            (s, _) => *s,
        };
        self.bus.stream(since, EventFilter::from_params(params))
    }

    /// The world model now.
    pub fn snapshot(&self) -> WorldSnapshot {
        self.world.snapshot()
    }

    /// True once the daemon stopped taking calls.
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

fn gone() -> FiosError {
    ErrorBody::shutting_down().into_error()
}

/// A daemon connection without a socket. See the module docs.
pub struct LocalConnection {
    id: u64,
    tx: mpsc::UnboundedSender<LocalCall>,
    closed: AtomicBool,
}

impl LocalConnection {
    /// The connection number, as `BoundTo::Connection` and logs show it.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Runs a request. Dropping the future cancels it.
    pub async fn request(&self, request: Request) -> Result<Response> {
        self.request_with_progress(request, |_| {}).await
    }

    /// Runs a request, handing each progress step to `on_progress`.
    pub async fn request_with_progress(
        &self,
        request: Request,
        mut on_progress: impl FnMut(Progress),
    ) -> Result<Response> {
        let (progress, mut progress_rx) = mpsc::unbounded_channel();
        let (reply, mut rx) = oneshot::channel();
        self.tx.send(LocalCall::Request { connection: self.id, request, progress, reply }).map_err(|_| gone())?;
        loop {
            tokio::select! {
                biased;
                Some(p) = progress_rx.recv() => on_progress(p),
                r = &mut rx => {
                    while let Ok(p) = progress_rx.try_recv() {
                        on_progress(p);
                    }
                    return r.map_err(|_| gone())?.map_err(ErrorBody::into_error);
                }
            }
        }
    }

    /// Ends the connection now (dropping it does the same).
    pub fn close(&self) {
        if !self.closed.swap(true, Ordering::SeqCst) {
            let _ = self.tx.send(LocalCall::Close { connection: self.id });
        }
    }
}

impl Drop for LocalConnection {
    fn drop(&mut self) {
        self.close();
    }
}
