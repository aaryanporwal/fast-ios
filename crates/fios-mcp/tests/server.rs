//! The MCP server end to end over an in-process pipe: the handshake, the
//! tool list against the Swift golden, calls, errors, concurrency,
//! cancellation, progress and resources. Ported from tests/mcp-client.ts
//! where it applies (no simulator here: the backend is scripted).

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use fios_mcp::resources::{LAST_SCREENSHOT_URI, LOGS_URI, SIMULATORS_URI, Screenshot, simulator_log_uri};
use fios_mcp::schema::validate;
use fios_mcp::server::{INSTRUCTIONS, SERVER_VERSION};
use fios_mcp::{ServeOptions, StubBackend};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn tool_text(reply: &Value) -> Value {
    let text = reply["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("text content: {reply}"));
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn initialize_echoes_a_supported_version_and_says_who_it_is() {
    let mut c = Client::start(Arc::new(StubBackend::new())).await;
    let reply = c.initialize("2025-06-18").await;
    let r = &reply["result"];
    assert_eq!(r["protocolVersion"], "2025-06-18");
    assert_eq!(r["serverInfo"], json!({"name": "fast-ios", "title": "fast-ios", "version": SERVER_VERSION}));
    assert_eq!(r["capabilities"]["tools"], json!({"listChanged": false}));
    assert_eq!(r["capabilities"]["resources"], json!({"subscribe": true, "listChanged": true}));
    assert_eq!(r["instructions"], INSTRUCTIONS);

    let ping = c.request("ping", json!({})).await;
    assert_eq!(ping["result"], json!({}), "ping returns {{}} and the notification got no reply");
}

#[tokio::test]
async fn initialize_falls_back_to_the_newest_version() {
    let mut c = Client::start(Arc::new(StubBackend::new())).await;
    let reply = c.initialize("1999-01-01").await;
    assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
}

/// The initialize result matches Swift's, field for field, except for the
/// resources capability the Swift server did not have.
#[tokio::test]
async fn initialize_matches_the_swift_golden() {
    let files = golden_files("json", "mcp-initialize");
    if files.is_empty() {
        let _ = golden("json/mcp-initialize.json");
        return;
    }
    for (name, golden) in files {
        let expected = golden.get("result").cloned().unwrap_or(golden);
        let asked = expected["protocolVersion"].as_str().unwrap_or("2025-06-18").to_string();
        let mut c = Client::start(Arc::new(StubBackend::new())).await;
        let mut got = c.initialize(&asked).await["result"].clone();
        got["capabilities"].as_object_mut().unwrap().remove("resources");
        assert_eq!(got, expected, "{name}");
    }
}

/// The raw Swift reply stream (initialize, then tools/list), message for
/// message, the resources capability aside.
#[tokio::test]
async fn replies_match_the_swift_transcript() {
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/swift/json/mcp-transcript.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        let _ = golden("json/mcp-transcript.jsonl");
        return;
    };
    let expected: Vec<Value> =
        text.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect();
    let mut c = Client::start(Arc::new(StubBackend::new())).await;
    let mut got = vec![c.initialize("2025-06-18").await];
    got.push(c.request("tools/list", json!({})).await);
    got[0]["result"]["capabilities"].as_object_mut().unwrap().remove("resources");
    assert_eq!(got.len(), expected.len());
    for (g, e) in got.iter().zip(&expected) {
        assert_eq!(g, e);
    }
}

fn golden_tools(golden: Value) -> Value {
    if let Some(t) = golden.pointer("/result/tools") {
        return t.clone();
    }
    if let Some(t) = golden.get("tools") {
        return t.clone();
    }
    golden
}

#[tokio::test]
async fn tools_list_matches_the_swift_golden() {
    let mut c = Client::ready(Arc::new(StubBackend::new())).await;
    let reply = c.request("tools/list", json!({})).await;
    let tools = reply["result"]["tools"].clone();
    let list = tools.as_array().unwrap();
    assert_eq!(list.len(), 23);
    for t in list {
        assert!(t["description"].as_str().unwrap().len() > 20, "{t}");
        assert_eq!(t["inputSchema"]["type"], "object", "{t}");
        assert_eq!(t["outputSchema"]["type"], "object", "{t}");
    }
    assert!(reply["result"].get("nextCursor").is_none());
    if let Some(golden) = golden("mcp-tools-list.json") {
        let expected = golden_tools(golden);
        let expected = expected.as_array().expect("the golden is a list of tools");
        assert_eq!(list.len(), expected.len());
        for (got, want) in list.iter().zip(expected) {
            assert_eq!(got, want, "tool {}", want["name"]);
        }
    }
}

#[tokio::test]
async fn a_tool_without_an_engine_is_an_error_result() {
    let mut c = Client::ready(Arc::new(StubBackend::new())).await;
    let reply = c.call("doctor", json!({})).await;
    assert_eq!(reply["result"]["isError"], true);
    assert!(reply["result"].get("structuredContent").is_none());
    let e = tool_text(&reply);
    assert_eq!(e["schemaVersion"], 1);
    assert_eq!(e["error"]["code"], "internal");
    assert!(e["error"]["nextStep"].is_string());
}

#[tokio::test]
async fn bad_arguments_and_unknown_tools() {
    let mut c = Client::ready(Arc::new(StubBackend::new())).await;

    // mcp-client.ts: slim with a missing simulator and a non-boolean boot.
    let bad = c.call("slim", json!({"boot": "yes"})).await;
    assert_eq!(bad["result"]["isError"], true);
    let e = tool_text(&bad);
    assert_eq!(e["error"], json!({"code": "invalid_arguments", "message": "arguments.simulator is required."}));

    let bad = c.call("slim", json!({"simulator": "x", "boot": "yes"})).await;
    assert_eq!(tool_text(&bad)["error"]["message"], "arguments.boot must be boolean.");
    let bad = c.call("status", json!({"nope": 1})).await;
    assert_eq!(tool_text(&bad)["error"]["message"], "arguments.nope is not a known field.");
    let bad = c.call("heal", json!({"simulator": "x", "app": "y", "seconds": 1.5})).await;
    assert_eq!(tool_text(&bad)["error"]["message"], "arguments.seconds must be integer.");

    let unknown = c.call("no_such_tool", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32602);
    assert_eq!(unknown["error"]["message"], "Unknown tool: no_such_tool.");

    let nomethod = c.request("no/such/method", json!({})).await;
    assert_eq!(nomethod["error"]["code"], -32601);
}

#[tokio::test]
async fn results_carry_the_same_json_as_text_and_structured_content() {
    let (backend, _started) = FakeBackend::new();
    let mut c = Client::ready(backend).await;
    let reply = c.request("tools/list", json!({})).await;
    let tools = reply["result"]["tools"].as_array().unwrap().clone();
    let schema_of = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap()["outputSchema"].clone();

    for (name, args) in [("leases", json!({})), ("shot", json!({"app": "/tmp/App.app", "noTree": true}))] {
        let reply = c.call(name, args).await;
        let r = &reply["result"];
        assert_eq!(r["isError"], false, "{reply}");
        assert_eq!(r["content"][0]["type"], "text");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), r["structuredContent"]);
        // Compact, sorted keys, unescaped slashes: fios_core::json.
        assert_eq!(text, fios_core::json::to_string(&r["structuredContent"]).unwrap());
        validate(&r["structuredContent"], &schema_of(name), "$").unwrap();
    }
    let shot = c.call("shot", json!({"app": "/tmp/App.app"})).await;
    assert!(shot["result"]["content"][0]["text"].as_str().unwrap().contains("\"a/b\""));
}

#[tokio::test]
async fn the_device_set_comes_from_the_call_else_the_server() {
    let (backend, _started) = FakeBackend::new();
    let options = ServeOptions { device_set: Some("/sets/server".into()) };
    let mut c = Client::start_with(backend, options).await;
    c.initialize("2025-06-18").await;
    let r = c.call("status", json!({})).await;
    assert_eq!(r["result"]["structuredContent"]["deviceSet"], "/sets/server");
    let r = c.call("status", json!({"deviceSet": "/sets/call"})).await;
    assert_eq!(r["result"]["structuredContent"]["deviceSet"], "/sets/call");
}

/// A slow shot must not hold up a leases call.
#[tokio::test]
async fn requests_run_at_the_same_time() {
    let (backend, mut started) = FakeBackend::new();
    backend.hold_shot.store(true, Ordering::SeqCst);
    let mut c = Client::ready(backend.clone()).await;

    let shot = c.send_request("tools/call", json!({"name": "shot", "arguments": {"app": "/tmp/App.app"}})).await;
    assert_eq!(started.recv().await, Some("shot"));
    let leases = c.send_request("tools/call", json!({"name": "leases", "arguments": {}})).await;

    let first = c.next().await;
    assert_eq!(first["id"], leases, "leases answered while shot was still running: {first}");
    assert_eq!(first["result"]["structuredContent"], leases_output());

    backend.release_shot.notify_one();
    let reply = c.response(shot).await;
    assert_eq!(reply["result"]["structuredContent"], shot_output());
}

/// notifications/cancelled drops the tool's future.
#[tokio::test]
async fn cancelling_a_call_drops_its_future() {
    let (backend, mut started) = FakeBackend::new();
    let (tx, mut dropped) = tokio::sync::mpsc::unbounded_channel();
    *backend.heal_dropped_tx.lock().unwrap() = Some(tx);
    let mut c = Client::ready(backend.clone()).await;

    let id = c
        .send_request("tools/call", json!({"name": "heal", "arguments": {"simulator": "x", "app": "y", "seconds": 60}}))
        .await;
    assert_eq!(started.recv().await, Some("heal"));
    assert!(!backend.heal_dropped.load(Ordering::SeqCst));

    c.notify("notifications/cancelled", Some(json!({"requestId": id, "reason": "user stopped it"}))).await;
    tokio::time::timeout(WAIT, dropped.recv()).await.expect("the heal future was dropped");
    assert!(backend.heal_dropped.load(Ordering::SeqCst));

    // The server keeps serving, and sends no answer for the cancelled call.
    let reply = c.call("leases", json!({})).await;
    assert_eq!(reply["result"]["isError"], false);
    let late = c.drain(Duration::from_millis(200)).await;
    assert!(late.iter().all(|m| m["id"] != id), "no response to a cancelled request: {late:?}");
}

/// Cancelling kills the child processes the tool started through fios-host.
#[cfg(unix)]
#[tokio::test]
async fn cancelling_a_call_kills_its_processes() {
    let (backend, mut started) = FakeBackend::new();
    let pid_file = backend.pid_file.clone();
    let mut c = Client::ready(backend.clone()).await;

    let id = c.send_request("tools/call", json!({"name": "run", "arguments": {"app": "/tmp/App.app"}})).await;
    assert_eq!(started.recv().await, Some("run"));
    let mut pid = None;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&pid_file)
            && let Ok(p) = text.trim().parse::<u32>()
        {
            pid = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pid = pid.expect("the child wrote its pid");
    let _ = std::fs::remove_file(&pid_file);
    assert!(alive(pid), "sleep {pid} is running");

    c.notify("notifications/cancelled", Some(json!({"requestId": id}))).await;
    let mut gone = false;
    for _ in 0..250 {
        if !alive(pid) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone, "sleep {pid} was killed when the call was cancelled");
}

/// Running and not a zombie. Linux has /proc; elsewhere ask ps.
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let stat = std::path::PathBuf::from(format!("/proc/{pid}/stat"));
    if std::path::Path::new("/proc/self/stat").exists() {
        return match std::fs::read_to_string(stat) {
            Ok(s) => s.rsplit(')').next().and_then(|rest| rest.split_whitespace().next()) != Some("Z"),
            Err(_) => false,
        };
    }
    // macOS: no /proc. A process that cannot be signalled is gone; this
    // only runs in tests, through fios-host like everything else.
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            let s = s.trim();
            !s.is_empty() && !s.starts_with('Z')
        }
        Err(_) => false,
    }
}

#[tokio::test]
async fn long_tools_report_progress_before_the_result() {
    let (backend, _started) = FakeBackend::new();
    let mut c = Client::ready(backend).await;
    let id = c
        .send_request(
            "tools/call",
            json!({"name": "shot", "arguments": {"app": "/tmp/App.app"}, "_meta": {"progressToken": "shot-1"}}),
        )
        .await;
    let mut progress = Vec::new();
    loop {
        let m = c.next().await;
        if m["id"] == id {
            assert_eq!(m["result"]["isError"], false);
            break;
        }
        assert_eq!(m["method"], "notifications/progress", "{m}");
        assert_eq!(m["params"]["progressToken"], "shot-1");
        progress.push(m["params"].clone());
    }
    let messages: Vec<&str> = progress.iter().map(|p| p["message"].as_str().unwrap()).collect();
    assert_eq!(messages, ["Booting the simulator", "Installing the app", "Launching the app", "Reading the screen"]);
    let values: Vec<f64> = progress.iter().map(|p| p["progress"].as_f64().unwrap()).collect();
    assert!(values.windows(2).all(|w| w[1] > w[0]), "progress increases: {values:?}");

    // Without a token, no progress notifications.
    let reply = c.call("shot", json!({"app": "/tmp/App.app"})).await;
    assert_eq!(reply["result"]["isError"], false);
    assert!(c.backlog.iter().all(|m| m["method"] != "notifications/progress"), "{:?}", c.backlog);
}

#[tokio::test]
async fn resources_list_read_and_subscribe() {
    let (backend, _started) = FakeBackend::new();
    let hub = backend.hub.clone();
    let mut c = Client::ready(backend).await;

    let list = c.request("resources/list", json!({})).await;
    let uris: Vec<&str> =
        list["result"]["resources"].as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap()).collect();
    assert_eq!(uris, [SIMULATORS_URI, LOGS_URI, LAST_SCREENSHOT_URI]);
    let templates = c.request("resources/templates/list", json!({})).await;
    assert_eq!(templates["result"]["resourceTemplates"][0]["uriTemplate"], "fast-ios://simulators/{udid}/log");

    let read = c.request("resources/read", json!({"uri": SIMULATORS_URI})).await;
    let content = &read["result"]["contents"][0];
    assert_eq!(content["mimeType"], "application/json");
    let status: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
    assert_eq!(status["simulators"], json!([]));

    let missing = c.request("resources/read", json!({"uri": "fast-ios://nope"})).await;
    assert_eq!(missing["error"]["code"], -32002);

    // Subscribed: updates arrive. Not subscribed: nothing.
    let sub = c.request("resources/subscribe", json!({"uri": LOGS_URI})).await;
    assert_eq!(sub["result"], json!({}));
    hub.set_simulators(json!({"schemaVersion": 1, "deviceSet": null, "simulators": [{"udid": "U1"}]}));
    hub.log("leased U1");
    let n = c.notification("notifications/resources/updated").await;
    assert_eq!(n["params"]["uri"], LOGS_URI);
    let rest = c.drain(Duration::from_millis(200)).await;
    assert!(rest.iter().all(|m| m["params"]["uri"] != SIMULATORS_URI), "{rest:?}");
    let read = c.request("resources/read", json!({"uri": LOGS_URI})).await;
    assert_eq!(read["result"]["contents"][0]["text"], "leased U1\n");

    // A new simulator log changes the list.
    hub.log_simulator("U2", "booted");
    c.notification("notifications/resources/list_changed").await;
    let list = c.request("resources/list", json!({})).await;
    assert_eq!(list["result"]["resources"].as_array().unwrap().len(), 4);
    let read = c.request("resources/read", json!({"uri": simulator_log_uri("U2")})).await;
    assert_eq!(read["result"]["contents"][0]["text"], "booted\n");

    // The last screenshot: JSON, then the PNG as base64. (Drop the logs
    // update the simulator log line caused first.)
    c.drain(Duration::from_millis(100)).await;
    c.request("resources/subscribe", json!({"uri": LAST_SCREENSHOT_URI})).await;
    hub.set_screenshot(Screenshot { result: shot_output(), png: Some(vec![0x89, b'P', b'N', b'G']) });
    let n = c.notification("notifications/resources/updated").await;
    assert_eq!(n["params"]["uri"], LAST_SCREENSHOT_URI);
    let read = c.request("resources/read", json!({"uri": LAST_SCREENSHOT_URI})).await;
    let parts = read["result"]["contents"].as_array().unwrap();
    assert_eq!(parts[1], json!({"uri": LAST_SCREENSHOT_URI, "mimeType": "image/png", "blob": "iVBORw=="}));

    let unsub = c.request("resources/unsubscribe", json!({"uri": LOGS_URI})).await;
    assert_eq!(unsub["result"], json!({}));
    hub.log("released U1");
    let rest = c.drain(Duration::from_millis(200)).await;
    assert!(rest.is_empty(), "no updates after unsubscribe: {rest:?}");

    let bad = c.request("resources/subscribe", json!({"uri": "file:///etc/passwd"})).await;
    assert_eq!(bad["error"]["code"], -32002);
}

#[tokio::test]
async fn nothing_but_protocol_messages_on_the_pipe() {
    let (backend, _started) = FakeBackend::new();
    let mut c = Client::ready(backend).await;
    for name in ["status", "catalog", "leases", "doctor"] {
        c.call(name, json!({})).await;
    }
    // Every line parsed as JSON-RPC (Client::read panics otherwise).
    for m in c.drain(Duration::from_millis(100)).await {
        assert_eq!(m["jsonrpc"], "2.0");
    }
}
