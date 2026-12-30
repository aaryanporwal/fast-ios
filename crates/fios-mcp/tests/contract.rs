//! The tools are a public interface: agents parse these names. Fails when a
//! tool, an argument or a required output field is renamed or removed.
//! Ported from Swift's JSONSchemaTests.

use fios_mcp::schema::validate;
use fios_mcp::tools::{self, all, cli_arguments, input_schema_of, named};
use serde_json::{Map, Value, json};

const CONTRACT: &[(&str, &[&str], &[&str])] = &[
    ("lane_start", &["app", "count", "simulator"], &["lanes", "schemaVersion", "simulator", "simulatorSource"]),
    ("lane_shot", &["lane", "out"], &["lane", "path", "schemaVersion"]),
    ("lane_tree", &["lane"], &["elements", "lane", "schemaVersion"]),
    ("lane_tap", &["id", "label", "lane", "x", "y"], &["lane", "schemaVersion", "via"]),
    ("lane_type", &["lane", "text"], &["lane", "schemaVersion"]),
    ("lane_list", &[], &["lanes", "schemaVersion", "sharedSimulator"]),
    ("lane_stop", &["all", "lane"], &["released", "schemaVersion", "stopped"]),
    ("status", &["deviceSet"], &["deviceSet", "schemaVersion", "simulators"]),
    (
        "profile",
        &["app", "keep"],
        &["app", "bundleIdentifier", "catalogCount", "matchedRules", "neverDisabled", "profile", "schemaVersion"],
    ),
    (
        "slim",
        &["app", "boot", "deviceSet", "full", "keep", "simulator", "strict"],
        &["booted", "disabled", "log", "notHonoured", "profile", "reenabled", "schemaVersion", "simulator", "verified"],
    ),
    (
        "off",
        &["boot", "deviceSet", "simulator"],
        &["alreadyStock", "booted", "log", "reenabled", "schemaVersion", "simulator"],
    ),
    (
        "measure",
        &["deviceSet", "simulator"],
        &["processCount", "processes", "schemaVersion", "simulator", "totalBytes"],
    ),
    ("catalog", &[], &["categories", "neverDisabled", "schemaVersion", "slimmableCount"]),
    (
        "lease",
        &[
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
        &["schemaVersion", "status", "udid", "waitedSeconds"],
    ),
    ("release", &["deviceSet", "shutdown", "udid"], &["schemaVersion", "status", "udid"]),
    ("leases", &["deviceSet"], &["deviceSet", "leases", "memory", "pool", "queue", "released", "schemaVersion"]),
    (
        "heal",
        &["app", "cooldown", "deviceSet", "maxRepairs", "seconds", "simulator"],
        &["bundleIdentifier", "events", "repaired", "schemaVersion", "udid"],
    ),
    ("repairs", &["bundleId", "limit", "udid"], &["learned", "repairs", "schemaVersion"]),
    (
        "shot",
        &[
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
        &[
            "appPath",
            "bundleId",
            "changedPercent",
            "granted",
            "installed",
            "log",
            "openPromptAccepted",
            "pixelsPerPoint",
            "schemaVersion",
            "screenStability",
            "screenStable",
            "screenshot",
            "screenshotBytes",
            "screenshotHeight",
            "screenshotWidth",
            "simulator",
            "simulatorSource",
            "timings",
            "totalMs",
            "tree",
            "treeElements",
            "treeNote",
            "treeSession",
            "treeStatus",
            "url",
            "urlNote",
            "waitText",
            "waitTextFound",
        ],
    ),
    (
        "run",
        &[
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
        &[
            "app",
            "appSource",
            "bundleIdentifier",
            "granted",
            "launched",
            "leaseExpiresAt",
            "log",
            "name",
            "pid",
            "profile",
            "schemaVersion",
            "seconds",
            "simulatorSource",
            "udid",
            "url",
        ],
    ),
    (
        "apps",
        &["action", "buildSeconds", "configuration", "project", "target", "variant"],
        &["action", "apps", "folder", "maxBytes", "message", "schemaVersion", "totalBytes", "why"],
    ),
    (
        "pool",
        &["app", "deviceSet", "deviceType", "full", "idle", "maxPressure", "runtime", "size", "timeout"],
        &["booted", "free", "log", "memory", "schemaVersion", "shortBecause", "size"],
    ),
    (
        "fold",
        &["angle", "deviceSet", "orientation", "position", "simulator"],
        &["angle", "name", "orientation", "position", "schemaVersion", "screen", "screenHeight", "screenWidth", "udid"],
    ),
    ("doctor", &[], &["checks", "ok", "schemaVersion"]),
];

fn keys(v: &Value, key: &str) -> Vec<String> {
    let mut out: Vec<String> = match v.get(key) {
        Some(Value::Object(o)) => o.keys().cloned().collect(),
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => vec![],
    };
    out.sort();
    out
}

#[test]
fn every_tool_argument_and_required_output_field_matches_the_contract() {
    assert_eq!(all().len(), CONTRACT.len());
    for (name, input, output) in CONTRACT {
        let tool = named(name).unwrap_or_else(|| panic!("tool {name}"));
        assert_eq!(keys(&(tool.input_schema)(), "properties"), *input, "{name} input");
        assert_eq!(keys(&(tool.output_schema)(), "required"), *output, "{name} output");
    }
}

#[test]
fn schemas_are_well_formed() {
    for tool in all() {
        let out = (tool.output_schema)();
        let props = keys(&out, "properties");
        let required = keys(&out, "required");
        assert!(required.iter().any(|r| r == "schemaVersion"), "{}", tool.name);
        assert!(required.iter().all(|r| props.contains(r)), "{} requires undefined fields", tool.name);
        assert_eq!(out["type"], "object");
        let input = input_schema_of(tool.name).unwrap();
        assert_eq!(input["additionalProperties"], false, "{} rejects unknown arguments", tool.name);
        assert_eq!(input, &(tool.input_schema)());
        for p in input["properties"].as_object().unwrap().values() {
            let allowed = ["type", "description", "items"];
            assert!(p.as_object().unwrap().keys().all(|k| allowed.contains(&k.as_str())), "{}: {p}", tool.name);
        }
    }
}

#[test]
fn a_shot_result_with_nulls_validates() {
    let shot = json!({
        "schemaVersion": 1,
        "simulator": {"udid": "U", "name": "n", "runtime": "iOS 27.0", "runtimeIdentifier": "r", "deviceType": null, "state": "Booted"},
        "simulatorSource": "given", "bundleId": "b", "appPath": "/a", "installed": false, "url": null,
        "openPromptAccepted": null, "urlNote": null, "screenshot": "/s.png", "screenshotBytes": 0,
        "screenshotWidth": 0, "screenshotHeight": 0, "pixelsPerPoint": null, "treeSession": null, "granted": [],
        "screenStable": false, "screenStability": "still-changing", "changedPercent": null, "waitText": null,
        "waitTextFound": null, "treeStatus": "skipped", "treeNote": null, "tree": null, "treeElements": null,
        "appCache": null, "timings": [{"step": "launch", "ms": 5}], "totalMs": 5, "log": [],
    });
    validate(&shot, &(named("shot").unwrap().output_schema)(), "shot").unwrap();
    let mut missing = shot.clone();
    missing.as_object_mut().unwrap().remove("tree");
    assert!(validate(&missing, &(named("shot").unwrap().output_schema)(), "shot").is_err());
}

#[test]
fn wrong_types_and_unknown_names_are_rejected_before_anything_runs() {
    let args = |v: Value| -> Map<String, Value> { v.as_object().unwrap().clone() };
    for bad in [json!({"app": "/x.app", "wait": 5}), json!({"app": "/x.app", "bogus": true}), json!({})] {
        let e = tools::decode::<fios_mcp::args::ShotArgs>("shot", &args(bad)).unwrap_err();
        assert_eq!(e.code(), "invalid_arguments");
    }
}

#[test]
fn cli_words_map_onto_tool_arguments() {
    let shot = named("shot").unwrap();
    let words = |s: &[&str]| s.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let args = cli_arguments(shot, &words(&["--app", "A.app", "--no-tree", "--timeout", "7", "--json"])).unwrap();
    assert_eq!(Value::Object(args), json!({"app": "A.app", "noTree": true, "timeout": 7}));
    let args = cli_arguments(
        shot,
        &words(&[
            "--app",
            "A.app",
            "--scale",
            "0.5",
            "--max-width",
            "400",
            "--grant",
            "photos",
            "--grant",
            "location",
            "--no-session",
        ]),
    )
    .unwrap();
    assert_eq!(args["scale"], 0.5);
    assert_eq!(args["maxWidth"], 400);
    assert_eq!(args["grant"], json!(["photos", "location"]));
    assert_eq!(args["noSession"], true);
    assert_eq!(cli_arguments(shot, &words(&["--scale", "half"])).unwrap_err().code(), "usage");
    assert_eq!(cli_arguments(shot, &words(&["--nope"])).unwrap_err().code(), "usage");
}
