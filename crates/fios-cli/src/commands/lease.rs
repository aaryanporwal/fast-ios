//! Text output for lease, release and leases. `--json` never reaches here:
//! dispatch sends it to the MCP tool of the same name, which this also runs.

use serde_json::Value;

use fios_core::{FiosError, Result};

use super::{arr, int, s, strs};
use crate::context::Ctx;
use crate::errors::exit;
use crate::{args, engine, output, tools};

/// The pool, for `pool`, `leases` and `fast-ios`: what was just shut down,
/// then one line each.
pub fn pool_lines(shut_down: &[(String, String)], status: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for (udid, reason) in shut_down {
        let why = match reason.as_str() {
            "memory" => "memory was short",
            "idle" => "nobody used it for the idle limit",
            _ => "more were warm than the warm size",
        };
        out.push(format!("Shut down free pool simulator {udid}: {why}."));
    }
    if status.is_empty() {
        return out;
    }
    out.push("Pool (simulators fast-ios made for `run` and `lease`):".into());
    out.extend(status.iter().map(|l| format!("  {l}")));
    out
}

/// `fast-ios leases` in words, from the leases tool's output.
pub fn leases_lines(r: &Value) -> Vec<String> {
    let rows = arr(r, "leases");
    let mut out = Vec::new();
    if rows.is_empty() {
        out.push("No leases.".to_string());
    }
    for row in rows {
        let gone = if row.get("ownerAlive").and_then(Value::as_bool) == Some(false) { " (owner gone)" } else { "" };
        let left = row.get("remainingSeconds").and_then(Value::as_i64).map(|n| n / 60).unwrap_or(0);
        out.push(format!(
            "{} {} · {}{gone} · {} · {left} min left",
            s(row, "udid"),
            s(row, "name"),
            s(row, "owner"),
            s(row, "status")
        ));
    }
    out.extend(strs(r, "endedWhileOff"));
    let memory = r.get("memory").cloned().unwrap_or(Value::Null);
    let pressure = memory.get("pressure").and_then(Value::as_str).unwrap_or("?");
    out.push(format!(
        "Pool: {} · queue: {} · {} MB available, pressure {pressure}",
        arr(r, "pool").len(),
        arr(r, "queue").len(),
        int(&memory, "availableMB")
    ));
    // Only reasons a pool trim knows.
    let stopped: Vec<(String, String)> = arr(r, "shutDown")
        .iter()
        .filter_map(|d| {
            let udid = d.get("udid")?.as_str()?;
            let reason = d.get("reason")?.as_str()?;
            matches!(reason, "memory" | "idle" | "overSize").then(|| (udid.to_string(), reason.to_string()))
        })
        .collect();
    out.extend(pool_lines(&stopped, &strs(r, "poolStatus")));
    out
}

/// The leased simulator's light set in words. The profile "full" means every
/// optional service is off, the opposite of a full simulator, so it is never
/// printed bare.
fn light_words(r: &Value) -> String {
    let profile = s(r, "profile");
    if r.get("light").and_then(Value::as_bool) == Some(false) {
        return "full simulator".into();
    }
    match profile.strip_prefix("auto: ") {
        Some(app) => format!("light for {}", app.strip_suffix(".app").unwrap_or(app)),
        None if profile == "full" => "light, every optional service off".into(),
        None if profile.is_empty() => "light".into(),
        None => format!("light, {profile} set"),
    }
}

pub async fn run(ctx: &Ctx, command: &str, p: &args::Parsed) -> Result<i32> {
    let Some(tool) = tools::named(command) else {
        return Err(crate::errors::usage(ctx, &format!("unknown lease command {command}")));
    };
    if command == "release" && p.positional().is_empty() {
        return Err(FiosError::usage(
            "release needs the UDID of a leased simulator: `fast-ios release <udid>`. `fast-ios leases` lists them.",
        ));
    }
    if command == "lease" {
        engine::validate_keep(&p.values("--keep"))?;
    }
    let arguments = tools::arguments(tool, p)?;
    // Progress goes to stderr, live, so a person sees why it waits.
    let r = if command == "lease" {
        engine::tool(ctx, "lease", arguments, Some(&output::progress)).await?
    } else {
        tools::check_required(tool, &arguments)?;
        engine::tool(ctx, command, arguments, None).await?
    };
    match command {
        "lease" => {
            if s(&r, "status") == "refused" {
                let mut lines = vec![s(&r, "message").to_string()];
                lines.extend(strs(&r, "usage"));
                if !s(&r, "nextStep").is_empty() {
                    lines.push(format!("Next: {}", s(&r, "nextStep")));
                }
                output::error(&lines.join("\n"));
                return Ok(exit::REFUSED);
            }
            output::line(format!(
                "{} {} ({}, {}, until {})",
                s(&r, "udid"),
                s(&r, "name"),
                s(&r, "source"),
                light_words(&r),
                s(&r, "expiresAt")
            ));
            output::savings_progress(&r);
        }
        "release" => {
            if s(&r, "status") != "released" && !s(&r, "detail").is_empty() {
                output::error(s(&r, "detail"));
                return Ok(exit::FAILURE);
            }
            if s(&r, "status") != "released" {
                output::error(&format!(
                    "{} is not leased, so nothing was released. `fast-ios leases` lists the current leases.",
                    s(&r, "udid")
                ));
                return Ok(exit::FAILURE);
            }
            output::line(format!("Released {}.", s(&r, "udid")));
            output::savings_progress(&r);
        }
        _ => {
            output::lines(leases_lines(&r));
            output::savings(&r);
        }
    }
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_never_calls_a_light_simulator_full() {
        let words = |v: Value| light_words(&v);
        assert_eq!(words(serde_json::json!({"profile": "full", "light": true})), "light, every optional service off");
        assert_eq!(words(serde_json::json!({"profile": "auto: MyApp.app", "light": true})), "light for MyApp");
        assert_eq!(words(serde_json::json!({"profile": "general", "light": true})), "light, general set");
        assert_eq!(words(serde_json::json!({"profile": "full", "light": false})), "full simulator");
    }

    #[test]
    fn leases_in_words() {
        let r = serde_json::json!({
            "leases": [{"udid": "U", "name": "iPhone", "owner": "claude[1]", "ownerAlive": false, "status": "active", "remainingSeconds": 125}],
            "memory": {"availableMB": 9000, "pressure": "normal"},
            "pool": ["U"], "queue": [],
            "shutDown": [{"udid": "V", "reason": "idle"}],
            "poolStatus": ["V: free"]
        });
        assert_eq!(
            leases_lines(&r),
            vec![
                "U iPhone · claude[1] (owner gone) · active · 2 min left",
                "Pool: 1 · queue: 0 · 9000 MB available, pressure normal",
                "Shut down free pool simulator V: nobody used it for the idle limit.",
                "Pool (simulators fast-ios made for `run` and `lease`):",
                "  V: free",
            ]
        );
    }
}
