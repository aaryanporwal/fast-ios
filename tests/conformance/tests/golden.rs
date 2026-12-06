//! The binary at FASTIOS_BIN against the Swift 0.4.2 golden files in
//! tests/golden/swift (how each was captured: CAPTURE-NOTES.txt there; which
//! command and how it is compared: tests/conformance/cases.txt).

use std::collections::BTreeMap;

use fios_conformance::cases::stale_manifest_keys;
use fios_conformance::{
    Failures, Mcp, Mode, Sandbox, all_cases, cases, json_shape_diff, json_value_diff, line_diff, normalize_text,
    normalize_value, parse_json, read, rpc_result, run_case, setup, vars,
};
use serde_json::{Value, json};

/// cases.txt names only golden files that exist.
#[test]
fn every_manifest_entry_has_a_golden_file() {
    let Some((_, golden)) = setup("every_manifest_entry_has_a_golden_file") else { return };
    let stale = stale_manifest_keys(&golden);
    assert!(
        stale.is_empty(),
        "tests/conformance/cases.txt names files that are not in {}: {stale:?}",
        golden.display()
    );
}

/// Every help page, word for word once version strings are normalised.
#[test]
fn help_pages_match() {
    text_cases("help_pages_match", "help");
}

/// Text output (no --json): word for word once machine details are
/// normalised, for the commands whose output does not depend on the Mac.
#[test]
fn text_outputs_match() {
    text_cases("text_outputs_match", "text");
}

fn text_cases(test: &str, dir: &str) {
    let Some((bin, golden)) = setup(test) else { return };
    let vars = vars(&bin);
    let cases = cases(&golden, dir);
    let mut failures = Failures::default();
    let mut compared = 0;
    for case in cases.iter().filter(|c| matches!(c.mode, Mode::Exact | Mode::Lines)) {
        let (sandbox, out) = match run_case(&bin, &golden, case, &vars) {
            Ok(r) => r,
            Err(skip) => {
                eprintln!("conformance: {skip}");
                continue;
            }
        };
        compared += 1;
        let want = normalize_text(&read(&case.file));
        let got = normalize_text(&sandbox.scrub(&out.stdout));
        let same = match case.mode {
            Mode::Lines => sorted_lines(&want) == sorted_lines(&got),
            _ => want == got,
        };
        if !same {
            failures.push(&case.key, format!("`{}`:\n{}", case.shown(), line_diff(&want, &got)));
        }
    }
    failures.check(test, compared);
}

fn sorted_lines(s: &str) -> Vec<&str> {
    let mut v: Vec<&str> = s.lines().collect();
    v.sort_unstable();
    v
}

/// JSON output: equal values for the commands whose output does not depend
/// on the Mac, the same keys and types for the rest.
#[test]
fn json_outputs_match() {
    let Some((bin, golden)) = setup("json_outputs_match") else { return };
    let vars = vars(&bin);
    let mut failures = Failures::default();
    let mut compared = 0;
    for case in cases(&golden, "json").iter().filter(|c| matches!(c.mode, Mode::JsonExact | Mode::Shape)) {
        let (sandbox, out) = match run_case(&bin, &golden, case, &vars) {
            Ok(r) => r,
            Err(skip) => {
                eprintln!("conformance: {skip}");
                continue;
            }
        };
        compared += 1;
        let want = normalize_value(&parse_json(&read(&case.file), &case.key));
        let Ok(got) = serde_json::from_str::<Value>(sandbox.scrub(&out.stdout).trim()) else {
            failures.push(
                &case.key,
                format!("`{}`: stdout is not JSON:\n{}\nstderr:\n{}", case.shown(), out.stdout, out.stderr),
            );
            continue;
        };
        let got = normalize_value(&got);
        let diffs = match case.mode {
            Mode::JsonExact => json_value_diff(&want, &got),
            _ => json_shape_diff(&want, &got),
        };
        if !diffs.is_empty() {
            failures.push(&case.key, format!("`{}`:\n  {}", case.shown(), diffs.join("\n  ")));
        }
    }
    failures.check("JSON outputs", compared);
}

/// Every case with a `.exit` file exits with the same code.
#[test]
fn exit_codes_match() {
    let Some((bin, golden)) = setup("exit_codes_match") else { return };
    let vars = vars(&bin);
    let mut failures = Failures::default();
    let mut compared = 0;
    for case in all_cases(&golden).iter().filter(|c| c.mode != Mode::Skip) {
        let Some(want) = case.golden_exit() else { continue };
        let (_, out) = match run_case(&bin, &golden, case, &vars) {
            Ok(r) => r,
            Err(skip) => {
                eprintln!("conformance: {skip}");
                continue;
            }
        };
        compared += 1;
        if out.code != want {
            failures.push(
                &case.key,
                format!(
                    "`{}` exited {}, the golden file says {want}\nstderr: {}",
                    case.shown(),
                    out.code,
                    out.stderr.trim()
                ),
            );
        }
    }
    failures.check("exit codes", compared);
}

/// MCP over stdio: initialize against json/mcp-initialize.json, then
/// tools/list against mcp-tools-list.json (names, descriptions, input
/// properties and their types, required arguments, annotations).
#[test]
fn mcp_initialize_and_tools_list_match() {
    let Some((bin, golden)) = setup("mcp_initialize_and_tools_list_match") else { return };
    let mut mcp = Mcp::start(&bin);
    let init = mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "fios-conformance", "version": "1"}}),
    );
    let result = init.get("result").unwrap_or_else(|| panic!("initialize failed: {init}"));
    let want_init = parse_json(&read(&golden.join("json/mcp-initialize.json")), "json/mcp-initialize.json");
    let diffs = json_value_diff(&normalize_value(rpc_result(&want_init)), &normalize_value(result));
    // serverInfo.version is the MCP server's own version, not the app's.
    // The Rust server adds resources (fast-ios://simulators, logs, last shot).
    let diffs: Vec<_> = diffs
        .into_iter()
        .filter(|d| !d.starts_with("$.serverInfo.version") && d != "$.capabilities.resources: not in the golden file")
        .collect();
    assert!(diffs.is_empty(), "initialize differs:\n  {}", diffs.join("\n  "));
    mcp.notify("notifications/initialized");

    let list = mcp.request("tools/list", json!({}));
    let got_tools = list.get("result").unwrap_or_else(|| panic!("tools/list failed: {list}"));
    let want_tools = parse_json(&read(&golden.join("mcp-tools-list.json")), "mcp-tools-list.json");
    let (want, got) = (tool_map(rpc_result(&want_tools)), tool_map(got_tools));
    assert_eq!(got.keys().collect::<Vec<_>>(), want.keys().collect::<Vec<_>>(), "tool names differ");

    let mut failures = Failures::default();
    for (name, w) in &want {
        let g = &got[name];
        let text = |v: &Value| normalize_text(v.as_str().unwrap_or(""));
        if text(&w["description"]) != text(&g["description"]) {
            failures
                .push(name, format!("description:\n  golden: {}\n  here:   {}", w["description"], g["description"]));
        }
        if w.get("annotations") != g.get("annotations") {
            failures
                .push(name, format!("annotations:\n  golden: {}\n  here:   {}", w["annotations"], g["annotations"]));
        }
        let (ws, gs) = (&w["inputSchema"], &g["inputSchema"]);
        if props(ws) != props(gs) {
            failures
                .push(name, format!("inputSchema properties:\n  golden: {:?}\n  here:   {:?}", props(ws), props(gs)));
        }
        if required(ws) != required(gs) {
            failures.push(name, format!("required:\n  golden: {:?}\n  here:   {:?}", required(ws), required(gs)));
        }
    }
    failures.check("MCP tools", want.len());
}

fn tool_map(v: &Value) -> BTreeMap<String, Value> {
    let tools = v.get("tools").unwrap_or(v).as_array().unwrap_or_else(|| panic!("no tools array in {v}"));
    tools.iter().map(|t| (t["name"].as_str().unwrap_or_default().to_owned(), t.clone())).collect()
}

/// Property name to JSON type (null when the schema gives none).
fn props(schema: &Value) -> BTreeMap<String, Value> {
    schema["properties"]
        .as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.get("type").cloned().unwrap_or(Value::Null))).collect())
        .unwrap_or_default()
}

fn required(schema: &Value) -> Vec<String> {
    let mut r: Vec<String> = schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    r.sort();
    r
}

/// The Swift release's state folder (state/app-support) is readable: with
/// FASTIOS_STATE_DIR at a copy of it, `status --json` and the commands that
/// read the lease, repair and template files print no error.
#[test]
fn old_state_files_are_readable() {
    let Some((bin, golden)) = setup("old_state_files_are_readable") else { return };
    assert!(golden.join("state/app-support").is_dir(), "no state/app-support in {}", golden.display());
    let sandbox = Sandbox::with_golden_state(&bin, &golden);
    let commands: [&[&str]; 4] = [
        &["status", "--json"],
        &["leases", "--json", "--set", "{set}"],
        &["repairs", "--json"],
        &["template", "--json"],
    ];
    for args in commands {
        let out = sandbox.run(args);
        let v: Value = serde_json::from_str(out.stdout.trim()).unwrap_or_else(|e| {
            panic!("`{}`: stdout is not JSON ({e}):\n{}\nstderr: {}", args.join(" "), out.stdout, out.stderr)
        });
        assert!(v.get("error").is_none() && out.code == 0, "`{}` exited {}: {v}", args.join(" "), out.code);
    }
}
