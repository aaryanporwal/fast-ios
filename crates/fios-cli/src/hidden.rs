//! Commands that `fast-ios help` and the completions leave out: the
//! background helper's entry point and the daemon's. They take the global
//! options, and `--help` explains them.
//!
//! `daemon` and `events` stay out of the listed help until the docs give
//! them a place. `analytics` is the usage-analytics switch; the first-run
//! welcome and docs/privacy.md point to it.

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
                name: "_after-update",
                synopsis: "fast-ios _after-update",
                summary: "What the menu bar app runs once after Sparkle updated it.",
                details: "Restarts the background helper when it runs this copy of the command, and moves the Claude Code plugin to the same release. `fast-ios update` and the install script do the same.".into(),
                options: vec![],
                examples: vec!["fast-ios update"],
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
                name: "analytics",
                synopsis: "fast-ios analytics [on|off|status]",
                summary: "Show or change anonymous usage analytics (on unless you turn it off).",
                details: format!(
                    "{} Each Mac gets a random ID; no person profile, no location. One switch covers this command, the MCP server and the menu bar app (also in the app's Options menu). FASTIOS_NO_ANALYTICS=1 or DO_NOT_TRACK=1 turns it off too. Turning it off deletes events not yet sent. Details: docs/privacy.md.",
                    fios_analytics::WHAT_IS_SENT
                ),
                options: vec![],
                examples: vec!["fast-ios analytics", "fast-ios analytics off", "FASTIOS_NO_ANALYTICS=1 fast-ios run"],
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
