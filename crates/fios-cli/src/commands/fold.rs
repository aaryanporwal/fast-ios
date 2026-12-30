//! `fast-ios fold <simulator> [closed|half-open|open]`: the `fold` tool's
//! result in words.

use serde_json::Value;

use fios_core::Result;

use super::{num, s};
use crate::context::Ctx;
use crate::errors::{self, exit};
use crate::{args, engine, output, tools};

/// The state in one line.
fn line(r: &Value) -> String {
    let angle = num(r, "angle").unwrap_or_default();
    let position = match s(r, "position") {
        "half-open" => format!("half open ({angle:.0}°)"),
        other => other.to_string(),
    };
    format!(
        "{} is {position}, held {}. The {} screen is lit.",
        s(r, "name"),
        s(r, "orientation").replace('-', " "),
        s(r, "screen")
    )
}

pub async fn run(ctx: &Ctx, p: &args::Parsed) -> Result<i32> {
    if p.first_positional().is_none() {
        return Err(errors::usage(ctx, "fold needs a simulator: a UDID, a unique name, or \"booted\""));
    }
    let Some(tool) = tools::named("fold") else {
        return Err(errors::usage(ctx, "unknown command fold"));
    };
    let r = engine::tool(ctx, "fold", tools::arguments(tool, p)?, None).await?;
    output::line(line(&r));
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_in_words() {
        let r = serde_json::json!({"name": "iPhone Duo", "position": "open", "angle": 180.0,
            "orientation": "landscape-left", "screen": "inner"});
        assert_eq!(line(&r), "iPhone Duo is open, held landscape left. The inner screen is lit.");
        let r = serde_json::json!({"name": "iPhone Duo", "position": "half-open", "angle": 90.0,
            "orientation": "portrait", "screen": "inner"});
        assert_eq!(line(&r), "iPhone Duo is half open (90°), held portrait. The inner screen is lit.");
    }
}
