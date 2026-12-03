//! Commands that `fast-ios help` and the completions leave out: the
//! background helper's entry point and the daemon's. They take the global
//! options, and `--help` explains them.
//!
//! `daemon` and `events` stay out of the listed help until the docs give
//! them a place: adding them to the command table would change the golden
//! `fast-ios help` and `help --json` output of 0.4.2.

use std::sync::OnceLock;

use crate::spec::{CommandSpec, Opt};

pub fn commands() -> &'static [CommandSpec] {
    static TABLE: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    TABLE.get_or_init(|| {
        vec![
            CommandSpec {
                name: "_agent",
                synopsis: "fast-ios _agent",
                summary: "The background helper that `fast-ios on` installs (launchd starts it).",
                details: "Makes new simulators light before their first start and turns a service back on when an app needs it. Runs until stopped; each line of its log is \"<ISO date> <udid>: <what happened>\".".into(),
                options: vec![],
                examples: vec!["fast-ios on"],
                positional: None,
            },
            CommandSpec {
                name: "daemon",
                synopsis: "fast-ios daemon [--socket <path>]",
                summary: "Run fiosd, the daemon that owns every simulator, in the foreground.",
                details: "Holds leases, the warm pool, light sets, repairs and the event stream, and serves the CLI, the MCP server and the menu bar app over a Unix socket. launchd starts it; without it the CLI runs the same engine in-process.".into(),
                options: vec![Opt {
                    flag: "--socket",
                    value: Some("path"),
                    help: "Listen on this socket. Default: fiosd.sock in the state folder (FASTIOS_SOCKET).".into(),
                }],
                examples: vec!["fast-ios daemon", "fast-ios daemon --socket /tmp/fiosd.sock"],
                positional: None,
            },
            CommandSpec {
                name: "events",
                synopsis: "fast-ios events [--json]",
                summary: "Follow the daemon's events: leases, light sets, repairs and the pool, as they happen.",
                details: "Needs the daemon (`fast-ios on`). Runs until Ctrl-C. With --json, one event per line.".into(),
                options: vec![],
                examples: vec!["fast-ios events", "fast-ios events --json | jq ."],
                positional: None,
            },
        ]
    })
}

pub fn find(name: &str) -> Option<&'static CommandSpec> {
    commands().iter().find(|c| c.name == name)
}
