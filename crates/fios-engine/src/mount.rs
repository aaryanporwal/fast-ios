//! MCP over Streamable HTTP inside the daemon: [`McpHttp`], the
//! [`HttpMount`] `fast-ios daemon` starts with its socket.
//!
//! Each HTTP session gets its own [`DaemonBackend`] over a [`LocalLink`]: a
//! daemon connection without a socket, opened at the session's first tool
//! call. So HTTP clients share the daemon's simulators and leases with
//! socket clients, and the leases a session takes are bound to it and end
//! when the session does, as a stdio MCP server's end when it exits. Tools
//! the protocol has no request for run on a [`DirectBackend`] in the
//! daemon, shared by every session (one activity log, one last screenshot).
//!
//! # API
//!
//! ```text
//! mcp_http(port: u16) -> Arc<dyn HttpMount>        (127.0.0.1:port; add to DaemonConfig::mounts)
//! McpHttp::new(addr: SocketAddr) -> McpHttp
//! McpHttp::with_device_set(Option<String>) -> McpHttp
//! McpHttp::local_addr(&self) -> Option<SocketAddr>  (the bound address, once serving)
//! DEFAULT_PORT
//! LocalLink::new(DaemonHandle, ClientInfo) -> LocalLink   (a DaemonLink)
//! ```

#[cfg(test)]
mod tests;

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use fios_core::FiosError;
use fios_daemon::{DaemonHandle, HttpMount, LocalConnection};
use fios_mcp::ServeOptions;
use fios_proto::handshake::{ClientInfo, ClientKind, capability};
use fios_proto::message::Progress as DaemonProgress;
use fios_proto::request::Request;
use fios_proto::response::Response;
use tokio::net::TcpListener;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use crate::direct::DirectBackend;
use crate::remote::{DaemonBackend, DaemonLink};

/// The loopback port `fast-ios daemon` serves MCP over HTTP on.
pub const DEFAULT_PORT: u16 = 47_823;

/// One daemon connection from inside the daemon, opened on first use and
/// closed (ending its leases) when the link is dropped.
pub struct LocalLink {
    daemon: DaemonHandle,
    client: ClientInfo,
    connection: OnceCell<LocalConnection>,
}

impl LocalLink {
    pub fn new(daemon: DaemonHandle, client: ClientInfo) -> Self {
        Self { daemon, client, connection: OnceCell::new() }
    }

    /// The connection number, once opened.
    pub fn connection_id(&self) -> Option<u64> {
        self.connection.get().map(LocalConnection::id)
    }
}

impl DaemonLink for LocalLink {
    fn inherits_device_set(&self) -> bool {
        false
    }

    async fn request<F>(&self, request: Request, on_progress: F) -> Result<Response, FiosError>
    where
        F: FnMut(DaemonProgress) + Send,
    {
        let connection = self.connection.get_or_try_init(|| self.daemon.connect(self.client.clone())).await?;
        connection.request_with_progress(request, on_progress).await
    }
}

/// The MCP Streamable HTTP endpoint of the daemon (any path; clients use
/// `/mcp`), on a loopback address.
pub struct McpHttp {
    addr: SocketAddr,
    device_set: Option<String>,
    bound: Arc<Mutex<Option<SocketAddr>>>,
}

impl McpHttp {
    pub fn new(addr: SocketAddr) -> Self {
        Self { addr, device_set: None, bound: Arc::default() }
    }

    /// The device set for calls without `deviceSet` (the daemon's own set
    /// applies when None).
    pub fn with_device_set(mut self, set: Option<String>) -> Self {
        self.device_set = set.filter(|s| !s.is_empty());
        self
    }

    /// The address it listens on, once serving (port 0 picks one).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        *self.bound.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// [`McpHttp`] on `127.0.0.1:port`, ready for `DaemonConfig::with_mount`.
pub fn mcp_http(port: u16) -> Arc<dyn HttpMount> {
    Arc::new(McpHttp::new(SocketAddr::from(([127, 0, 0, 1], port))))
}

fn session_client() -> ClientInfo {
    let mut client = ClientInfo::new("fast-ios", fios_proto::BINARY_VERSION, ClientKind::Mcp);
    client.label = Some("MCP over HTTP".into());
    client
}

impl HttpMount for McpHttp {
    fn name(&self) -> &str {
        "mcp-http"
    }

    fn capability(&self) -> Option<&str> {
        Some(capability::MCP_HTTP)
    }

    fn serve(
        &self,
        daemon: DaemonHandle,
        stop: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = fios_core::Result<()>> + Send + 'static>> {
        let addr = self.addr;
        let device_set = self.device_set.clone();
        let bound = self.bound.clone();
        Box::pin(async move {
            let listener = TcpListener::bind(addr).await?;
            let local = listener.local_addr()?;
            *bound.lock().unwrap_or_else(|e| e.into_inner()) = Some(local);
            tracing::info!(addr = %local, "MCP over HTTP");
            let direct = DirectBackend::new().with_device_set(device_set.clone());
            let set = device_set.clone();
            let backend = move || {
                let link = LocalLink::new(daemon.clone(), session_client());
                Arc::new(DaemonBackend::over(link, direct.clone()).with_device_set(set.clone()))
            };
            let result = fios_mcp::http::serve_sessions(backend, ServeOptions { device_set }, listener, stop).await;
            *bound.lock().unwrap_or_else(|e| e.into_inner()) = None;
            result
        })
    }
}
