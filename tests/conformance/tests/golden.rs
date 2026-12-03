//! The binary at FASTIOS_BIN against the Swift 0.4.2 golden files.

use fios_conformance::{
    Failures, Mcp, Sandbox, cases, copy_tree, json_shape_diff, line_diff, normalize_text, normalize_value, parse_json,
    read, rpc_result, setup,
};
use serde_json::{Value, json};

/// Every help page, word for word once version strings are normalised.
#[test]
fn help_pages_match() {
    let Some((bin, golden)) = setup("help_pages_match") else { return };
    let cases = cases(&golden, "help", "txt");
    let mut failures = Failures::default();
    for case in &cases {
        let sandbox = Sandbox::new(&bin);
        let out = sandbox.run(&case.args());
        let (want, got) = (normalize_text(&read(&case.file)), normalize_text(&sandbox.scrub(&out.stdout)));
        if want != got {
            failures.push(&case.key, format!("`fast-ios {}`:\n{}", case.args.join(" "), line_diff(&want, &got)));
        }
    }
    failures.check("help pages", cases.len());
}

/// Text output (no --json), word for word once machine details are
/// normalised.
#[test]
fn text_outputs_match() {
    let Some((bin, golden)) = setup("text_outputs_match") else { return };
    let mut cases = cases(&golden, "text", "txt");
    cases.extend(fios_conformance::cases(&golden, "text", "out"));
    if cases.is_empty() {
        eprintln!("conformance: text_outputs_match: no text/ golden files");
        return;
    }
    let mut failures = Failures::default();
    for case in &cases {
        let sandbox = Sandbox::new(&bin);
        let out = sandbox.run(&case.args());
        let (want, got) = (normalize_text(&read(&case.file)), normalize_text(&sandbox.scrub(&out.stdout)));
        if want != got {
            failures.push(&case.key, format!("`fast-ios {}`:\n{}", case.args.join(" "), line_diff(&want, &got)));
        }
    }
    failures.check("text outputs", cases.len());
}

/// JSON output: the same keys and types, and the same values where they are
/// a contract (schemaVersion, error codes).
#[test]
fn json_outputs_match_by_shape() {
    let Some((bin, golden)) = setup("json_outputs_match_by_shape") else { return };
    let cases = cases(&golden, "json", "json");
    let mut failures = Failures::default();
    for case in &cases {
        let sandbox = Sandbox::new(&bin);
        let out = sandbox.run(&case.args());
        let want = parse_json(&read(&case.file), &case.key);
        let Ok(got) = serde_json::from_str::<Value>(out.stdout.trim()) else {
            failures.push(&case.key, format!("stdout is not JSON:\n{}\nstderr:\n{}", out.stdout, out.stderr));
            continue;
        };
        let diffs = json_shape_diff(&normalize_value(&want), &normalize_value(&got));
        if !diffs.is_empty() {
            failures.push(&case.key, format!("`fast-ios {}`:\n  {}", case.args.join(" "), diffs.join("\n  ")));
        }
    }
    failures.check("JSON outputs", cases.len());
}

/// Every `<file>.exit` next to a golden output: the same exit code.
#[test]
fn exit_codes_match() {
    let Some((bin, golden)) = setup("exit_codes_match") else { return };
    let mut all = Vec::new();
    for (dir, ext) in [("help", "txt"), ("json", "json"), ("text", "txt"), ("text", "out")] {
        all.extend(cases(&golden, dir, ext).into_iter().filter_map(|c| c.golden_exit().map(|e| (c, e))));
    }
    // `.exit` files with no output beside them (commands that print nothing).
    for dir in ["help", "json", "text", "exit", "."] {
        for file in fios_conformance::files(&golden.join(dir), "exit") {
            let has_output = ["txt", "json", "out"].iter().any(|e| file.with_extension(e).is_file());
            if has_output {
                continue;
            }
            let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let key = if dir == "." { stem } else { format!("{dir}/{stem}") };
            let args = fios_conformance::cases::manifest()
                .get(&key)
                .cloned()
                .unwrap_or_else(|| panic!("no command line for {key}.exit: add it to tests/conformance/cases.txt"));
            let code = fios_conformance::read_exit(&file);
            all.push((fios_conformance::Case { key, file, args }, code));
        }
    }
    let mut failures = Failures::default();
    for (case, want) in &all {
        let out = Sandbox::new(&bin).run(&case.args());
        if out.code != *want {
            failures.push(
                &case.key,
                format!(
                    "`fast-ios {}` exited {}, the golden file says {want}\nstderr: {}",
                    case.args.join(" "),
                    out.code,
                    out.stderr.trim()
                ),
            );
        }
    }
    failures.check("exit codes", all.len());
}

/// MCP over stdio: initialize, then tools/list, against mcp-tools-list.json
/// (and mcp-initialize.json when it is there).
#[test]
fn mcp_initialize_and_tools_list_match() {
    let Some((bin, golden)) = setup("mcp_initialize_and_tools_list_match") else { return };
    let tools_file = golden.join("mcp-tools-list.json");
    assert!(tools_file.is_file(), "no {}", tools_file.display());
    let want_tools = parse_json(&read(&tools_file), "mcp-tools-list.json");

    let mut mcp = Mcp::start(&bin);
    let init = mcp.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "fios-conformance", "version": "1"}}),
    );
    let result = init.get("result").unwrap_or_else(|| panic!("initialize failed: {init}"));
    assert_eq!(result["protocolVersion"], "2025-06-18", "the server must accept the client's protocol version");
    assert_eq!(result["serverInfo"]["name"], "fast-ios");
    assert!(result["capabilities"]["tools"].is_object(), "no tools capability: {result}");
    let init_file = golden.join("mcp-initialize.json");
    if init_file.is_file() {
        let want = parse_json(&read(&init_file), "mcp-initialize.json");
        let diffs = json_shape_diff(&normalize_value(rpc_result(&want)), &normalize_value(result));
        assert!(diffs.is_empty(), "initialize differs:\n  {}", diffs.join("\n  "));
    }
    mcp.notify("notifications/initialized");

    let list = mcp.request("tools/list", json!({}));
    let got_tools = list.get("result").unwrap_or_else(|| panic!("tools/list failed: {list}"));
    let (want, got) = (tool_map(rpc_result(&want_tools)), tool_map(got_tools));
    let want_names: Vec<&String> = want.keys().collect();
    let got_names: Vec<&String> = got.keys().collect();
    assert_eq!(got_names, want_names, "tool names differ");

    let mut failures = Failures::default();
    for (name, w) in &want {
        let g = &got[name];
        if normalize_text(w["description"].as_str().unwrap_or(""))
            != normalize_text(g["description"].as_str().unwrap_or(""))
        {
            failures
                .push(name, format!("description:\n  golden: {}\n  here:   {}", w["description"], g["description"]));
        }
        let (ws, gs) = (&w["inputSchema"], &g["inputSchema"]);
        let props = |s: &Value| -> Vec<(String, Value)> {
            s["properties"]
                .as_object()
                .map(|o| o.iter().map(|(k, v)| (k.clone(), v.get("type").cloned().unwrap_or(Value::Null))).collect())
                .unwrap_or_default()
        };
        if props(ws) != props(gs) {
            failures
                .push(name, format!("inputSchema properties:\n  golden: {:?}\n  here:   {:?}", props(ws), props(gs)));
        }
        let required = |s: &Value| -> Vec<String> {
            let mut r: Vec<String> = s["required"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            r.sort();
            r
        };
        if required(ws) != required(gs) {
            failures.push(name, format!("required:\n  golden: {:?}\n  here:   {:?}", required(ws), required(gs)));
        }
    }
    failures.check("MCP tools", want.len());
}

fn tool_map(v: &Value) -> std::collections::BTreeMap<String, Value> {
    let tools = v.get("tools").unwrap_or(v).as_array().unwrap_or_else(|| panic!("no tools array in {v}"));
    tools.iter().map(|t| (t["name"].as_str().unwrap_or_default().to_owned(), t.clone())).collect()
}

/// The Swift release's state files are readable: `status --json` with
/// FASTIOS_STATE_DIR at a copy of each state folder succeeds.
#[test]
fn old_state_files_are_readable() {
    let Some((bin, golden)) = setup("old_state_files_are_readable") else { return };
    let state = golden.join("state");
    assert!(state.is_dir(), "no {}", state.display());
    // state/ holds either the files of one state folder, or one folder per
    // scenario.
    let has_files = std::fs::read_dir(&state).into_iter().flatten().flatten().any(|e| e.path().is_file());
    let scenarios: Vec<std::path::PathBuf> = if has_files {
        vec![state.clone()]
    } else {
        let mut v: Vec<_> = std::fs::read_dir(&state)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        v.sort();
        v
    };
    let mut failures = Failures::default();
    for dir in &scenarios {
        let name = dir.strip_prefix(&golden).unwrap_or(dir).display().to_string();
        let sandbox = Sandbox::new(&bin);
        copy_tree(dir, &sandbox.state_dir());
        let out = sandbox.run(&["status", "--json", "--set", "{set}"]);
        match serde_json::from_str::<Value>(out.stdout.trim()) {
            Err(_) => failures.push(&name, format!("stdout is not JSON:\n{}\nstderr: {}", out.stdout, out.stderr)),
            Ok(v) if v.get("error").is_some() || out.code != 0 => {
                failures.push(&name, format!("`status --json` exited {}: {v}", out.code));
            }
            Ok(_) => {}
        }
    }
    failures.check("state folders", scenarios.len());
}
