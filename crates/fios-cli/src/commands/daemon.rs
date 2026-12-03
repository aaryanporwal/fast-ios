//! `fast-ios daemon` and `fast-ios events`.

use serde_json::Value;

use fios_core::Result;

use super::s;
use crate::context::Ctx;
use crate::errors::exit;
use crate::{args, engine, output};

/// `fast-ios daemon [--socket <path>]`: fiosd in the foreground until Ctrl-C.
pub async fn daemon(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let p = args::checked("daemon", words)?;
    let socket = p.value("--socket");
    engine::daemon(ctx, socket.as_deref()).await?;
    Ok(exit::OK)
}

/// An event in words: its time, its kind, and what it is about.
pub fn event_line(e: &Value) -> String {
    let mut line = format!("{} {}", s(e, "time"), s(e, "event"));
    for key in ["udid", "label", "message"] {
        if let Some(v) = e.get(key).and_then(Value::as_str) {
            line.push(' ');
            line.push_str(v);
        }
    }
    line
}

/// `fast-ios events [--json]`: the daemon's events until Ctrl-C.
pub async fn events(ctx: &Ctx) -> Result<i32> {
    let json = ctx.json;
    engine::events(ctx, &|e| if json { output::json_line(e) } else { output::line(event_line(e)) }).await?;
    Ok(exit::OK)
}
