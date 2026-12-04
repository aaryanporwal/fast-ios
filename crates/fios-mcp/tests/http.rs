//! MCP over Streamable HTTP, as the daemon serves it.
#![cfg(feature = "http")]

use std::sync::Arc;
use std::time::Duration;

use fios_mcp::{ServeOptions, StubBackend};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// One HTTP/1.1 POST; returns the head and the body as text.
async fn post(port: u16, session: Option<&str>, body: &Value) -> (String, String) {
    let body = serde_json::to_string(body).unwrap();
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n",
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
        // A whole message, not a read that happens to end on a brace.
        if text.contains("\"jsonrpc\"") && text.contains("\"id\"") && has_whole_message(&text) {
            break;
        }
        if text.contains("\r\n\r\n") && text.starts_with("HTTP/1.1 202") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    (head.to_string(), body.to_string())
}

/// The body after the headers holds one complete JSON object.
fn has_whole_message(text: &str) -> bool {
    let Some((_, body)) = text.split_once("\r\n\r\n") else { return false };
    let Some(start) = body.find("{\"") else { return false };
    serde_json::Deserializer::from_str(&body[start..]).into_iter::<Value>().next().is_some_and(|r| r.is_ok())
}

/// The first JSON-RPC message in an SSE or JSON body.
fn message(body: &str) -> Value {
    let start = body.find("{\"").expect("a JSON object in the body");
    let mut de = serde_json::Deserializer::from_str(&body[start..]).into_iter::<Value>();
    de.next().unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initialize_list_and_call_over_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let cancel = CancellationToken::new();
    let server = tokio::spawn(fios_mcp::http::serve_listener(
        Arc::new(StubBackend::new()),
        ServeOptions::default(),
        listener,
        cancel.clone(),
    ));

    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}});
    let (head, body) = post(port, None, &init).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let session = head
        .lines()
        .find_map(|l| l.to_ascii_lowercase().starts_with("mcp-session-id:").then(|| l[15..].trim().to_string()))
        .expect("a session id");
    let reply = message(&body);
    assert_eq!(reply["result"]["serverInfo"]["name"], "fast-ios");
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");

    let (head, _) = post(port, Some(&session), &json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
    assert!(head.starts_with("HTTP/1.1 202"), "{head}");

    let (_, body) = post(port, Some(&session), &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).await;
    assert_eq!(message(&body)["result"]["tools"].as_array().unwrap().len(), 23);

    let call = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "slim", "arguments": {}}});
    let (_, body) = post(port, Some(&session), &call).await;
    let reply = message(&body);
    assert_eq!(reply["result"]["isError"], true);

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), server).await.expect("server stopped").unwrap().unwrap();
}
