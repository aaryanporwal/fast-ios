//! Anonymous usage analytics for the command: one `cli_command` event per
//! run (fios-analytics), and `fast-ios analytics [on|off|status]`.

use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, json};

use fios_core::{FiosError, Result};

use crate::context::Ctx;
use crate::errors::exit;
use crate::{hidden, output, spec, tools};

/// Commands that send their own events (`mcp`) or none: the background
/// helper, the daemon and the event stream run for hours.
const SKIPPED: &[&str] = &["mcp", "_agent", "daemon", "events"];
/// Commands main dispatches that have neither a spec entry nor a tool.
const OTHER_KNOWN: &[&str] = &["help", "version", "heal", "on", "off", "update", "lane"];

/// One run of the command, measured from start-up.
pub struct Usage {
    command: Option<String>,
    json: bool,
    started: SystemTime,
    clock: Instant,
}

impl Usage {
    /// Notes the command (only fast-ios's own command names; any other word
    /// is "unknown") and when it started.
    pub fn start(argv: &[String]) -> Usage {
        fios_analytics::configure("cli", crate::VERSION);
        let word = first_command_word(argv);
        let command = match word.as_deref() {
            None => Some("home".to_string()),
            Some(w) if SKIPPED.contains(&w) => None,
            Some("--version") => Some("version".to_string()),
            Some(w)
                if spec::find(w).is_some()
                    || hidden::find(w).is_some()
                    || tools::named(w).is_some()
                    || OTHER_KNOWN.contains(&w) =>
            {
                Some(w.to_string())
            }
            Some(_) => Some("unknown".to_string()),
        };
        Usage { command, json: argv.iter().any(|a| a == "--json"), started: SystemTime::now(), clock: Instant::now() }
    }

    /// Records the run with its exit status, then sends the queue if due.
    pub fn finish(self, code: i32) {
        let Some(command) = self.command else { return };
        let mut props = Map::new();
        props.insert("command".into(), json!(command));
        props.insert("ok".into(), json!(code == exit::OK));
        props.insert("exit_code".into(), json!(code));
        props.insert("json".into(), json!(self.json));
        props.insert("duration_ms".into(), json!(self.clock.elapsed().as_secs_f64() * 1000.0));
        fios_analytics::capture_at("cli_command", props, self.started, None);
        fios_analytics::flush_if_due(Duration::from_secs(2));
    }
}

/// The command: the first word that is not an option or the value of `--set`.
fn first_command_word(argv: &[String]) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let w = &argv[i];
        if w == "--set" {
            i += 2;
            continue;
        }
        if w == "--version" {
            return Some(w.clone());
        }
        if !w.starts_with('-') {
            return Some(w.clone());
        }
        i += 1;
    }
    None
}

/// `fast-ios analytics [on|off|status]`.
pub fn command(ctx: &Ctx, positional: &[String]) -> Result<i32> {
    match positional.first().map(String::as_str) {
        None | Some("status") => {}
        Some("on") => fios_analytics::set_enabled(true).map_err(|e| FiosError::internal(e.to_string()))?,
        Some("off") => fios_analytics::set_enabled(false).map_err(|e| FiosError::internal(e.to_string()))?,
        Some(other) => {
            let did_you_mean = crate::suggest::did_you_mean(&crate::suggest::similar(other, ["on", "off", "status"]));
            return Err(FiosError::usage(format!(
                "analytics takes on, off or status, not {other}.{did_you_mean} Nothing was changed."
            )));
        }
    }
    let status = fios_analytics::status();
    if ctx.json {
        output::json(&json!({
            "schemaVersion": fios_core::SCHEMA_VERSION,
            "on": status.is_on(),
            "reason": status.reason(),
        }));
        return Ok(exit::OK);
    }
    match status {
        fios_analytics::Status::On => {
            output::line("Anonymous usage analytics is on. Turn it off with: fast-ios analytics off");
        }
        fios_analytics::Status::Off(reason) => output::line(format!("Anonymous usage analytics is off ({reason}).")),
        fios_analytics::Status::Unavailable(reason) => {
            output::line(format!("Anonymous usage analytics sends nothing here ({reason})."))
        }
    }
    output::line(fios_analytics::WHAT_IS_SENT);
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn command_word() {
        assert_eq!(first_command_word(&words("--set /x run --app y")).as_deref(), Some("run"));
        assert_eq!(first_command_word(&words("--json")), None);
        assert_eq!(first_command_word(&words("--version")).as_deref(), Some("--version"));
    }

    #[test]
    fn only_known_names_are_recorded() {
        assert_eq!(Usage::start(&words("run")).command.as_deref(), Some("run"));
        assert_eq!(Usage::start(&words("/Users/me/secret")).command.as_deref(), Some("unknown"));
        assert_eq!(Usage::start(&words("mcp")).command, None);
        assert_eq!(Usage::start(&[]).command.as_deref(), Some("home"));
    }
}
