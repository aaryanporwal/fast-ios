//! `heal` streams events, so it runs here even with `--json` (the MCP tool
//! of the same name needs `seconds` and returns all events at the end).

use serde_json::Value;

use fios_core::Result;

use super::{num, opt_s, s};
use crate::context::Ctx;
use crate::engine::{self, HealOptions};
use crate::errors::{self, exit};
use crate::output;

/// A HealEvent in words, or as one line of JSON.
pub fn event_line(e: &Value) -> String {
    let time = s(e, "time");
    let label = opt_s(e, "label");
    let why = s(e, "why");
    match s(e, "event") {
        "repaired" => {
            let ms = num(e, "repairMs").map(|m| m as i64).unwrap_or(0);
            format!("{time} repaired {} in {ms} ms: {why}", label.unwrap_or(""))
        }
        "repair-failed" => format!("{time} could not turn on {}: {why}", label.unwrap_or("")),
        event => format!("{time} {event}{}: {why}", label.map(|l| format!(" {l}")).unwrap_or_default()),
    }
}

pub fn print_event(e: &Value, json: bool) {
    if json {
        output::json_line(e);
    } else {
        output::line(event_line(e));
    }
}

/// Swift's `Int(text)`, None when it is not a whole number.
fn int(text: &str) -> Option<i64> {
    crate::tools::parse_int(text)
}

pub async fn run(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let mut simulator: Option<String> = None;
    let mut app: Option<String> = None;
    let mut options = HealOptions::default();
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        let mut value = || {
            i += 1;
            words.get(i).cloned().unwrap_or_default()
        };
        match w {
            "--app" => app = Some(value()),
            "--seconds" => options.seconds = int(&value()),
            "--cooldown" => options.cooldown = int(&value()),
            "--max-repairs" => options.max_repairs = int(&value()),
            "--json" => {}
            other => {
                if !other.starts_with("--") {
                    simulator = Some(other.to_string());
                }
            }
        }
        i += 1;
    }
    let Some(simulator) = simulator else {
        return Err(errors::usage(ctx, "heal needs a simulator: a UDID, a unique name, or \"booted\""));
    };
    let app = match app {
        Some(a) if !a.is_empty() && !a.starts_with("--") => a,
        _ => {
            return Err(errors::usage(
                ctx,
                "heal needs --app with the app's bundle id (such as com.example.MyApp) or its built .app. Nothing was changed",
            ));
        }
    };
    let json = ctx.json;
    engine::heal(ctx, &simulator, &app, &options, &|e| print_event(e, json)).await?;
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_in_words() {
        let e = serde_json::json!({"time": "T", "event": "repaired", "label": "L", "repairMs": 12, "why": "W"});
        assert_eq!(event_line(&e), "T repaired L in 12 ms: W");
        let e = serde_json::json!({"time": "T", "event": "stopped"});
        assert_eq!(event_line(&e), "T stopped: ");
        let e = serde_json::json!({"time": "T", "event": "ignored", "label": "L", "why": "W"});
        assert_eq!(event_line(&e), "T ignored L: W");
    }
}
