//! The `--json` side of the CLI is a public interface: tools, their
//! arguments, how CLI words map onto them, and the error shape.

mod common;

use std::collections::BTreeMap;

use common::run;
use fios_cli::tools;

/// Every tool and its arguments (the published contract of 0.4.2).
fn contract() -> BTreeMap<&'static str, Vec<&'static str>> {
    BTreeMap::from([
        ("status", vec!["deviceSet"]),
        ("profile", vec!["app", "keep"]),
        ("slim", vec!["app", "boot", "deviceSet", "full", "keep", "simulator", "strict"]),
        ("off", vec!["boot", "deviceSet", "simulator"]),
        ("measure", vec!["deviceSet", "simulator"]),
        ("catalog", vec![]),
        (
            "lease",
            vec![
                "allowExisting",
                "app",
                "deviceSet",
                "deviceType",
                "environment",
                "full",
                "keep",
                "maxPressure",
                "needMb",
                "owner",
                "pid",
                "reserveMb",
                "runtime",
                "timeout",
                "ttl",
                "udid",
                "waitForMemory",
            ],
        ),
        ("release", vec!["deviceSet", "shutdown", "udid"]),
        ("leases", vec!["deviceSet"]),
        ("heal", vec!["app", "cooldown", "deviceSet", "maxRepairs", "seconds", "simulator"]),
        ("repairs", vec!["bundleId", "limit", "udid"]),
        (
            "shot",
            vec![
                "app",
                "build",
                "buildTimeout",
                "builtApp",
                "cleanStatusBar",
                "configuration",
                "deviceSet",
                "frame",
                "fresh",
                "grant",
                "jpeg",
                "maxWidth",
                "noRelaunch",
                "noSession",
                "noTree",
                "out",
                "scale",
                "steps",
                "tap",
                "timeout",
                "udid",
                "url",
                "variant",
                "wait",
            ],
        ),
        (
            "run",
            vec![
                "app",
                "build",
                "buildTimeout",
                "builtApp",
                "configuration",
                "deviceSet",
                "deviceType",
                "environment",
                "folder",
                "grant",
                "keep",
                "maxPressure",
                "noLaunch",
                "runtime",
                "simulator",
                "timeout",
                "ttl",
                "url",
                "variant",
                "waitForMemory",
            ],
        ),
        ("apps", vec!["action", "buildSeconds", "configuration", "project", "target", "variant"]),
        ("pool", vec!["app", "deviceSet", "deviceType", "full", "idle", "maxPressure", "runtime", "size", "timeout"]),
        ("fold", vec!["angle", "deviceSet", "orientation", "position", "simulator"]),
        ("doctor", vec![]),
    ])
}

#[test]
fn every_tool_and_argument_matches_the_contract() {
    let contract = contract();
    let names: Vec<&str> = tools::names();
    assert_eq!(names.len(), contract.len());
    for tool in tools::all() {
        let mut args: Vec<&str> = tool.args.iter().map(|(n, _)| *n).collect();
        args.sort();
        assert_eq!(Some(&args), contract.get(tool.name), "{} input", tool.name);
    }
}

#[test]
fn cli_words_map_onto_tool_arguments() {
    let shot = tools::named("shot").unwrap();
    let words: Vec<String> =
        ["--app", "A.app", "--no-tree", "--timeout", "7", "--json"].iter().map(|s| s.to_string()).collect();
    let parsed = fios_cli::args::Parsed::of("shot", &words).unwrap();
    let args = tools::arguments(shot, &parsed).unwrap();
    assert_eq!(serde_json::Value::Object(args), serde_json::json!({"app": "A.app", "noTree": true, "timeout": 7}));
    let err = fios_cli::args::Parsed::of("shot", &["--nope".to_string()]).unwrap_err();
    assert_eq!(err.code(), "usage");
}

#[test]
fn errors_have_a_stable_shape_on_stdout() {
    let r = run(&["slim", "--json"]);
    assert_eq!(r.status, 64);
    let j: serde_json::Value = serde_json::from_str(&r.out).expect("error JSON");
    assert_eq!(j["schemaVersion"], 1);
    assert_eq!(j["error"]["code"], "invalid_arguments");
    assert_eq!(
        j["error"]["message"],
        "`fast-ios slim` needs <simulator>. Nothing was changed. See `fast-ios slim --help`."
    );
    assert!(r.err.is_empty(), "nothing on stderr: {}", r.err);
    // A mapped argument of the wrong type is a usage error.
    let r = run(&["repairs", "--limit", "many", "--json"]);
    assert_eq!(r.status, 64);
    assert!(r.out.contains("\"message\" : \"--limit needs a whole number.\""), "{}", r.out);
}

#[test]
fn help_json_lists_json_and_help_commands() {
    let r = run(&["help", "--json"]);
    let j: serde_json::Value = serde_json::from_str(&r.out).unwrap();
    assert_eq!(j["schemaVersion"], 1);
    let json_commands: Vec<&str> = j["jsonCommands"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(&json_commands[json_commands.len() - 4..], ["watch", "help", "bench", "update"]);
    assert!(j["usage"].as_str().unwrap().starts_with("fast-ios: lighter iOS simulators"));
    assert_eq!(j["helpCommands"].as_array().unwrap().len(), fios_cli::spec::commands().len());
}
