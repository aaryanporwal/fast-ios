//! `fast-ios lane start|list|shot|tree|tap|type|stop`: several copies of
//! one app in one booted simulator. The work is in fios-lane.

use std::path::PathBuf;

use serde_json::{Value, json};

use fios_core::{FiosError, Result};
use fios_lane::Lane;

use crate::context::Ctx;
use crate::errors::exit;
use crate::{args, output};

fn lane_json(l: &Lane) -> Value {
    let mut v = serde_json::to_value(l).unwrap_or(Value::Null);
    if let Some(m) = v.as_object_mut() {
        m.insert("alive".into(), Value::Bool(l.alive()));
    }
    v
}

fn lane_line(l: &Lane) -> String {
    let state = if l.alive() { "running" } else { "stopped" };
    format!("{} · {state} · {} · pid {} · {} · first window in {} s", l.id, l.bundle_id, l.pid, l.udid, l.start_seconds)
}

fn print(ctx: &Ctx, v: Value, text: String) {
    if ctx.json {
        output::json(&v);
    } else {
        output::line(text);
    }
}

pub async fn run(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let f = args::checked("lane", words)?;
    let pos = f.positional();
    let Some(sub) = pos.first().cloned() else {
        return Err(FiosError::usage("lane needs a subcommand: start, list, shot, tree, tap, type or stop"));
    };
    let rest: Vec<String> = pos[1..].to_vec();
    let pick = || fios_lane::find(f.value("--lane").as_deref());
    match sub.as_str() {
        "start" => {
            let Some(app) = rest.first().cloned() else {
                return Err(FiosError::usage("lane start needs an app: a .app folder or an installed bundle id"));
            };
            let dev = fios_sim::simctl::resolve(f.value("--sim").as_deref().unwrap_or("booted")).await?;
            if dev.state != "Booted" {
                return Err(FiosError::with_next_step(
                    "simulatorNotBooted",
                    format!("{} is {}, and a lane needs a booted simulator", dev.udid, dev.state),
                    "Lease one with `fast-ios lease`, then pass --sim <udid>.",
                ));
            }
            let count: usize = match f.value("--count") {
                Some(n) => n
                    .parse()
                    .ok()
                    .filter(|n| (1..=32).contains(n))
                    .ok_or_else(|| FiosError::invalid(format!("--count must be a number from 1 to 32, not {n}")))?,
                None => 1,
            };
            // The agent compiles once; do it before the copies race for it.
            fios_lane::ensure_agent().await?;
            let app = fios_lane::prepare(&dev.udid, &app).await?;
            let safe_top = fios_lane::calibrate(&dev.udid, &app).await;
            fios_lane::remember_accessibility(&dev.udid).await;
            let mut set = tokio::task::JoinSet::new();
            for _ in 0..count {
                let (udid, app) = (dev.udid.clone(), app.clone());
                set.spawn(async move { fios_lane::start(&udid, &app, safe_top).await });
            }
            let mut lanes = Vec::new();
            let mut first_err = None;
            while let Some(r) = set.join_next().await {
                match r {
                    Ok(Ok(l)) => lanes.push(l),
                    Ok(Err(e)) => first_err = first_err.or(Some(e)),
                    Err(e) => first_err = first_err.or(Some(FiosError::internal(e.to_string()))),
                }
            }
            if let Some(e) = first_err
                && lanes.is_empty()
            {
                return Err(e);
            }
            lanes.sort_by(|a, b| a.started_at.cmp(&b.started_at));
            let lines: Vec<String> = lanes.iter().map(lane_line).collect();
            print(
                ctx,
                json!({"schemaVersion": fios_core::SCHEMA_VERSION, "lanes": lanes.iter().map(lane_json).collect::<Vec<_>>()}),
                lines.join("\n"),
            );
        }
        "list" => {
            let all = fios_lane::list();
            let text = if all.is_empty() {
                "No lanes. Start one with `fast-ios lane start <app>`.".to_string()
            } else {
                all.iter().map(lane_line).collect::<Vec<_>>().join("\n")
            };
            print(
                ctx,
                json!({"schemaVersion": fios_core::SCHEMA_VERSION, "lanes": all.iter().map(lane_json).collect::<Vec<_>>()}),
                text,
            );
        }
        "shot" => {
            let lane = pick()?;
            let out =
                f.value("--out").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(&lane.dir).join("screen.png"));
            let v = fios_lane::shot(&lane, &out).await?;
            let path = v.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
            print(ctx, v, path);
        }
        "tree" => {
            let lane = pick()?;
            let els = fios_lane::tree(&lane).await?;
            let text = els
                .iter()
                .map(|e| {
                    let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    let frame = e.get("frame").map(|f| f.to_string()).unwrap_or_default();
                    let id = s("identifier");
                    let id = if id.is_empty() { String::new() } else { format!(" #{id}") };
                    let value = s("value");
                    let value = if value.is_empty() { String::new() } else { format!(" = {value}") };
                    format!("{}{id}{value} {frame}", s("label"))
                })
                .collect::<Vec<_>>()
                .join("\n");
            print(ctx, json!({"elements": els}), text);
        }
        "tap" => {
            let lane = pick()?;
            let point = match rest.as_slice() {
                [x, y] => Some((
                    x.parse::<f64>().map_err(|_| FiosError::invalid(format!("x must be a number, not {x}")))?,
                    y.parse::<f64>().map_err(|_| FiosError::invalid(format!("y must be a number, not {y}")))?,
                )),
                [] => None,
                _ => return Err(FiosError::usage("lane tap takes <x> <y> in points, or --id / --label")),
            };
            let query = f.value("--id").or_else(|| f.value("--label"));
            let v = fios_lane::tap(&lane, point, query.as_deref()).await?;
            let how = v.get("via").and_then(Value::as_str).unwrap_or("tap").to_string();
            print(ctx, v, format!("Tapped ({how})."));
        }
        "type" => {
            let lane = pick()?;
            if rest.is_empty() {
                return Err(FiosError::usage("lane type needs the text to type"));
            }
            let v = fios_lane::type_text(&lane, &rest.join(" ")).await?;
            print(ctx, v, "Typed.".to_string());
        }
        "stop" => {
            let lanes = if f.has("--all") { fios_lane::list() } else { vec![pick()?] };
            for l in &lanes {
                fios_lane::stop(l).await;
            }
            let ids: Vec<&str> = lanes.iter().map(|l| l.id.as_str()).collect();
            print(ctx, json!({"stopped": ids}), format!("Stopped {} lane(s).", ids.len()));
        }
        other => {
            return Err(FiosError::usage(format!(
                "lane has no subcommand {other}: use start, list, shot, tree, tap, type or stop"
            )));
        }
    }
    Ok(exit::OK)
}
