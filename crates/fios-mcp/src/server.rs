//! The rmcp server handler: initialize, tools, resources.
//!
//! rmcp runs each request in its own task, so a slow `shot` never holds up
//! a `leases` call, and cancels the request's token on
//! `notifications/cancelled`; [`FastIosServer::call_tool`] then drops the
//! tool's future, which kills its child processes.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::pin::pin;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use fios_core::FiosError;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, InitializeResult,
    ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    ProgressNotificationParam, ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    Resource, ResourceContents, ResourceTemplate, ResourceUpdatedNotificationParam, ServerCapabilities, ServerConfig,
    SubscribeRequestParams, Tool, UnsubscribeRequestParams,
};
use rmcp::service::{NotificationContext, Peer, RequestContext};
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::backend::{Progress, ToolBackend, ToolContext};
use crate::resources::{self, ResourceBackend, ResourceBody, ResourceChange};
use crate::tools;

/// `serverInfo.name` and `title`.
pub const SERVER_NAME: &str = "fast-ios";
/// `serverInfo.version`: the MCP server's own version, as Swift sent it.
pub const SERVER_VERSION: &str = "0.2.0";

/// Protocol versions, newest first. An unknown request gets the newest.
pub static SUPPORTED_VERSIONS: [ProtocolVersion; 4] = [
    ProtocolVersion::V_2025_11_25,
    ProtocolVersion::V_2025_06_18,
    ProtocolVersion::V_2025_03_26,
    ProtocolVersion::V_2024_11_05,
];

pub const INSTRUCTIONS: &str = "To see, tap and type in an app, start with lane_start: a copy of the app in one shared simulator (about 37 MB), then lane_shot, lane_tree, lane_tap, lane_type and lane_stop. Lease a whole simulator (lease, run, shot) only for what a lane cannot do: system alerts and permission prompts, push, URL opens, extensions and widgets, the software keyboard, Metal or video, gestures beyond tap, a separate Keychain or data container, or Flutter, React Native and Unity apps. fast-ios also makes iOS simulators lighter by turning off the simulator services an app does not need (about 2.8 GB to 0.8 GB per simulator). Typical flow: status to pick a simulator you created, profile to preview, slim with the built app, then build and test as usual. If a feature stops working on a slim simulator, slim again with keep=[label] (labels are in catalog), or off to restore stock. Never slim, reboot or delete a simulator you did not create: someone else may be using it.";

/// The fast-ios MCP server for one client connection (one stdio session or
/// one Streamable HTTP session). Create one per connection; the backend is
/// shared.
pub struct FastIosServer<B> {
    backend: Arc<B>,
    device_set: Option<String>,
    session: Session,
}

/// Per-connection state: resource subscriptions and the task that forwards
/// changes to this client. The task stops with the connection.
struct Session {
    subscriptions: Arc<Mutex<BTreeSet<String>>>,
    watcher: Mutex<Option<JoinHandle<()>>>,
    /// The analytics session: `ses_<UUIDv7>`, one per connection.
    analytics_id: String,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            subscriptions: Arc::default(),
            watcher: Mutex::default(),
            analytics_id: format!("ses_{}", fios_analytics::uuid_v7()),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(task) = self.watcher.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            task.abort();
        }
    }
}

impl<B> FastIosServer<B> {
    pub fn new(backend: Arc<B>) -> Self {
        Self { backend, device_set: None, session: Session::default() }
    }

    /// The device set for calls that do not pass `deviceSet`
    /// (`fast-ios mcp --set <path>`).
    pub fn with_device_set(mut self, set: Option<String>) -> Self {
        self.device_set = set;
        self
    }

    pub fn backend(&self) -> &Arc<B> {
        &self.backend
    }

    /// URIs this client subscribed to.
    pub fn subscriptions(&self) -> Vec<String> {
        self.session.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
    }
}

/// The `initialize` result, as Swift sent it plus the resources capability.
pub fn server_config() -> ServerConfig {
    let capabilities: ServerCapabilities = serde_json::from_value(json!({
        "tools": {"listChanged": false},
        "resources": {"subscribe": true, "listChanged": true},
    }))
    .unwrap_or_default();
    let mut implementation = Implementation::new(SERVER_NAME, SERVER_VERSION);
    implementation.title = Some(SERVER_NAME.to_string());
    let mut config = InitializeResult::new(capabilities);
    config.protocol_version = ProtocolVersion::V_2025_11_25;
    config.server_info = implementation;
    config.instructions = Some(INSTRUCTIONS.to_string());
    config
}

/// The rmcp `Tool` for each `tools/list` entry.
pub fn tool_list() -> Vec<Tool> {
    tools::listings().iter().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect()
}

/// A tool's output as a CallToolResult: the compact JSON as text and the
/// same JSON as `structuredContent`.
pub fn success_result(output: Value) -> CallToolResult {
    let text = fios_core::json::to_string(&output).unwrap_or_default();
    let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
    result.structured_content = Some(output);
    result
}

/// A tool failure as a CallToolResult: `isError` and the `--json` error
/// object as text. Tool failures are results, not JSON-RPC errors.
pub fn error_result(error: &FiosError) -> CallToolResult {
    let text = fios_core::json::to_string(&error.to_json()).unwrap_or_else(|_| error.to_string());
    CallToolResult::error(vec![ContentBlock::text(text)])
}

fn mcp_error(error: &FiosError) -> McpError {
    let data = Some(error.to_json());
    match error.code() {
        "invalid_arguments" | "usage" => McpError::invalid_params(error.to_string(), data),
        _ => McpError::internal_error(error.to_string(), data),
    }
}

fn contents(uri: &str, body: ResourceBody) -> ResourceContents {
    match body {
        ResourceBody::Json(v) => ResourceContents::text(fios_core::json::to_string(&v).unwrap_or_default(), uri)
            .with_mime_type("application/json"),
        ResourceBody::Text { text, mime_type } => ResourceContents::text(text, uri).with_mime_type(mime_type),
        ResourceBody::Blob { bytes, mime_type } => {
            ResourceContents::blob(base64::engine::general_purpose::STANDARD.encode(bytes), uri)
                .with_mime_type(mime_type)
        }
    }
}

/// Forwards backend changes to one client until it goes away.
async fn forward_changes(
    mut changes: broadcast::Receiver<ResourceChange>,
    subscriptions: Arc<Mutex<BTreeSet<String>>>,
    peer: Peer<RoleServer>,
) {
    loop {
        let uris: Vec<String> = match changes.recv().await {
            Ok(ResourceChange::Updated(uri)) => {
                let subscribed = subscriptions.lock().unwrap_or_else(|e| e.into_inner()).contains(&uri);
                if subscribed { vec![uri] } else { vec![] }
            }
            Ok(ResourceChange::ListChanged) => {
                if peer.notify_resource_list_changed().await.is_err() {
                    return;
                }
                vec![]
            }
            // Missed some: tell every subscriber to read again.
            Err(broadcast::error::RecvError::Lagged(_)) => {
                subscriptions.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect()
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        for uri in uris {
            if peer.notify_resource_updated(ResourceUpdatedNotificationParam::new(uri)).await.is_err() {
                return;
            }
        }
    }
}

impl<B: ToolBackend + ResourceBackend> FastIosServer<B> {
    fn start_watcher(&self, peer: Peer<RoleServer>) {
        let mut watcher = self.session.watcher.lock().unwrap_or_else(|e| e.into_inner());
        if watcher.is_some() {
            return;
        }
        let task = forward_changes(self.backend.watch(), self.session.subscriptions.clone(), peer);
        *watcher = Some(tokio::spawn(task));
    }

    /// Runs one tool call to its end, forwarding progress as it comes, or
    /// stops it when the request is cancelled.
    async fn run_tool(
        &self,
        name: &str,
        arguments: Map<String, Value>,
        context: &RequestContext<RoleServer>,
    ) -> CallToolResult {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let token = context.meta.get_progress_token();
        let progress = if token.is_some() {
            Progress::new(move |update| {
                let _ = tx.send(update);
            })
        } else {
            Progress::none()
        };
        let cx = ToolContext { progress, cancel: context.ct.clone(), device_set: self.device_set.clone() };
        let send = |update: crate::backend::ProgressUpdate| {
            let peer = context.peer.clone();
            let token = token.clone();
            async move {
                let Some(token) = token else { return };
                let mut param = ProgressNotificationParam::new(token, update.progress);
                param.total = update.total;
                param.message = update.message;
                if let Err(e) = peer.notify_progress(param).await {
                    tracing::debug!(error = %e, "progress notification not sent");
                }
            }
        };

        let started = (std::time::SystemTime::now(), std::time::Instant::now());
        let mut call = pin!(tools::dispatch(&*self.backend, name, &arguments, cx));
        let outcome = loop {
            tokio::select! {
                biased;
                () = context.ct.cancelled() => {
                    tracing::info!(tool = name, "cancelled by the client");
                    break Err(FiosError::Cancelled);
                }
                result = &mut call => {
                    while let Ok(update) = rx.try_recv() {
                        send(update).await;
                    }
                    break result;
                }
                Some(update) = rx.recv() => send(update).await,
            }
        };
        crate::analytics::tool_call(
            &self.session.analytics_id,
            name,
            context.peer.peer_info().as_deref(),
            started,
            outcome.as_ref().err(),
        );
        match outcome {
            Ok(output) => success_result(output),
            Err(error) => error_result(&error),
        }
    }
}

impl<B: ToolBackend + ResourceBackend> ServerHandler for FastIosServer<B> {
    fn get_info(&self) -> ServerConfig {
        server_config()
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&SUPPORTED_VERSIONS)
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        crate::analytics::initialized(&self.session.analytics_id, context.peer.peer_info().as_deref());
        self.start_watcher(context.peer);
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tool_list()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.to_string();
        if tools::named(&name).is_none() {
            return Err(McpError::invalid_params(format!("Unknown tool: {name}."), None));
        }
        let arguments = request.arguments.unwrap_or_default();
        Ok(self.run_tool(&name, arguments, &context).await.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let entries = self.backend.list_resources().await.map_err(|e| mcp_error(&e))?;
        let list = entries
            .into_iter()
            .map(|e| {
                Resource::new(e.uri, e.name)
                    .with_title(e.title)
                    .with_description(e.description)
                    .with_mime_type(e.mime_type)
            })
            .collect();
        Ok(ListResourcesResult::with_all_items(list))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        let list = resources::templates()
            .into_iter()
            .map(|t| {
                ResourceTemplate::new(t.uri_template, t.name)
                    .with_title(t.title)
                    .with_description(t.description)
                    .with_mime_type(t.mime_type)
            })
            .collect();
        Ok(ListResourceTemplatesResult::with_all_items(list))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let uri = request.uri;
        if !resources::is_known_uri(&uri) {
            let e = resources::unknown_resource(&uri);
            return Err(McpError::resource_not_found(e.to_string(), Some(e.to_json())));
        }
        let bodies = self.backend.read_resource(&uri).await.map_err(|e| mcp_error(&e))?;
        let list = bodies.into_iter().map(|b| contents(&uri, b)).collect();
        Ok(ReadResourceResult::new(list).into())
    }

    #[allow(deprecated)]
    async fn subscribe(
        &self,
        request: SubscribeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        if !resources::is_known_uri(&request.uri) {
            let e = resources::unknown_resource(&request.uri);
            return Err(McpError::resource_not_found(e.to_string(), Some(e.to_json())));
        }
        self.session.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).insert(request.uri);
        // A client that skipped notifications/initialized still hears changes.
        self.start_watcher(context.peer);
        Ok(())
    }

    #[allow(deprecated)]
    async fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<(), McpError> {
        self.session.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).remove(&request.uri);
        Ok(())
    }
}
