//! `fast-ios shot --app <app> [--udid <sim>] [--url <link>] [--wait <s|text>]
//! [--timeout <s>] [--out <dir>] [--no-tree]`. `shot --json` never reaches
//! here: dispatch runs the MCP tool for it.

use serde_json::Value;

use fios_core::{FiosError, Result};
use fios_shot::steps::Step;

use super::{arr, boolean, int, num, opt_int, opt_s, s, strs};
use crate::context::Ctx;
use crate::engine::{self, CacheRequest, ShotOptions};
use crate::errors::{self, exit};
use crate::{args, output, style, tools};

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

pub async fn run(ctx: &Ctx, p: &args::Parsed) -> Result<i32> {
    let Some(app) = p.value("--app") else {
        return Err(errors::usage(ctx, "shot needs --app <path to .app or folder>"));
    };
    // A wrong path is the first thing to report, before any note about the tree.
    // A project folder may get its app from the app cache instead.
    engine::shot_check_app(ctx, &app).await?;

    let mut options = ShotOptions {
        out_dir: p.value("--out").map(|o| fios_host::paths::expand_tilde(&o).display().to_string()),
        udid: p.value("--udid"),
        url: p.value("--url"),
        tree: !p.has("--no-tree"),
        session: !p.has("--no-session"),
        no_relaunch: p.has("--no-relaunch"),
        steps: p.shot_steps().iter().map(|(flag, v)| Step::parse(&args::step_text(flag, v))).collect::<Result<_>>()?,
        fresh: p.has("--fresh"),
        clean_status_bar: p.has("--clean-status-bar"),
        jpeg: p.has("--jpeg"),
        frame: p.has("--frame"),
        app,
        ..Default::default()
    };
    if let Some(w) = p.value("--max-width") {
        match tools::parse_int(&w) {
            Some(px) if px > 0 => options.max_width = Some(px),
            _ => return Err(errors::usage(ctx, "--max-width needs a positive number of pixels")),
        }
    }
    if let Some(sc) = p.value("--scale") {
        match tools::parse_double(&sc) {
            Some(f) if f > 0.0 && f <= 1.0 => options.scale = Some(f),
            _ => return Err(errors::usage(ctx, "--scale needs a number above 0 and at most 1")),
        }
    }
    options.grant = engine::validate_grant(&p.values("--grant"))?;
    options.cache = cache_request(|k| p.value(k))?;
    options.wait = p.value("--wait");
    if let Some(t) = p.value("--timeout") {
        match tools::parse_double(&t) {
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
    let screen = opt_s(r, "screen").map(|side| format!("{side} screen, ")).unwrap_or_default();
    let mut out = vec![format!(
        "Screenshot: {} ({screen}{settle}; {}×{} px, {} KB)",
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
    let steps = arr(r, "steps");
    for step in steps {
        out.push(match (boolean(step, "done"), opt_s(step, "screenshot")) {
            (Some(true), Some(picture)) => format!("Did \"{}\"; while held: {picture}", s(step, "step")),
            (Some(true), None) => {
                let note = opt_s(step, "note").map(|n| format!(" ({n})")).unwrap_or_default();
                format!("Did \"{}\"{note}", s(step, "step"))
            }
            _ => format!("Did not \"{}\": {}", s(step, "step"), s(step, "note")),
        });
    }
    // `steps` has the taps too.
    for tap in arr(r, "taps").iter().filter(|_| steps.is_empty()) {
        out.push(match (boolean(tap, "tapped"), s(tap, "place")) {
            (Some(true), "system") => format!("Tapped \"{}\" in a system alert", s(tap, "target")),
            (Some(true), _) => format!("Tapped \"{}\"", s(tap, "target")),
            _ => format!("Did not tap \"{}\": {}", s(tap, "target"), s(tap, "note")),
        });
    }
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
        let mut r = r;
        r["screen"] = "inner".into();
        assert!(result_lines(&r, false)[0].starts_with("Screenshot: /tmp/a.png (inner screen, screen settled;"));
        r["taps"] = serde_json::json!([
            {"target": "Allow", "tapped": true, "place": "system"},
            {"target": "Continue", "tapped": true, "place": "app"},
            {"target": "Done", "tapped": false, "note": "nothing appeared"}
        ]);
        let lines = result_lines(&r, false);
        assert!(lines.contains(&"Tapped \"Allow\" in a system alert".to_string()));
        assert!(lines.contains(&"Tapped \"Continue\"".to_string()));
        assert!(lines.contains(&"Did not tap \"Done\": nothing appeared".to_string()));
        r["steps"] = serde_json::json!([
            {"step": "hold Brake for 2", "done": true, "place": "app", "screenshot": "/tmp/a-hold-1.png"},
            {"step": "swipe up", "done": false, "note": "nothing appeared"}
        ]);
        let lines = result_lines(&r, false);
        assert!(lines.contains(&"Did \"hold Brake for 2\"; while held: /tmp/a-hold-1.png".to_string()));
        assert!(lines.contains(&"Did not \"swipe up\": nothing appeared".to_string()));
        assert!(!lines.iter().any(|l| l.starts_with("Tapped")), "steps already lists the taps");
    }
}
