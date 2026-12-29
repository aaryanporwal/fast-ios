//! MCP resources: what an agent can read and subscribe to without calling a
//! tool.
//!
//! | URI | What | Type |
//! | --- | --- | --- |
//! | `fast-ios://simulators` | Every simulator, the `status` tool's JSON | `application/json` |
//! | `fast-ios://logs` | fast-ios activity: leases, slims, repairs, boots; newest last | `text/plain` |
//! | `fast-ios://simulators/{udid}/log` | One simulator's fast-ios log (template) | `text/plain` |
//! | `fast-ios://screenshots/last` | The last `shot`: its JSON, then the PNG | `application/json` + `image/png` |
//!
//! The server reads them through a [`ResourceBackend`]. The daemon backs it
//! with its state and event bus; direct mode and tests use [`ResourceHub`],
//! an in-memory store that tools (or tests) push into. A backend announces
//! changes on a broadcast channel; the server forwards
//! `notifications/resources/updated` for subscribed URIs and
//! `notifications/resources/list_changed` to every client.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};

use fios_core::FiosError;
use serde_json::{Value, json};
use tokio::sync::broadcast;

pub const SIMULATORS_URI: &str = "fast-ios://simulators";
pub const LOGS_URI: &str = "fast-ios://logs";
pub const LAST_SCREENSHOT_URI: &str = "fast-ios://screenshots/last";
pub const SIMULATOR_LOG_TEMPLATE: &str = "fast-ios://simulators/{udid}/log";

/// `fast-ios://simulators/<udid>/log`.
pub fn simulator_log_uri(udid: &str) -> String {
    format!("fast-ios://simulators/{udid}/log")
}

/// The UDID in a `fast-ios://simulators/<udid>/log` URI.
pub fn simulator_log_udid(uri: &str) -> Option<&str> {
    let udid = uri.strip_prefix("fast-ios://simulators/")?.strip_suffix("/log")?;
    (!udid.is_empty() && !udid.contains('/')).then_some(udid)
}

/// Whether `uri` names one of the resources above.
pub fn is_known_uri(uri: &str) -> bool {
    matches!(uri, SIMULATORS_URI | LOGS_URI | LAST_SCREENSHOT_URI) || simulator_log_udid(uri).is_some()
}

/// One entry of `resources/list`.
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceEntry {
    pub uri: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub mime_type: String,
}

/// One entry of `resources/templates/list`.
#[derive(Clone, Debug, PartialEq)]
pub struct TemplateEntry {
    pub uri_template: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub mime_type: String,
}

/// One part of a resource's contents.
#[derive(Clone, Debug, PartialEq)]
pub enum ResourceBody {
    /// Encoded with `fios_core::json` (sorted keys), as `application/json`.
    Json(Value),
    Text {
        text: String,
        mime_type: String,
    },
    /// Sent base64-encoded.
    Blob {
        bytes: Vec<u8>,
        mime_type: String,
    },
}

/// What changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceChange {
    /// The contents of this URI changed.
    Updated(String),
    /// Resources came or went (a new simulator log).
    ListChanged,
}

/// The fixed resources every backend serves.
pub fn fixed_resources() -> Vec<ResourceEntry> {
    vec![
        ResourceEntry {
            uri: SIMULATORS_URI.into(),
            name: "simulators".into(),
            title: "Simulators".into(),
            description: "Every available simulator, as the status tool returns it: state, whether it is light, processes and memory. Subscribe to hear when one boots, shuts down or changes."
                .into(),
            mime_type: "application/json".into(),
        },
        ResourceEntry {
            uri: LOGS_URI.into(),
            name: "logs".into(),
            title: "fast-ios activity".into(),
            description: "What fast-ios did, newest last: leases, slims, boots, repairs. Subscribe to follow it.".into(),
            mime_type: "text/plain".into(),
        },
        ResourceEntry {
            uri: LAST_SCREENSHOT_URI.into(),
            name: "last-screenshot".into(),
            title: "Last screenshot".into(),
            description: "The last shot: its result as JSON (path, size, tree), then the PNG. Subscribe to hear about each new shot."
                .into(),
            mime_type: "image/png".into(),
        },
    ]
}

/// The resource templates.
pub fn templates() -> Vec<TemplateEntry> {
    vec![TemplateEntry {
        uri_template: SIMULATOR_LOG_TEMPLATE.into(),
        name: "simulator-log".into(),
        title: "Simulator log".into(),
        description: "What fast-ios did with one simulator, newest last.".into(),
        mime_type: "text/plain".into(),
    }]
}

/// Where resources come from.
pub trait ResourceBackend: Send + Sync + 'static {
    /// Every resource that can be read now: [`fixed_resources`] plus one log
    /// per simulator fast-ios has seen.
    fn list_resources(&self) -> impl Future<Output = Result<Vec<ResourceEntry>, FiosError>> + Send;
    /// The contents of `uri`. Unknown URIs are `InvalidArguments`.
    fn read_resource(&self, uri: &str) -> impl Future<Output = Result<Vec<ResourceBody>, FiosError>> + Send;
    /// Changes from now on.
    fn watch(&self) -> broadcast::Receiver<ResourceChange>;
}

/// A screenshot as the last-screenshot resource serves it.
#[derive(Clone, Debug, PartialEq)]
pub struct Screenshot {
    /// The `shot` tool's output.
    pub result: Value,
    /// The PNG, when it could be read.
    pub png: Option<Vec<u8>>,
}

const LOG_LINES: usize = 500;

#[derive(Default)]
struct HubState {
    simulators: Option<Value>,
    log: VecDeque<String>,
    simulator_logs: BTreeMap<String, VecDeque<String>>,
    screenshot: Option<Screenshot>,
}

/// An in-memory [`ResourceBackend`]: tools push into it, readers read from
/// it, subscribers hear about each push. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct ResourceHub {
    state: Arc<Mutex<HubState>>,
    changes: broadcast::Sender<ResourceChange>,
}

impl Default for ResourceHub {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ResourceHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceHub").finish_non_exhaustive()
    }
}

fn push_line(lines: &mut VecDeque<String>, line: String) {
    if lines.len() == LOG_LINES {
        lines.pop_front();
    }
    lines.push_back(line);
}

impl ResourceHub {
    pub fn new() -> Self {
        let (changes, _) = broadcast::channel(256);
        Self { state: Arc::new(Mutex::new(HubState::default())), changes }
    }

    fn with<R>(&self, f: impl FnOnce(&mut HubState) -> R) -> R {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut s)
    }

    fn announce(&self, change: ResourceChange) {
        // No receivers is fine: nobody is listening yet.
        let _ = self.changes.send(change);
    }

    /// Replaces the simulator list (the `status` tool's JSON).
    pub fn set_simulators(&self, status: Value) {
        self.with(|s| s.simulators = Some(status));
        self.announce(ResourceChange::Updated(SIMULATORS_URI.into()));
    }

    /// Adds a line to the activity log.
    pub fn log(&self, line: impl Into<String>) {
        let line = line.into();
        self.with(|s| push_line(&mut s.log, line));
        self.announce(ResourceChange::Updated(LOGS_URI.into()));
    }

    /// Adds a line to one simulator's log (and the activity log).
    pub fn log_simulator(&self, udid: &str, line: impl Into<String>) {
        let line = line.into();
        let is_new = self.with(|s| {
            push_line(&mut s.log, format!("{udid}: {line}"));
            let is_new = !s.simulator_logs.contains_key(udid);
            push_line(s.simulator_logs.entry(udid.to_string()).or_default(), line);
            is_new
        });
        self.announce(ResourceChange::Updated(LOGS_URI.into()));
        self.announce(ResourceChange::Updated(simulator_log_uri(udid)));
        if is_new {
            self.announce(ResourceChange::ListChanged);
        }
    }

    /// Records a new screenshot.
    pub fn set_screenshot(&self, shot: Screenshot) {
        self.with(|s| s.screenshot = Some(shot));
        self.announce(ResourceChange::Updated(LAST_SCREENSHOT_URI.into()));
    }

    fn entries(&self) -> Vec<ResourceEntry> {
        let udids: Vec<String> = self.with(|s| s.simulator_logs.keys().cloned().collect());
        let mut all = fixed_resources();
        all.extend(udids.into_iter().map(|udid| ResourceEntry {
            uri: simulator_log_uri(&udid),
            name: format!("simulator-log-{udid}"),
            title: format!("Log of {udid}"),
            description: "What fast-ios did with this simulator, newest last.".into(),
            mime_type: "text/plain".into(),
        }));
        all
    }

    fn read(&self, uri: &str) -> Result<Vec<ResourceBody>, FiosError> {
        let text = |lines: &VecDeque<String>| ResourceBody::Text {
            text: lines.iter().map(|l| format!("{l}\n")).collect(),
            mime_type: "text/plain".into(),
        };
        if uri == SIMULATORS_URI {
            let status = self.with(|s| s.simulators.clone()).unwrap_or_else(
                || json!({"schemaVersion": fios_core::SCHEMA_VERSION, "deviceSet": null, "simulators": []}),
            );
            return Ok(vec![ResourceBody::Json(status)]);
        }
        if uri == LOGS_URI {
            return Ok(vec![self.with(|s| text(&s.log))]);
        }
        if uri == LAST_SCREENSHOT_URI {
            let Some(shot) = self.with(|s| s.screenshot.clone()) else {
                return Ok(vec![ResourceBody::Json(json!({
                    "schemaVersion": fios_core::SCHEMA_VERSION,
                    "screenshot": null,
                    "message": "No screenshot yet. Take one with the shot tool.",
                }))]);
            };
            let mut parts = vec![ResourceBody::Json(shot.result)];
            if let Some(bytes) = shot.png {
                let jpeg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
                let mime_type = if jpeg { "image/jpeg" } else { "image/png" }.into();
                parts.push(ResourceBody::Blob { bytes, mime_type });
            }
            return Ok(parts);
        }
        if let Some(udid) = simulator_log_udid(uri) {
            let lines = self.with(|s| s.simulator_logs.get(udid).cloned()).unwrap_or_default();
            return Ok(vec![text(&lines)]);
        }
        Err(unknown_resource(uri))
    }
}

/// The error for a URI that names no resource.
pub fn unknown_resource(uri: &str) -> FiosError {
    FiosError::with_next_step(
        "invalid_arguments",
        format!("No resource {uri}."),
        "List them with resources/list and resources/templates/list.",
    )
}

impl ResourceBackend for ResourceHub {
    async fn list_resources(&self) -> Result<Vec<ResourceEntry>, FiosError> {
        Ok(self.entries())
    }

    async fn read_resource(&self, uri: &str) -> Result<Vec<ResourceBody>, FiosError> {
        self.read(uri)
    }

    fn watch(&self) -> broadcast::Receiver<ResourceChange> {
        self.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulator_log_uris_round_trip() {
        let uri = simulator_log_uri("ABC-1");
        assert_eq!(simulator_log_udid(&uri), Some("ABC-1"));
        assert!(is_known_uri(&uri) && is_known_uri(SIMULATORS_URI));
        assert!(!is_known_uri("fast-ios://simulators//log") && !is_known_uri("file:///etc/passwd"));
    }

    #[tokio::test]
    async fn hub_reads_and_announces() {
        let hub = ResourceHub::new();
        let mut rx = hub.watch();
        assert_eq!(hub.list_resources().await.unwrap().len(), 3);
        hub.log_simulator("U1", "booted");
        assert_eq!(rx.recv().await.unwrap(), ResourceChange::Updated(LOGS_URI.into()));
        assert_eq!(rx.recv().await.unwrap(), ResourceChange::Updated(simulator_log_uri("U1")));
        assert_eq!(rx.recv().await.unwrap(), ResourceChange::ListChanged);
        assert_eq!(hub.list_resources().await.unwrap().len(), 4);
        let body = hub.read_resource(&simulator_log_uri("U1")).await.unwrap();
        assert_eq!(body, vec![ResourceBody::Text { text: "booted\n".into(), mime_type: "text/plain".into() }]);
        let e = hub.read_resource("fast-ios://nope").await.unwrap_err();
        assert_eq!(e.code(), "invalid_arguments");
    }
}
