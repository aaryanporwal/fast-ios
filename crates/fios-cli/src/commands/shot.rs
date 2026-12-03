//! `fast-ios shot --app <app> [--udid <sim>] [--url <link>] [--wait <s|text>]
//! [--timeout <s>] [--out <dir>] [--no-tree]`. `shot --json` never reaches
//! here: dispatch runs the MCP tool for it.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use fios_core::{FiosError, Result};

use super::{arr, boolean, int, num, opt_int, opt_s, s, strs};
use crate::context::Ctx;
use crate::engine::{self, CacheRequest, ShotOptions};
use crate::errors::{self, exit};
use crate::{args, output, style, tools};

const VALUED: [&str; 14] = [
    "--app",
    "--udid",
    "--url",
    "--wait",
    "--timeout",
    "--out",
    "--max-width",
    "--scale",
    "--grant",
    "--build",
    "--built-app",
    "--configuration",
    "--variant",
    "--build-timeout",
];

/// `--build`, `--built-app`, `--configuration`, `--variant`, `--build-timeout`
/// of `run` and `shot`.
pub fn cache_request(value: impl Fn(&str) -> Option<String>) -> Result<CacheRequest> {
    let mut c = CacheRequest {
        build: value("--build"),
        built_app: value("--built-app"),
        configuration: value("--configuration"),
        variant: value("--variant"),
        timeout_seconds: None,
    };
    if let Some(t) = value("--build-timeout") {
        let Some(v) = args::parse_duration(&t) else {
            return Err(FiosError::usage(format!("--build-timeout needs a duration such as 90s, 20m or 1h; got {t}.")));
        };
        c.timeout_seconds = Some(v);
    }
    Ok(c)
}

pub async fn run(ctx: &Ctx, raw: &[String]) -> Result<i32> {
    let mut values: BTreeMap<&str, String> = BTreeMap::new();
    let mut flags: BTreeSet<String> = BTreeSet::new();
    let mut grants: Vec<String> = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let a = raw[i].as_str();
        if let Some(name) = VALUED.iter().find(|v| **v == a) {
            let Some(v) = raw.get(i + 1) else {
                return Err(errors::usage(ctx, &format!("{a} needs a value")));
            };
            if a == "--grant" {
                grants.push(v.clone());
            }
            values.insert(name, v.clone());
            i += 2;
        } else if a.starts_with("--") {
            flags.insert(a.to_string());
            i += 1;
        } else {
            return Err(errors::usage(ctx, &format!("shot: unexpected argument {a}")));
        }
    }
    let unknown: Vec<&str> =
        flags.iter().map(String::as_str).filter(|f| !matches!(*f, "--json" | "--no-tree" | "--no-session")).collect();
    if !unknown.is_empty() {
        return Err(errors::usage(ctx, &format!("shot: unknown option {}", unknown.join(", "))));
    }
    let Some(app) = values.get("--app").cloned() else {
        return Err(errors::usage(ctx, "shot needs --app <path to .app or folder>"));
    };
    // A wrong path is the first thing to report, before any note about the tree.
    // A project folder may get its app from the app cache instead.
    engine::shot_check_app(ctx, &app).await?;

    let mut options = ShotOptions {
        out_dir: values.get("--out").map(|o| fios_host::paths::expand_tilde(o).display().to_string()),
        udid: values.get("--udid").cloned(),
        url: values.get("--url").cloned(),
        tree: !flags.contains("--no-tree"),
        session: !flags.contains("--no-session"),
        app,
        ..Default::default()
    };
    if let Some(w) = values.get("--max-width") {
        match tools::parse_int(w) {
            Some(px) if px > 0 => options.max_width = Some(px),
            _ => return Err(errors::usage(ctx, "--max-width needs a positive number of pixels")),
        }
    }
    if let Some(sc) = values.get("--scale") {
        match tools::parse_double(sc) {
            Some(f) if f > 0.0 && f <= 1.0 => options.scale = Some(f),
            _ => return Err(errors::usage(ctx, "--scale needs a number above 0 and at most 1")),
        }
    }
    options.grant = engine::validate_grant(&grants)?;
    options.cache = cache_request(|k| values.get(k).cloned())?;
    options.wait = values.get("--wait").cloned();
    if let Some(t) = values.get("--timeout") {
        match tools::parse_double(t) {
            Some(seconds) if seconds >= 0.0 => options.timeout_ms = Some((seconds * 1000.0) as i64),
            _ => return Err(errors::usage(ctx, "--timeout needs seconds")),
        }
    }

    if options.tree && ctx.device_set.is_some() {
        output::line(
            "Note: no accessibility tree here. These simulators are in a separate folder (--set), and Xcode's test tool only sees your normal simulators. The screenshot still works.",
        );
    }
    let log = |line: &str| output::line(format!("  {}", style::out().dim(line)));
    let result = engine::shot(ctx, &options, &log).await?;
    output::lines(result_lines(&result, ctx.device_set.is_some()));
    Ok(exit::OK)
}

/// A shot result in words.
pub fn result_lines(r: &Value, custom_set: bool) -> Vec<String> {
    let settle = match s(r, "screenStability") {
        "identical" => "screen settled".to_string(),
        "small-animation" => format!(
            "screen settled; a small area kept moving ({}% of the screen) and was ignored",
            num(r, "changedPercent").map(|p| format!("{p:.2}")).unwrap_or_else(|| "?".into())
        ),
        _ => "screen still changing when the wait ended; the picture may be mid-change".to_string(),
    };
    let mut out = vec![format!(
        "Screenshot: {} ({settle}; {}×{} px, {} KB)",
        s(r, "screenshot"),
        int(r, "screenshotWidth"),
        int(r, "screenshotHeight"),
        int(r, "screenshotBytes") / 1024
    )];
    let granted = strs(r, "granted");
    if !granted.is_empty() {
        out.push(format!("Granted before launch: {}", granted.join(", ")));
    }
    let sim = match r.get("simulator").filter(|v| v.is_object()) {
        Some(sim) => {
            format!("{} ({}, {}, {})", s(sim, "name"), s(sim, "udid"), s(sim, "runtime"), s(r, "simulatorSource"))
        }
        None => "?".into(),
    };
    let installed = if boolean(r, "installed") == Some(true) { ", installed" } else { "" };
    out.push(format!("App: {} on {sim}{installed}", s(r, "bundleId")));
    if let Some(found) = boolean(r, "waitTextFound") {
        out.push(format!(
            "Wait text \"{}\": {}",
            opt_s(r, "waitText").unwrap_or(""),
            if found { "found" } else { "not found" }
        ));
    }
    if let Some(tree) = opt_s(r, "tree") {
        out.push(format!("Accessibility tree ({} elements):", opt_int(r, "treeElements").unwrap_or(0)));
        out.push(tree.to_string());
    } else if s(r, "treeStatus") == "unavailable" && custom_set {
        out.push("Accessibility tree: none (see the note at the top).".into());
    } else {
        out.push(format!(
            "Accessibility tree: {}{}",
            s(r, "treeStatus"),
            opt_s(r, "treeNote").map(|n| format!(". {n}")).unwrap_or_default()
        ));
    }
    let timings: Vec<String> =
        arr(r, "timings").iter().map(|t| format!("{} {} ms", s(t, "step"), int(t, "ms"))).collect();
    out.push(format!("Timings: {}; total {} ms", timings.join(", "), int(r, "totalMs")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_in_words() {
        let r = serde_json::json!({
            "screenshot": "/tmp/a.png", "screenStability": "small-animation", "changedPercent": 0.5,
            "screenshotWidth": 400, "screenshotHeight": 800, "screenshotBytes": 20480, "granted": ["photos"],
            "simulator": {"name": "iPhone", "udid": "U", "runtime": "iOS 27.0"}, "simulatorSource": "booted",
            "bundleId": "com.x", "installed": true, "waitTextFound": null, "tree": null, "treeStatus": "skipped",
            "treeNote": null, "timings": [{"step": "launch", "ms": 5}], "totalMs": 9
        });
        assert_eq!(
            result_lines(&r, false),
            vec![
                "Screenshot: /tmp/a.png (screen settled; a small area kept moving (0.50% of the screen) and was ignored; 400×800 px, 20 KB)",
                "Granted before launch: photos",
                "App: com.x on iPhone (U, iOS 27.0, booted), installed",
                "Accessibility tree: skipped",
                "Timings: launch 5 ms; total 9 ms",
            ]
        );
    }
}
