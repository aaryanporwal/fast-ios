//! The fast-ios MCP server, on the rmcp SDK.
//!
//! - [`tools`]: the 23 tools (names, descriptions, schemas, annotations) and
//!   [`tools::dispatch`], shared with the CLI's `--json` commands.
//! - [`backend::ToolBackend`]: one async method per tool, typed arguments
//!   in, typed output or `FiosError` out, with a [`backend::ToolContext`]
//!   for progress, cancellation and the device set.
//! - [`resources`]: simulators, logs and the last screenshot, with
//!   subscriptions, behind [`resources::ResourceBackend`].
//! - [`server::FastIosServer`]: the rmcp handler. Requests run
//!   concurrently; `notifications/cancelled` drops the tool's future.
//! - [`serve_stdio`] for `fast-ios mcp`, [`serve_io`] for any byte stream,
//!   and (feature `http`) [`http`] for the daemon's Streamable HTTP endpoint.
//!
//! stdout carries protocol messages only. Nothing here prints; logs go to
//! stderr through `tracing`.
#![forbid(unsafe_code)]

mod analytics;
pub mod args;
pub mod backend;
#[cfg(feature = "http")]
pub mod http;
pub mod output_schemas;
pub mod resources;
pub mod schema;
pub mod server;
pub mod stub;
pub mod tools;

use std::sync::Arc;

use fios_core::FiosError;
use rmcp::ServiceExt;
use rmcp::service::QuitReason;
use tokio::io::{AsyncRead, AsyncWrite};

pub use backend::{Phase, Progress, ProgressUpdate, ToolBackend, ToolContext, ToolResult};
pub use resources::{ResourceBackend, ResourceHub};
pub use server::FastIosServer;
pub use stub::NotReady;

/// A backend for the server: the tools and the resources.
pub trait Backend: ToolBackend + ResourceBackend {}
impl<T: ToolBackend + ResourceBackend> Backend for T {}

/// The stub backend: tools answer "not available yet", resources come from
/// an empty [`ResourceHub`].
#[derive(Clone, Debug, Default)]
pub struct StubBackend {
    pub hub: ResourceHub,
}

impl StubBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

mod stub_backend {
    use super::*;
    use crate::args::*;
    use serde_json::Value;

    macro_rules! delegate {
        ($($method:ident: $Args:ty),* $(,)?) => {
            $(
                async fn $method(&self, args: $Args, cx: ToolContext) -> ToolResult<Value> {
                    NotReady.$method(args, cx).await
                }
            )*
        };
    }

    impl ToolBackend for StubBackend {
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

        delegate!(
            status: StatusArgs,
            profile: ProfileArgs,
            slim: SlimArgs,
            off: OffArgs,
            measure: MeasureArgs,
            catalog: CatalogArgs,
            lease: LeaseArgs,
            release: ReleaseArgs,
            leases: LeasesArgs,
            fold: FoldArgs,
            heal: HealArgs,
            repairs: RepairsArgs,
            shot: ShotArgs,
            run: RunArgs,
            apps: AppsArgs,
            pool: PoolArgs,
            doctor: DoctorArgs,
        );
    }

    impl ResourceBackend for StubBackend {
        async fn list_resources(&self) -> Result<Vec<resources::ResourceEntry>, FiosError> {
            self.hub.list_resources().await
        }
        async fn read_resource(&self, uri: &str) -> Result<Vec<resources::ResourceBody>, FiosError> {
            self.hub.read_resource(uri).await
        }
        fn watch(&self) -> tokio::sync::broadcast::Receiver<resources::ResourceChange> {
            self.hub.watch()
        }
    }
}

/// Options for one server.
#[derive(Clone, Debug, Default)]
pub struct ServeOptions {
    /// `fast-ios mcp --set <path>`: the device set for calls without
    /// `deviceSet`.
    pub device_set: Option<String>,
}

/// Serves MCP over any byte stream until the client disconnects.
pub async fn serve_io<B, R, W>(backend: Arc<B>, options: ServeOptions, reader: R, writer: W) -> Result<(), FiosError>
where
    B: Backend,
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let server = FastIosServer::new(backend).with_device_set(options.device_set);
    let running =
        server.serve((reader, writer)).await.map_err(|e| FiosError::internal(format!("MCP handshake failed: {e}")))?;
    match running.waiting().await {
        Ok(QuitReason::JoinError(e)) => Err(FiosError::internal(format!("MCP server stopped: {e}"))),
        Ok(_) => Ok(()),
        Err(e) => Err(FiosError::internal(format!("MCP server stopped: {e}"))),
    }
}

/// `fast-ios mcp`: MCP over stdin and stdout until stdin closes.
pub async fn serve_stdio<B: Backend>(backend: Arc<B>, options: ServeOptions) -> Result<(), FiosError> {
    fios_analytics::configure("mcp", env!("CARGO_PKG_VERSION"));
    fios_analytics::start_periodic_flush(std::time::Duration::from_secs(300));
    let (reader, writer) = rmcp::transport::io::stdio_pipes();
    let result = serve_io(backend, options, reader, writer).await;
    fios_analytics::flush(std::time::Duration::from_secs(2));
    result
}
