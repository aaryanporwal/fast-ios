//! Every command the CLI dispatches has per-command help (clap's, from the
//! command table), and the front end's other output still matches the
//! Swift goldens where it was kept (tests/golden/swift).

mod common;

use std::collections::BTreeSet;
use std::path::PathBuf;

use common::{run, run_env};

/// Command names dispatch matches on (`"name" =>` arms in app.rs), plus
/// every MCP tool, so a new command fails this test until it has help.
fn dispatched() -> BTreeSet<String> {
    let source = std::fs::read_to_string(common::repo().join("crates/fios-cli/src/app.rs")).unwrap();
    let mut names: BTreeSet<String> = fios_cli::tools::names().into_iter().map(String::from).collect();
    for line in source.lines() {
        let text = line.trim();
        if !text.starts_with('"') || !text.contains("=>") {
            continue;
        }
        let head = text.split("=>").next().unwrap_or("");
        let head = head.split(" if ").next().unwrap_or("");
        for part in head.split('|') {
            let word = part.trim().trim_matches('"');
            if word.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
                && word.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c == '-')
            {
                names.insert(word.to_string());
            }
        }
    }
    // Not user commands: help itself, and the hidden ones (checked below).
    for hidden in ["help", "_agent", "_after-update", "daemon", "events", "analytics"] {
        names.remove(hidden);
    }
    // The lane tools are the subcommands of `fast-ios lane`.
    names.retain(|n| !n.starts_with("lane_"));
    names
}

#[test]
fn every_dispatched_command_is_in_the_help_table_and_help_prints_it() {
    let commands = dispatched();
    assert!(commands.len() >= 15, "parsed {} commands from app.rs; the parser is broken", commands.len());

    let listing = run(&["help", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&listing.out).expect("help --json is JSON");
    let with_help: BTreeSet<String> =
        json["helpCommands"].as_array().unwrap().iter().filter_map(|v| v.as_str().map(String::from)).collect();
    let missing: Vec<&String> = commands.difference(&with_help).collect();
    assert!(missing.is_empty(), "no per-command help (add a spec entry): {missing:?}");

    for command in commands.intersection(&with_help) {
        let r = run(&[command, "--help"]);
        assert_eq!(r.status, 0, "`fast-ios {command} --help` exited {}: {}", r.status, r.err);
        assert!(!r.out.contains("unknown option") && !r.out.contains("has no option"), "{command}: {}", r.out);
        assert!(
            r.out.contains(&format!("Usage: fast-ios {command}")),
            "`fast-ios {command} --help` does not show its synopsis"
        );
        // `help <command>` prints the same; `-h` is the short form.
        assert_eq!(run(&["help", command]).out, r.out, "help {command}");
        let short = run(&[command, "-h"]);
        assert_eq!(short.status, 0);
        assert!(short.out.len() <= r.out.len(), "{command} -h is longer than --help");
    }
}

#[test]
fn hidden_commands_have_help_but_stay_out_of_the_listing() {
    let listing = run(&["help"]).out;
    for hidden in ["_agent", "_after-update", "daemon", "events", "analytics"] {
        let r = run(&[hidden, "--help"]);
        assert_eq!(r.status, 0, "{hidden}: {}", r.err);
        assert!(r.out.contains(&format!("Usage: fast-ios {hidden}")), "{hidden}: {}", r.out);
        assert!(!listing.contains(&format!("  {hidden} ")), "{hidden} is listed in `fast-ios help`");
    }
}

fn golden_dir() -> PathBuf {
    common::repo().join("tests/golden/swift")
}

/// The Swift binary was 0.4.2; this one is the Cargo version.
fn normalise(text: &str) -> String {
    text.replace("0.4.2", fios_cli::VERSION)
}

/// The exit code beside a golden file (`<file>.exit`), 0 when absent.
fn golden_exit(path: &std::path::Path) -> i32 {
    let mut exit = path.as_os_str().to_owned();
    exit.push(".exit");
    std::fs::read_to_string(exit).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0)
}

/// Compares the program's stdout and exit code with golden files; returns
/// how many it checked.
fn check_goldens(files: &[(PathBuf, Vec<String>)]) -> usize {
    let mut failures = Vec::new();
    for (path, args) in files {
        let expected = normalise(&std::fs::read_to_string(path).unwrap());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let r = run_env(&args, &[]);
        if r.out != expected || r.status != golden_exit(path) {
            failures.push(format!(
                "{} (fast-ios {}), exit {} (golden {}):\n{}",
                path.display(),
                args.join(" "),
                r.status,
                golden_exit(path),
                pretty_assertions::StrComparison::new(&expected, &r.out)
            ));
        }
    }
    assert!(failures.is_empty(), "{} of {} golden files differ:\n{}", failures.len(), files.len(), failures.join("\n"));
    files.len()
}

/// The help texts, as reviewable snapshots (crates/fios-cli/tests/snapshots).
/// After a change to the command table: `INSTA_UPDATE=always cargo test -p fios-cli --test cli_help`.
#[test]
fn help_texts() {
    let version = |text: String| text.replace(fios_cli::VERSION, "X.Y.Z");
    insta::assert_snapshot!("help", version(run(&["help"]).out));
    let listing = run(&["help", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&listing.out).unwrap();
    for command in json["helpCommands"].as_array().unwrap().iter().filter_map(|v| v.as_str()) {
        insta::assert_snapshot!(format!("help-{command}"), version(run(&[command, "--help"]).out));
    }
}

/// Golden output of commands that need no engine: version and help --json.
#[test]
fn front_end_output_matches_the_swift_golden_files() {
    let dir = golden_dir();
    if !dir.exists() {
        eprintln!("no golden files at {} yet; skipped", dir.display());
        return;
    }
    let w = |args: &[&str]| args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let cases: Vec<(PathBuf, Vec<String>)> = vec![
        (dir.join("text/version.txt"), w(&["--version"])),
        (dir.join("json/version.json"), w(&["--version", "--json"])),
        (dir.join("json/help.json"), w(&["help", "--json"])),
    ];
    let present: Vec<(PathBuf, Vec<String>)> = cases.into_iter().filter(|(p, _)| p.exists()).collect();
    check_goldens(&present);
}
