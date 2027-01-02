//! `fast-ios run --mac`: the app on this Mac, without a simulator. It runs
//! in the command itself: the helper only looks after simulators.

use fios_core::{FiosError, Result};
use fios_ops::run_mac::{MacRunRequest, run_mac};

use crate::context::Ctx;
use crate::errors::exit;
use crate::{args, output};

/// Options of `run` that are about a simulator or its app cache.
const NOT_WITH_MAC: [&str; 15] = [
    "--url",
    "--keep",
    "--grant",
    "--runtime",
    "--device-type",
    "--ttl",
    "--simulator",
    "--env",
    "--max-pressure",
    "--wait-for-memory",
    "--timeout",
    "--build",
    "--built-app",
    "--variant",
    "--build-timeout",
];

pub async fn run(ctx: &Ctx, f: &args::Parsed) -> Result<i32> {
    if let Some(flag) = NOT_WITH_MAC.iter().find(|o| !f.values(o).is_empty()) {
        return Err(FiosError::usage(format!("{flag} does not work with --mac. Nothing was compiled.")));
    }
    let mut r = MacRunRequest::new(f.value("--app").unwrap_or_else(|| ".".into()));
    r.scheme = f.value("--scheme");
    if let Some(c) = f.value("--configuration") {
        r.configuration = c;
    }
    r.launch = !f.has("--no-launch");
    r.background = ctx.json || !ctx.is_person || f.has("--headless");
    let out = run_mac(&r, &output::progress).await?;
    if ctx.json {
        output::json(&serde_json::to_value(&out).map_err(|e| FiosError::internal(e.to_string()))?);
        return Ok(exit::OK);
    }
    let Some(pid) = out.pid else {
        // stdout is the app's path alone.
        output::line(&out.app);
        return Ok(exit::OK);
    };
    output::progress(&format!("Opened {} on this Mac. To stop it: `kill {pid}`.", out.app));
    if let Some(log) = &out.log {
        output::progress(&format!("What it prints: {log}"));
    }
    output::line(pid.to_string());
    Ok(exit::OK)
}
