//! `fast-ios lane start|list|shot|tree|tap|type|stop`: several copies of
//! one app in one simulator. Each subcommand runs the MCP lane tool of the
//! same name (`lane_start` …), so the CLI and agents share one path; this
//! file maps the words to the tool's arguments and prints the result.

use serde_json::{Map, Value, json};

use fios_core::{FiosError, Result};

use crate::context::Ctx;
use crate::errors::exit;
use crate::{args, engine, output};

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn lane_line(l: &Value) -> String {
    let state = if l.get("alive").and_then(Value::as_bool) == Some(true) { "running" } else { "stopped" };
    format!(
        "{} · {state} · {} · pid {} · {} · first window in {} s",
        s(l, "id"),
        s(l, "bundleId"),
        l.get("pid").and_then(Value::as_i64).unwrap_or(0),
        s(l, "udid"),
        l.get("startSeconds").and_then(Value::as_f64).unwrap_or(0.0)
    )
}

fn lanes_of(v: &Value) -> Vec<Value> {
    v.get("lanes").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The tool name and its arguments for `lane <sub> …`.
fn tool_call(sub: &str, rest: &[String], f: &args::Parsed) -> Result<(&'static str, Map<String, Value>)> {
    let mut a = Map::new();
    let lane = f.value("--lane");
    let with_lane = |a: &mut Map<String, Value>| {
        if let Some(l) = &lane {
            a.insert("lane".into(), json!(l));
        }
    };
    let tool = match sub {
        "start" => {
            let Some(app) = rest.first() else {
                return Err(FiosError::usage("lane start needs an app: a .app folder or an installed bundle id"));
            };
            a.insert("app".into(), json!(app));
            if let Some(sim) = f.value("--sim") {
                a.insert("simulator".into(), json!(sim));
            }
            if let Some(n) = f.value("--count") {
                let n: i64 = n
                    .parse()
                    .ok()
                    .filter(|n| (1..=32).contains(n))
                    .ok_or_else(|| FiosError::invalid(format!("--count must be a number from 1 to 32, not {n}")))?;
                a.insert("count".into(), json!(n));
            }
            "lane_start"
        }
        "list" => "lane_list",
        "shot" => {
            with_lane(&mut a);
            if let Some(out) = f.value("--out") {
                a.insert("out".into(), json!(out));
            }
            "lane_shot"
        }
        "tree" => {
            with_lane(&mut a);
            "lane_tree"
        }
        "tap" => {
            with_lane(&mut a);
            match rest {
                [x, y] => {
                    let num = |w: &str, name: &str| {
                        w.parse::<f64>().map_err(|_| FiosError::invalid(format!("{name} must be a number, not {w}")))
                    };
                    a.insert("x".into(), json!(num(x, "x")?));
                    a.insert("y".into(), json!(num(y, "y")?));
                }
                [] => {}
                _ => return Err(FiosError::usage("lane tap takes <x> <y> in points, or --id / --label")),
            }
            if let Some(id) = f.value("--id") {
                a.insert("id".into(), json!(id));
            }
            if let Some(label) = f.value("--label") {
                a.insert("label".into(), json!(label));
            }
            "lane_tap"
        }
        "type" => {
            with_lane(&mut a);
            if rest.is_empty() {
                return Err(FiosError::usage("lane type needs the text to type"));
            }
            a.insert("text".into(), json!(rest.join(" ")));
            "lane_type"
        }
        "stop" => {
            if f.has("--all") {
                a.insert("all".into(), json!(true));
            } else {
                with_lane(&mut a);
            }
            "lane_stop"
        }
        other => {
            let close = crate::suggest::similar(other, ["start", "list", "shot", "tree", "tap", "type", "stop"]);
            let hint = match close.as_slice() {
                [] => ": use start, list, shot, tree, tap, type or stop".to_string(),
                close => format!(".{}", crate::suggest::did_you_mean(close)),
            };
            return Err(FiosError::usage(format!("lane has no subcommand {other}{hint}")));
        }
    };
    Ok((tool, a))
}

pub async fn run(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let f = args::checked("lane", words)?;
    let pos = f.positional();
    let Some(sub) = pos.first().cloned() else {
        return Err(FiosError::usage("lane needs a subcommand: start, list, shot, tree, tap, type or stop"));
    };
    let (tool, arguments) = tool_call(&sub, &pos[1..], &f)?;
    let progress: Option<engine::Log<'_>> = if tool == "lane_start" { Some(&output::progress) } else { None };
    let r = match engine::tool(ctx, tool, arguments, progress).await {
        Ok(r) => r,
        // In text, say the next step too (such as the lease to use instead).
        Err(e) if !ctx.json => {
            let next = e.body().get("nextStep").and_then(Value::as_str).map(str::to_string);
            let Some(next) = next else { return Err(e) };
            output::error(&format!("{e}\nNext: {next}"));
            return Ok(e.exit_code());
        }
        Err(e) => return Err(e),
    };
    if ctx.json {
        output::json(&r);
        return Ok(exit::OK);
    }
    match tool {
        "lane_start" => {
            let mut lines: Vec<String> = lanes_of(&r).iter().map(lane_line).collect();
            match s(&r, "simulatorSource") {
                "leased" => {
                    lines.push(format!("Leased {} for lanes; later `lane start` calls reuse it.", s(&r, "simulator")))
                }
                "shared" => lines.push(format!("On the lanes simulator {}.", s(&r, "simulator"))),
                _ => {}
            }
            output::line(lines.join("\n"));
            for key in ["failed", "warning"] {
                if !s(&r, key).is_empty() {
                    output::error(s(&r, key));
                }
            }
            output::savings_progress(&r);
        }
        "lane_list" => {
            let lanes = lanes_of(&r);
            let mut lines: Vec<String> = if lanes.is_empty() {
                vec!["No lanes. Start one with `fast-ios lane start <app>`.".to_string()]
            } else {
                lanes.iter().map(lane_line).collect()
            };
            if !s(&r, "sharedSimulator").is_empty() {
                lines.push(format!("Lanes simulator: {}", s(&r, "sharedSimulator")));
            }
            output::line(lines.join("\n"));
            output::savings(&r);
        }
        "lane_shot" => output::line(s(&r, "path")),
        "lane_tree" => {
            let els = r.get("elements").and_then(Value::as_array).cloned().unwrap_or_default();
            let text = els
                .iter()
                .map(|e| {
                    let frame = e.get("frame").map(|f| f.to_string()).unwrap_or_default();
                    let id = s(e, "identifier");
                    let id = if id.is_empty() { String::new() } else { format!(" #{id}") };
                    let value = s(e, "value");
                    let value = if value.is_empty() { String::new() } else { format!(" = {value}") };
                    format!("{}{id}{value} {frame}", s(e, "label"))
                })
                .collect::<Vec<_>>()
                .join("\n");
            output::line(text);
        }
        "lane_tap" => {
            let via = match s(&r, "via") {
                "" => "tap",
                v => v,
            };
            output::line(format!("Tapped ({via})."));
        }
        "lane_type" => output::line("Typed."),
        _ => {
            let n = r.get("stopped").and_then(Value::as_array).map_or(0, Vec::len);
            let mut text = format!("Stopped {n} lane(s).");
            if !s(&r, "released").is_empty() {
                text += &format!(" Released the lanes simulator {}.", s(&r, "released"));
            }
            output::line(text);
            output::savings(&r);
        }
    }
    Ok(exit::OK)
}
