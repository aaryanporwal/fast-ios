//! MCP over Streamable HTTP, for the daemon.
//!
//! [`service`] is a tower service the daemon can mount on any HTTP server
//! (it answers every path; mount it at `/mcp`). [`serve_http`] runs it on a
//! loopback address with hyper, for a daemon that has no other HTTP
//! routes. Each HTTP session gets its own [`FastIosServer`] (its own
//! subscriptions) over one shared backend, or, with [`session_service`] and
//! [`serve_sessions`], over a backend of its own (the daemon's mount binds
//! each session to its own daemon connection that way).

use std::net::SocketAddr;
use std::sync::Arc;

use fios_core::FiosError;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::{Backend, FastIosServer, ServeOptions};

/// The service type [`service`] returns.
pub type McpHttpService<B> = StreamableHttpService<FastIosServer<B>, LocalSessionManager>;

/// The Streamable HTTP service: sessions on (subscriptions and progress
/// need the session's event stream), loopback hosts only, stops when
/// `cancel` is cancelled.
pub fn service<B: Backend>(backend: Arc<B>, options: ServeOptions, cancel: CancellationToken) -> McpHttpService<B> {
    session_service(move || backend.clone(), options, cancel)
}

/// Like [`service`], with a backend per session: `backend` is called once
/// for each new HTTP session, and the session's server keeps what it
/// returns until the session ends.
pub fn session_service<B: Backend>(
    backend: impl Fn() -> Arc<B> + Send + Sync + 'static,
    options: ServeOptions,
    cancel: CancellationToken,
) -> McpHttpService<B> {
    let mut config = StreamableHttpServerConfig::default();
    config.legacy_session_mode = true;
    config.cancellation_token = cancel;
    StreamableHttpService::new(
        move || Ok(FastIosServer::new(backend()).with_device_set(options.device_set.clone())),
        Arc::new(LocalSessionManager::default()),
        config,
    )
}

/// Serves MCP over HTTP/1.1 on `listener` until `cancel` is cancelled.
pub async fn serve_listener<B: Backend>(
    backend: Arc<B>,
    options: ServeOptions,
    listener: TcpListener,
    cancel: CancellationToken,
) -> Result<(), FiosError> {
    serve_sessions(move || backend.clone(), options, listener, cancel).await
}

/// [`serve_listener`] with a backend per session (see [`session_service`]).
pub async fn serve_sessions<B: Backend>(
    backend: impl Fn() -> Arc<B> + Send + Sync + 'static,
    options: ServeOptions,
    listener: TcpListener,
    cancel: CancellationToken,
) -> Result<(), FiosError> {
    let svc = session_service(backend, options, cancel.child_token());
    loop {
        let (stream, peer) = tokio::select! {
            () = cancel.cancelled() => return Ok(()),
            accepted = listener.accept() => accepted?,
        };
        let svc = TowerToHyperService::new(svc.clone());
        let cancel = cancel.clone();
        tokio::spawn(async move {
            let conn = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc);
            let mut conn = std::pin::pin!(conn);
            tokio::select! {
                result = conn.as_mut() => {
                    if let Err(e) = result {
                        tracing::debug!(%peer, error = %e, "MCP HTTP connection ended");
                    }
                }
                () = cancel.cancelled() => conn.as_mut().graceful_shutdown(),
            }
        });
    }
}

/// Binds `addr` (use a loopback address) and serves MCP over HTTP until
/// `cancel` is cancelled. To learn the port of `127.0.0.1:0`, bind the
/// listener yourself and call [`serve_listener`].
pub async fn serve_http<B: Backend>(
    backend: Arc<B>,
    options: ServeOptions,
    addr: SocketAddr,
    cancel: CancellationToken,
) -> Result<(), FiosError> {
    let listener = TcpListener::bind(addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "MCP over HTTP");
    serve_listener(backend, options, listener, cancel).await
}
