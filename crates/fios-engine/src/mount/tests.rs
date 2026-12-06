//! [`McpHttp`] in a real daemon (with the `MemoryEngine`), over raw HTTP/1.1.

use std::time::Duration;

use fios_daemon::MemoryEngine;
use fios_proto::view::BoundTo;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::remote::tests::{TestDaemon, eventually};

/// One HTTP/1.1 request; returns the head and the body as text.
async fn http(port: u16, method: &str, session: Option<&str>, body: Option<&Value>) -> (String, String) {
    let body = body.map(|b| serde_json::to_string(b).unwrap()).unwrap_or_default();
    let mut req = format!(
        "{method} /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(id) = session {
        req.push_str(&format!("Mcp-Session-Id: {id}\r\nMcp-Protocol-Version: 2025-06-18\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    // SSE responses stay open after the message; read until it arrives.
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let n = match tokio::time::timeout_at(deadline, stream.read(&mut chunk)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => n,
            Ok(Err(e)) => panic!("read: {e}"),
        };
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf);
        if text.contains("\"jsonrpc\"") && text.contains("\"result\"") && (text.contains("}\n") || text.ends_with('}'))
        {
            break;
        }
        if text.contains("\r\n\r\n") && !text.starts_with("HTTP/1.1 200") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    (head.to_string(), body.to_string())
}

/// The JSON-RPC response in an SSE or JSON body.
fn message(body: &str) -> Value {
    let start = body.find("{\"jsonrpc\"").expect("a JSON-RPC message in the body");
    let mut de = serde_json::Deserializer::from_str(&body[start..]).into_iter::<Value>();
    de.next().unwrap().unwrap()
}

async fn open_session(port: u16) -> String {
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    let (head, _) = http(port, "POST", None, Some(&init)).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let session = head
        .lines()
        .find_map(|l| l.to_ascii_lowercase().starts_with("mcp-session-id:").then(|| l[15..].trim().to_string()))
        .expect("a session id");
    let (head, _) =
        http(port, "POST", Some(&session), Some(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})))
            .await;
    assert!(head.starts_with("HTTP/1.1 202"), "{head}");
    session
}

async fn call(port: u16, session: &str, id: i64, name: &str, arguments: Value) -> Value {
    let body =
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    let (_, body) = http(port, "POST", Some(session), Some(&body)).await;
    message(&body)
}

#[tokio::test]
async fn http_sessions_share_the_daemon_and_their_leases_end_with_them() {
    let engine = MemoryEngine::new();
    let mount = Arc::new(McpHttp::new(SocketAddr::from(([127, 0, 0, 1], 0))));
    let d = TestDaemon::start_with(engine.clone(), vec![mount.clone() as Arc<dyn HttpMount>]);
    assert!(d.client().await.welcome().has(capability::MCP_HTTP));
    eventually("the mount to listen", || mount.local_addr().is_some()).await;
    let port = mount.local_addr().unwrap().port();

    let one = open_session(port).await;
    let two = open_session(port).await;
    let reply = call(port, &one, 2, "lease", json!({"owner": "http-agent"})).await;
    let out = &reply["result"]["structuredContent"];
    assert_eq!(out["owner"], "http-agent", "{reply}");
    let udid = out["udid"].as_str().unwrap().to_string();
    let reply = call(port, &two, 2, "lease", json!({})).await;
    assert!(reply["result"]["structuredContent"]["udid"].is_string(), "{reply}");

    // Two sessions, two daemon connections.
    let leases = engine.leases();
    let connections: std::collections::BTreeSet<u64> = leases
        .iter()
        .filter_map(|l| match l.bound_to {
            BoundTo::Connection { connection, client: ClientKind::Mcp, .. } => Some(connection),
            _ => None,
        })
        .collect();
    assert_eq!(connections.len(), 2, "{leases:?}");

    // A socket client sees the session's lease.
    let listed = d.client().await.leases(Default::default()).await.unwrap();
    assert!(listed.leases.iter().any(|l| l.lease.udid == udid));

    // Tools without a daemon request run in the daemon's process.
    let reply = call(port, &one, 3, "catalog", json!({})).await;
    assert!(reply["result"]["structuredContent"]["categories"].is_array(), "{reply}");

    // Ending session one ends its lease only.
    let (head, _) = http(port, "DELETE", Some(&one), None).await;
    assert!(head.starts_with("HTTP/1.1 2"), "{head}");
    eventually("session one's lease to end", || engine.leases().iter().all(|l| l.lease.udid != udid)).await;
    assert_eq!(engine.leases().len(), 1);
    d.stop();
}

#[test]
fn mcp_http_listens_on_loopback() {
    let mount = mcp_http(DEFAULT_PORT);
    assert_eq!(mount.name(), "mcp-http");
    assert_eq!(mount.capability(), Some(capability::MCP_HTTP));
}
