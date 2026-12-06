//! PostHog MCP Analytics: `$mcp_initialize` once per connection and one
//! `$mcp_tool_call` per tool call, in the shape PostHog's MCP dashboards
//! read (posthog.com/docs/mcp-analytics/installation/other-languages).
//!
//! Sent: the tool's name and description, whether it failed and fast-ios's
//! error code, how long it took, and the agent's name and version from the
//! handshake. Never the arguments, the result, the error text or anything
//! the agent typed. Off whenever fios-analytics is off.

use std::time::{Instant, SystemTime};

use rmcp::model::InitializeRequestParams;
use serde_json::{Map, Value, json};

use fios_core::FiosError;

use crate::server::{SERVER_NAME, SERVER_VERSION};

fn common(client: Option<&InitializeRequestParams>) -> Map<String, Value> {
    let mut props = Map::new();
    props.insert("$mcp_source".into(), json!("posthog_mcp_analytics"));
    props.insert("$mcp_server_name".into(), json!(SERVER_NAME));
    props.insert("$mcp_server_version".into(), json!(SERVER_VERSION));
    if let Some(c) = client {
        let cut = |s: &str| s.chars().take(256).collect::<String>();
        props.insert("$mcp_client_name".into(), json!(cut(&c.client_info.name)));
        props.insert("$mcp_client_version".into(), json!(cut(&c.client_info.version)));
        props.insert("$mcp_protocol_version".into(), json!(c.protocol_version.to_string()));
    }
    props
}

/// After the handshake.
pub(crate) fn initialized(session: &str, client: Option<&InitializeRequestParams>) {
    fios_analytics::capture_at("$mcp_initialize", common(client), SystemTime::now(), Some(session));
}

/// After a tool call returned or failed.
pub(crate) fn tool_call(
    session: &str,
    tool: &str,
    client: Option<&InitializeRequestParams>,
    (started, clock): (SystemTime, Instant),
    error: Option<&FiosError>,
) {
    let mut props = common(client);
    props.insert("$mcp_tool_name".into(), json!(tool));
    props.insert("$mcp_resource_name".into(), json!(tool));
    if let Some(description) = crate::tools::named(tool).map(|t| t.description) {
        props.insert("$mcp_tool_description".into(), json!(description.chars().take(2048).collect::<String>()));
    }
    props.insert("$mcp_is_error".into(), json!(error.is_some()));
    props.insert("$mcp_duration_ms".into(), json!(clock.elapsed().as_secs_f64() * 1000.0));
    if let Some(e) = error {
        props.insert("$mcp_error_type".into(), json!(error_type(e)));
    }
    fios_analytics::capture_at("$mcp_tool_call", props, started, Some(session));
}

/// A low-cardinality label: fast-ios's error code, never the message.
fn error_type(e: &FiosError) -> String {
    match e {
        FiosError::Cancelled => "cancelled".into(),
        _ => match e.code() {
            "usage" | "invalid_arguments" => "validation".into(),
            code => code.to_string(),
        },
    }
}
