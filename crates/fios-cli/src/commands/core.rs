//! profile, slim, off <simulator>, status, measure, watch, catalog, repairs.

use std::collections::BTreeSet;

use serde_json::Value;

use fios_core::Result;

use super::{arr, int, mb, s};
use crate::context::Ctx;
use crate::engine::{self, ProfileView, SimRef, SlimResult, StatusRow, WatchEvent};
use crate::errors::{self, exit};
use crate::style::{self, Styler, pad};
use crate::{args, output, tools};

/// The light set in words: what it keeps and why, what it turns off.
pub fn profile_lines(view: &ProfileView) -> Vec<String> {
    let p = &view.profile;
    let total = view.slimmable_count;
    let mut out = vec![format!("Light set: {}", p.name)];
    let n = p.keep.len();
    if n == 0 {
        out.push(if view.matched_rules == 0 {
            format!(
                "The app needs none of the services fast-ios can turn off, so all {total} are off. Keep one with --keep <category> (see `fast-ios catalog`)."
            )
        } else {
            format!("Keeps no services: all {total} are off.")
        });
    } else {
        out.push(format!("Keeps {n} service{} on:", if n == 1 { "" } else { "s" }));
        for (label, reasons) in &p.keep {
            out.push(format!("  {label}"));
            for r in reasons.iter().collect::<BTreeSet<_>>() {
                out.push(format!("      ← {r}"));
            }
        }
        out.push(format!("Turns off {} of {total} services.", p.disable.len()));
    }
    out.push(format!("Never turned off: {}", view.never_disabled.join(", ")));
    out
}

/// A progress line under a step: indented and dimmed.
fn step_log(line: &str) {
    output::line(format!("  {}", style::out().dim(line)));
}

pub async fn profile(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let p = args::simple("profile", words)?;
    let Some(path) = p.first_positional() else {
        return Err(errors::usage(ctx, "profile needs an app or folder"));
    };
    let keep = engine::validate_keep(&p.values("--keep"))?;
    let (app_path, view) = engine::profile(ctx, &path, &keep).await?;
    output::line(format!("App: {app_path}"));
    output::lines(profile_lines(&view));
    Ok(exit::OK)
}

/// What `slim` did, in words.
pub fn slim_report(result: &SlimResult, device: &SimRef) -> Vec<String> {
    let mut out = vec![format!("Changed: {} disabled, {} re-enabled.", result.disabled.len(), result.reenabled.len())];
    out.push(match &result.not_honoured {
        None => format!("{} is stopped; it starts light next time.", device.name),
        Some(missing) if missing.is_empty() && result.live => {
            "Made light while it runs, without a restart; verified: launchd reports every override.".into()
        }
        Some(missing) if missing.is_empty() => "Booted and verified: launchd reports every override.".into(),
        Some(missing) => format!("Booted, but {} overrides are not active: {}", missing.len(), missing.join(", ")),
    });
    out
}

pub async fn slim(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let p = args::simple("slim", words)?;
    let Some(selector) = p.first_positional() else {
        return Err(errors::usage(ctx, "slim needs a simulator"));
    };
    let device = engine::resolve_simulator(ctx, &selector).await?;
    let app = p.value("--app");
    let view =
        engine::resolve_profile(ctx, app.as_deref(), &p.values("--keep"), p.has("--full"), p.has("--strict")).await?;
    if view.profile.app_path.is_some() && app.is_some() {
        output::lines(profile_lines(&view));
        engine::set_default_profile(ctx, &view.profile).await?;
    }
    output::line(format!(
        "Making {} ({}, {}) light with the light set {}…",
        device.name, device.udid, device.runtime_name, view.profile.name
    ));
    let result = engine::slim(ctx, &device, &view.profile, p.has("--boot"), &step_log).await?;
    output::lines(slim_report(&result, &device));
    if let Some(v) = engine::savings(ctx).await {
        output::savings(&serde_json::json!({ "savings": v }));
    }
    Ok(exit::OK)
}

pub async fn off(ctx: &Ctx, words: &[String], verbose: bool) -> Result<i32> {
    let p = args::simple("off", words)?;
    let Some(selector) = p.first_positional() else {
        return super::simple::off_all(ctx, verbose).await;
    };
    let device = engine::resolve_simulator(ctx, &selector).await?;
    output::line(format!("Making {} full again…", device.name));
    let quiet = |_: &str| {};
    let log: engine::Log<'_> = if verbose { &step_log } else { &quiet };
    let reenabled = engine::restore(ctx, &device, p.has("--boot"), log).await?;
    output::line(if reenabled.is_empty() {
        format!("{} was already full.", device.name)
    } else {
        format!("{} is full again.", device.name)
    });
    Ok(exit::OK)
}

/// One line per simulator for `fast-ios status`.
pub fn status_lines(rows: &[StatusRow], verbose: bool, s: Styler) -> Vec<String> {
    let mut out = Vec::new();
    if rows.is_empty() {
        out.push(s.code("No simulators yet. Create one in Xcode, or run `fast-ios run` in your app's folder."));
    }
    for d in rows {
        let light = s.state(d.light);
        let running = if d.booted { s.bold("running") } else { s.dim("stopped") };
        let profile = if verbose {
            let name = d
                .profile_name
                .clone()
                .unwrap_or_else(|| if d.disabled_count > 0 { "set outside fast-ios".into() } else { String::new() });
            s.dim(&name)
        } else {
            String::new()
        };
        let memory = d
            .memory
            .map(|(bytes, processes)| {
                s.bold(&mb(bytes)) + &(if verbose { format!(", {processes} processes") } else { String::new() })
            })
            .unwrap_or_default();
        let udid = if verbose { s.dim(&d.udid) } else { String::new() };
        let holder = if d.holder.is_empty() { String::new() } else { s.dim(&d.holder) };
        let parts = [d.name.clone(), s.dim(&d.runtime_name), running, light, holder, profile, memory, udid];
        let kept: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        out.push(kept.join(&s.dim(" · ")));
    }
    out
}

pub async fn status(ctx: &Ctx, verbose: bool) -> Result<i32> {
    let rows = engine::status_rows(ctx).await?;
    output::lines(status_lines(&rows, verbose, style::out()));
    let (_, leases) =
        engine::scoped(ctx, async { Ok::<_, fios_core::FiosError>(fios_lease::status::snapshot()) }).await?;
    output::lines(fios_lease::status::queue_lines(&leases));
    if rows.iter().any(|r| r.booted)
        && let Some(v) = engine::savings(ctx).await
    {
        output::savings(&serde_json::json!({ "savings": v }));
    }
    Ok(exit::OK)
}

pub async fn measure(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let p = args::simple("measure", words)?;
    let Some(selector) = p.first_positional() else {
        return Err(errors::usage(ctx, "measure needs a simulator"));
    };
    let device = engine::resolve_simulator(ctx, &selector).await?;
    let procs = engine::measure(ctx, &device).await?;
    let total: i64 = procs.iter().map(|p| p.bytes).sum();
    output::line(format!(
        "{} ({}): {} processes, {} summed footprint",
        device.name,
        device.udid,
        procs.len(),
        mb(total)
    ));
    for p in procs.iter().take(15) {
        output::line(format!("  {} {} [{}]", pad(&mb(p.bytes), 9), p.name, p.pid));
    }
    Ok(exit::OK)
}

/// A `watch` event in words (None for "watching", which has its own lines).
pub fn watch_event_line(e: &WatchEvent) -> Option<String> {
    let udid = e.udid.clone().unwrap_or_default();
    match e.event.as_str() {
        "skipped" => Some(format!("{udid}: already starting; run `fast-ios slim {udid}` to make it light.")),
        "slimmed" => {
            Some(format!("{udid}: made light before its first start ({} services off).", e.disabled_count.unwrap_or(0)))
        }
        "error" => Some(format!("{udid}: could not make it light: {}", e.message.clone().unwrap_or_default())),
        _ => None,
    }
}

pub async fn watch(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let p = args::simple("watch", words)?;
    let view = engine::resolve_profile(
        ctx,
        p.value("--app").as_deref(),
        &p.values("--keep"),
        p.has("--full"),
        p.has("--strict"),
    )
    .await?;
    let profile = view.profile;
    let folders = engine::watch_folders(ctx);
    let json = ctx.json;
    let emit = |e: WatchEvent| {
        if json {
            if let Ok(v) = fios_core::json::to_value(&e) {
                output::json_line(&v);
            }
        } else if let Some(line) = watch_event_line(&e) {
            output::line(line);
        }
    };
    if json {
        let mut start = WatchEvent::new("watching");
        start.set_folders = Some(folders.clone());
        start.profile = Some(engine::ProfileSummary::of(&profile));
        emit(start);
    } else {
        output::line(format!("Watching {}", folders.join(", ")));
        output::line(format!(
            "New simulators get the light set {} ({} services off) before their first start. Ctrl-C to stop.",
            profile.name,
            profile.disable.len()
        ));
    }
    let watching = engine::watch(ctx, &folders, &profile, &emit);
    match p.value("--heal") {
        Some(app) => {
            let heal_emit = |e: &Value| super::heal::print_event(e, json);
            // Healing runs beside the watcher until the watch ends; its
            // failures do not stop the watch.
            tokio::select! {
                watched = watching => watched?,
                _ = engine::heal_booted(ctx, &app, &heal_emit) => {}
            }
        }
        None => watching.await?,
    }
    Ok(exit::OK)
}

/// `fast-ios catalog` in words.
pub fn catalog_lines(categories: &[engine::CatalogCategory]) -> Vec<String> {
    let mut out = Vec::new();
    for c in categories {
        out.push(format!("{} [{}] ~{} MB", c.name, c.id, c.approx_memory_mb));
        out.push(format!("  Off means: {}", c.downside));
        for (label, description) in &c.services {
            out.push(format!("    {label}  {description}"));
        }
    }
    out
}

pub fn catalog(_ctx: &Ctx) -> Result<i32> {
    output::lines(catalog_lines(&engine::catalog()?));
    Ok(exit::OK)
}

/// `fast-ios repairs` in words, from the repairs tool's output.
pub fn repairs_lines(r: &Value) -> Vec<String> {
    let events = arr(r, "repairs");
    let mut out = Vec::new();
    if events.is_empty() {
        out.push("No repairs yet.".to_string());
    }
    for e in events {
        out.push(format!(
            "{} {} {} for {} in {} ms",
            s(e, "time"),
            s(e, "event"),
            s(e, "label"),
            s(e, "bundleIdentifier"),
            int(e, "repairMs")
        ));
    }
    if let Some(learned) = r.get("learned").and_then(Value::as_object) {
        for (app, labels) in learned {
            let names: Vec<&str> =
                labels.as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            out.push(format!("Learned for {app}: {}", names.join(", ")));
        }
    }
    out
}

pub async fn repairs(ctx: &Ctx, words: &[String]) -> Result<i32> {
    let r = call_tool(ctx, "repairs", words).await?;
    output::lines(repairs_lines(&r));
    Ok(exit::OK)
}

/// A tool run from CLI words (`callFromCLI`): the arguments, the required
/// check in CLI words, the tool.
pub async fn call_tool(ctx: &Ctx, name: &str, words: &[String]) -> Result<Value> {
    let Some(tool) = tools::named(name) else {
        return Err(fios_core::FiosError::internal(format!("no tool {name}")));
    };
    let arguments = tools::cli_arguments(tool, words)?;
    tools::check_required(tool, &arguments)?;
    engine::tool(ctx, name, arguments, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use fios_core::model::SlimProfile;
    use std::collections::BTreeMap;

    fn view(keep: &[(&str, &[&str])], matched: usize) -> ProfileView {
        let keep: BTreeMap<String, Vec<String>> =
            keep.iter().map(|(k, r)| (k.to_string(), r.iter().map(|s| s.to_string()).collect())).collect();
        ProfileView {
            profile: SlimProfile { name: "auto: A.app".into(), app_path: None, keep, disable: vec!["x".into(); 3] },
            matched_rules: matched,
            slimmable_count: 40,
            never_disabled: vec!["com.apple.SpringBoard".into(), "com.apple.backboardd".into()],
        }
    }

    #[test]
    fn profile_in_words() {
        let lines = profile_lines(&view(&[("com.apple.chronod", &["b", "a", "a"])], 1));
        assert_eq!(
            lines,
            vec![
                "Light set: auto: A.app",
                "Keeps 1 service on:",
                "  com.apple.chronod",
                "      ← a",
                "      ← b",
                "Turns off 3 of 40 services.",
                "Never turned off: com.apple.SpringBoard, com.apple.backboardd",
            ]
        );
        assert!(profile_lines(&view(&[], 0))[1].starts_with("The app needs none"));
        assert_eq!(profile_lines(&view(&[], 2))[1], "Keeps no services: all 40 are off.");
    }

    #[test]
    fn status_in_words() {
        let row = StatusRow {
            udid: "U".into(),
            name: "iPhone".into(),
            runtime_name: "iOS 27.0".into(),
            booted: true,
            light: true,
            disabled_count: 3,
            profile_name: None,
            memory: Some((800 * 1_048_576, 90)),
            holder: String::new(),
        };
        assert_eq!(
            status_lines(std::slice::from_ref(&row), false, Styler::PLAIN),
            vec!["iPhone · iOS 27.0 · running · light · 800 MB"]
        );
        assert_eq!(
            status_lines(&[row], true, Styler::PLAIN),
            vec!["iPhone · iOS 27.0 · running · light · set outside fast-ios · 800 MB, 90 processes · U"]
        );
        assert_eq!(status_lines(&[], false, Styler::PLAIN).len(), 1);
    }

    #[test]
    fn slim_in_words() {
        let device =
            SimRef { udid: "U".into(), name: "iPhone".into(), runtime_name: "iOS 27.0".into(), ..Default::default() };
        let r = SlimResult { disabled: vec!["a".into()], reenabled: vec![], not_honoured: Some(vec![]), live: true };
        assert_eq!(
            slim_report(&r, &device)[1],
            "Made light while it runs, without a restart; verified: launchd reports every override."
        );
        let stopped = SlimResult { not_honoured: None, ..r };
        assert_eq!(slim_report(&stopped, &device)[1], "iPhone is stopped; it starts light next time.");
    }

    #[test]
    fn repairs_in_words() {
        let r = serde_json::json!({"repairs": [{"time": "T", "event": "repaired", "label": "L", "bundleIdentifier": "B", "repairMs": 12}],
                                   "learned": {"B": ["L", "M"]}});
        assert_eq!(repairs_lines(&r), vec!["T repaired L for B in 12 ms", "Learned for B: L, M"]);
        assert_eq!(repairs_lines(&serde_json::json!({"repairs": [], "learned": {}})), vec!["No repairs yet."]);
    }
}
