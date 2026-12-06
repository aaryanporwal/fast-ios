//! The welcome, `fast-ios` alone, on, off, their dry runs, uninstall and the
//! background helper.

use serde_json::{Value, json};

use fios_core::Result;

use crate::context::{Ctx, tilde};
use crate::engine::{self, AutoConfig, Home, Leftover, OffResult, OnResult, SwitchError, SwitchPlan};
use crate::errors::exit;
use crate::output;
use crate::style::{self, Styler, pad};

const WELCOME: &str = "Welcome to fast-ios. It makes iOS simulators light: it turns off background services an app does not need, so a simulator needs about a third of the memory.\nTo keep every simulator light from now on, run: fast-ios on\n";

/// Shown once, the first time any command runs (a marker in the state folder).
pub fn welcome_once() {
    let marker = fios_host::paths::state_file("welcomed");
    if marker.exists() {
        return;
    }
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&marker, b"");
    output::raw_err(WELCOME);
    if fios_analytics::status().is_on() {
        output::raw_err(
            "fast-ios shares anonymous usage counts (no code, paths or personal data). Turn off: fast-ios analytics off\n",
        );
    }
}

// MARK: - fast-ios alone

/// What to do next, in one sentence.
pub fn next_step(home: &Home) -> String {
    if !home.is_on {
        return "run `fast-ios on` to keep every simulator light.".into();
    }
    if home.simulators == 0 {
        return "create a simulator in Xcode, or run `fast-ios run` in your app's folder.".into();
    }
    if let Some(full) = home.running.iter().find(|r| !r.light) {
        return format!(
            "{} is running full. Run `fast-ios on` to make it light now, without restarting it.",
            full.name
        );
    }
    if home.running.is_empty() {
        return "start a simulator as usual (Xcode, or `fast-ios run` in your app's folder). It starts light.".into();
    }
    "nothing to do. `fast-ios help` lists everything else.".into()
}

/// "Saving about 2.1 GB compared with a full simulator (estimated: …)."
pub fn saving_line(t: &engine::Saving, st: Styler) -> String {
    let amount = format!("about {:.1} GB", t.saved_bytes as f64 / 1_073_741_824.0);
    let compared = if t.count == 1 { "a full simulator".to_string() } else { format!("{} full simulators", t.count) };
    let basis = match t.source.as_str() {
        "measured" => "measured on this Mac when it ran full".to_string(),
        "sameModel" => "measured on this Mac with the same model running full".to_string(),
        _ => format!("an estimate: the full size is {}", t.estimate_description),
    };
    let mut line = format!("Saving {} compared with {compared} ({basis}).", st.accent(&amount));
    if t.settling {
        line.push(' ');
        line += &st.dim(
            "Too early to be sure: memory climbs for about 3 minutes after a start, so the saving will shrink a little.",
        );
    }
    line
}

/// What lanes save and the whole picture: what the running simulators use
/// now, and what they would use without fast-ios.
pub fn memory_lines(s: &fios_core::savings::Summary, st: Styler) -> Vec<String> {
    use fios_core::savings::gb;
    let mut out = Vec::new();
    if s.running == 0 {
        return out;
    }
    if s.lane_saved > 0 {
        out.push(format!(
            "Lanes save {}: {} copies of your app share one simulator instead of starting {} more.",
            st.accent(&format!("about {}", gb(s.lane_saved))),
            s.lanes,
            s.simulators_avoided
        ));
    }
    let using = st.bold(&gb(s.using));
    out.push(if s.saved() > 0 {
        format!(
            "{} simulators use {using} now; without fast-ios they would use about {}.",
            st.bold("Memory:"),
            gb(s.without_fast_ios())
        )
    } else {
        format!("{} simulators use {using} now.", st.bold("Memory:"))
    });
    out
}

/// `fast-ios` alone, in words.
pub fn home_lines(h: &Home, verbose: bool, device_set: Option<&str>, st: Styler, width: Option<usize>) -> Vec<String> {
    let mut out = vec![format!("{} {}", st.accent("fast-ios"), st.dim(crate::VERSION))];
    let automatic = st.bold("Automatic:");
    if h.is_on && !h.agent_loaded {
        out.push(format!(
            "{automatic} {}. {}",
            st.caution("on, but its background helper is not running"),
            st.code("Run `fast-ios on` again.")
        ));
    } else if h.is_on {
        out.push(format!("{automatic} {}. Every simulator stays light.", st.good("on")));
        out.push(st.dim(&h.light_sentence));
        if let Some(last) = &h.last_action {
            out.push(st.dim(last));
        }
    } else if let Some((set, label)) = &h.other_helper {
        // Only a helper for these same simulators matters here.
        let scope =
            set.as_ref().map(|s| format!("the simulators in {s}")).unwrap_or_else(|| "your normal simulators".into());
        out.push(format!(
            "{automatic} {} here, but another fast-ios helper is running and keeps {scope} light{}",
            st.caution("off"),
            if verbose { format!(" ({label}).") } else { ".".into() }
        ));
    } else {
        out.push(format!("{automatic} {}.", st.caution("off")));
    }
    out.push(format!(
        "{} {}, {}, {} running.",
        st.bold("Simulators:"),
        h.simulators,
        st.good(&format!("{} light", h.light)),
        h.running.len()
    ));
    let name_width =
        h.running.iter().map(|d| format!("{} ({})", d.name, d.runtime_name).chars().count()).max().unwrap_or(0).min(28);
    for d in &h.running {
        let name = format!("{} ({})", d.name, d.runtime_name);
        if st.is_plain() {
            let used = d.used_mb.map(|m| format!(", using {m} MB")).unwrap_or_default();
            out.push(format!("  {name} is running {}{used}", if d.light { "light" } else { "full" }));
        } else {
            // Coloured: aligned columns and a bar of its memory against a full simulator's.
            let padded = pad(&name, name_width.max(name.chars().count()));
            let state = if d.light { "light" } else { "full" };
            // Visible width so far, so the bar shrinks (or goes) to fit the terminal.
            let prefix = 2 + padded.chars().count() + 13 + state.len() + 1 + if d.used_mb.is_none() { 0 } else { 15 };
            let room = width.unwrap_or(100) as i64 - prefix as i64 - 3;
            let memory = d
                .used_mb
                .map(|used| {
                    let bar = if room >= 8 {
                        format!("  {}", st.bar(used, d.full_mb, room.min(20), d.light))
                    } else {
                        String::new()
                    };
                    format!(" using {}{bar}", st.bold(&format!("{used:5} MB")))
                })
                .unwrap_or_default();
            out.push(format!("  {padded}  is running {},{memory}", st.state(d.light)));
        }
        if !h.is_on && d.light_until_restart {
            out.push(st.dim("    Still light until its next start: fast-ios was turned off while it ran."));
        }
    }
    if let Some(saving) = h.saving.as_ref().filter(|s| s.saved_bytes > 0) {
        out.push(saving_line(saving, st));
    }
    out.extend(memory_lines(&h.summary, st));
    // What the pool holds and why.
    if !h.pool.is_empty() {
        out.push(format!("{} {}", st.bold("Pool:"), st.dim("simulators fast-ios made for `run` and `lease`")));
        out.extend(h.pool.iter().map(|l| format!("  {}", st.dim(l))));
    }
    if verbose {
        out.push(st.dim(&format!(
            "Helper: {} ({}), {}, log {}",
            h.agent_label,
            tilde(&h.plist_path),
            if h.agent_loaded { "loaded" } else { "not loaded" },
            tilde(&h.log_path)
        )));
        if let Some(set) = device_set {
            out.push(st.dim(&format!("Device set: {set}")));
        }
    }
    if h.simslim_conflict {
        out.push(format!(
            "{} {}",
            st.caution("Note:"),
            st.code("simslim is also making simulators light on this Mac. Run `fast-ios doctor` before `fast-ios on`.")
        ));
    }
    if let Some(hint) = &h.menu_bar_hint {
        out.push(format!("{} {}", st.bold("Menu bar:"), st.code(hint)));
    }
    out.push(String::new());
    out.push(format!("{} {}", st.bold("Next:"), st.code(&next_step(h))));
    out
}

pub async fn home(ctx: &Ctx, verbose: bool) -> Result<i32> {
    let h = engine::home(ctx).await?;
    output::lines(home_lines(&h, verbose, ctx.device_set_str().as_deref(), style::out(), style::terminal_width()));
    Ok(exit::OK)
}

// MARK: - on and off

/// A switch error in plain words: what happened, then the next step.
fn fail_switch(ctx: &Ctx, e: &SwitchError) -> i32 {
    if ctx.json {
        output::json(&json!({"schemaVersion": fios_core::SCHEMA_VERSION,
            "error": {"code": e.code, "message": e.message, "nextStep": e.next_step}}));
    } else {
        let st = style::out();
        output::line(format!("{} {}", st.bad("Stopped:"), e.message));
        output::line(format!("{} {}", st.bold("Next:"), st.code(&e.next_step)));
    }
    exit::FAILURE
}

pub fn on_json(r: &OnResult) -> Value {
    json!({
        "schemaVersion": fios_core::SCHEMA_VERSION, "on": true, "agentLabel": r.agent_label, "alreadyOn": r.already_on,
        "madeLight": r.made_light, "alreadyLight": r.already_light, "madeLightRunning": r.made_light_running,
        "runningLeftAlone": r.running_left_alone,
    })
}

pub fn on_lines(r: &OnResult, light_sentence: &str, verbose: bool, config: &AutoConfig, st: Styler) -> Vec<String> {
    let mut out = Vec::new();
    let total = r.made_light.len() as i64 + r.made_light_running.len() as i64 + r.already_light;
    let count = st.good(&format!("{total} simulator{} light", if total == 1 { " is" } else { "s are" }));
    let changed = !r.made_light.is_empty() || !r.made_light_running.is_empty();
    if r.already_on {
        out.push(format!(
            "fast-ios is {}{}: {count}.",
            st.good("already on"),
            if changed { "" } else { ". Nothing was changed" }
        ));
    } else {
        out.push(format!(
            "fast-ios is {}: {count} now, and new ones will be light from their first start.",
            st.good("on")
        ));
    }
    out.push(light_sentence.to_string());
    if r.already_on && !r.made_light.is_empty() {
        out.push(format!("Made light again: {} (not running).", r.made_light.join(", ")));
    }
    if !r.made_light_running.is_empty() {
        let one = r.made_light_running.len() == 1;
        out.push(format!(
            "{} {} running full and {} light now, without a restart. Your apps keep running.",
            r.made_light_running.join(", "),
            if one { "was" } else { "were" },
            if one { "is" } else { "are" }
        ));
    }
    if !r.running_left_alone.is_empty() {
        let one = r.running_left_alone.len() == 1;
        out.push(format!(
            "{} could not be made light while {}; {} light the next time {}.",
            r.running_left_alone.join(", "),
            if one { "it runs" } else { "they run" },
            if one { "it becomes" } else { "they become" },
            if one { "it starts" } else { "they start" }
        ));
    }
    if verbose {
        out.push(format!(
            "Helper {} installed at {}; log {}.",
            r.agent_label,
            tilde(&config.plist_path),
            tilde(&config.log_path)
        ));
    }
    out
}

pub async fn on(ctx: &Ctx, verbose: bool) -> Result<i32> {
    if ctx.json {
        return Ok(match engine::turn_on(ctx, &|_| {}).await {
            Ok(r) => {
                let mut v = on_json(&r);
                if let Some(s) = engine::savings(ctx).await {
                    v["savings"] = s;
                }
                output::json(&v);
                exit::OK
            }
            Err(e) => fail_switch(ctx, &e),
        });
    }
    let config = engine::auto_config(ctx);
    let log = |line: &str| output::line(style::out().dim(line));
    let r = match engine::turn_on(ctx, &log).await {
        Ok(r) => r,
        Err(e) => return Ok(fail_switch(ctx, &e)),
    };
    let sentence = engine::light_sentence()?;
    output::lines(on_lines(&r, &sentence, verbose, &config, style::out()));
    if let Some(v) = engine::savings(ctx).await {
        output::savings(&json!({ "savings": v }));
    }
    Ok(exit::OK)
}

pub fn off_json(r: &OffResult) -> Value {
    json!({
        "schemaVersion": fios_core::SCHEMA_VERSION, "on": false, "agentRemoved": r.agent_removed,
        "madeFull": r.made_full, "runningFullAfterRestart": r.running_full_after_restart,
    })
}

pub fn off_lines(r: &OffResult, was_on: bool, config: &AutoConfig, st: Styler) -> Vec<String> {
    let mut out = Vec::new();
    let changed = r.made_full.len() + r.running_full_after_restart.len();
    if !was_on && changed == 0 {
        out.push("fast-ios was already off. Nothing changed.".to_string());
        return out;
    }
    let mut parts = vec!["its background helper no longer runs".to_string()];
    let (full, later) = (r.made_full.len(), r.running_full_after_restart.len());
    if full > 0 {
        parts.push(format!(
            "{} full again",
            st.bold(&format!("{full} stopped simulator{}", if full == 1 { " is" } else { "s are" }))
        ));
    }
    if later > 0 {
        parts.push(format!(
            "{later} running simulator{} full at {} next start",
            if later == 1 { " becomes" } else { "s become" },
            if later == 1 { "its" } else { "their" }
        ));
    }
    let joined = if parts.len() > 1 {
        format!("{} and {}", parts[..parts.len() - 1].join(", "), parts[parts.len() - 1])
    } else {
        parts[0].clone()
    };
    out.push(format!("fast-ios is {}: {joined}.", st.caution("off")));
    if r.agent_removed {
        out.push(format!("Removed: the background helper {} ({}).", config.label, tilde(&config.plist_path)));
    }
    if !r.made_full.is_empty() {
        out.push(format!("Made full: {}.", r.made_full.join(", ")));
    }
    out
}

/// What is still on this Mac after `off`, and the one way to remove it all.
pub fn leftover_lines(still_light: &[String], found: &[Leftover], st: Styler) -> Vec<String> {
    let mut left: Vec<String> = Vec::new();
    if !still_light.is_empty() {
        let one = still_light.len() == 1;
        left.push(format!(
            "{} {} still light in memory until {} next start (quit and start {} again to be full now).",
            still_light.join(", "),
            if one { "is" } else { "are" },
            if one { "its" } else { "their" },
            if one { "it" } else { "them" }
        ));
    }
    for item in found.iter().filter(|i| i.kind != "helper") {
        left.push(if item.path.is_empty() {
            format!("{}.", item.what)
        } else {
            format!("{}: {}", item.what, item.path)
        });
    }
    if left.is_empty() {
        return vec!["Nothing of fast-ios is left on this Mac.".into()];
    }
    let mut out = vec!["Still here:".to_string()];
    out.extend(left.iter().map(|l| format!("  {l}")));
    out.push(format!(
        "{} {}",
        st.bold("Next:"),
        st.code("nothing, if you may use fast-ios again. To remove every trace: `fast-ios uninstall`.")
    ));
    out
}

pub async fn off_all(ctx: &Ctx, _verbose: bool) -> Result<i32> {
    if ctx.json {
        return Ok(match engine::turn_off(ctx).await {
            Ok(r) => {
                output::json(&off_json(&r));
                exit::OK
            }
            Err(e) => fail_switch(ctx, &e),
        });
    }
    let config = engine::auto_config(ctx);
    let was_on = std::path::Path::new(&config.plist_path).exists();
    let r = match engine::turn_off(ctx).await {
        Ok(r) => r,
        Err(e) => return Ok(fail_switch(ctx, &e)),
    };
    let st = style::out();
    output::lines(off_lines(&r, was_on, &config, st));
    let found = engine::leftovers(ctx).await?;
    output::lines(leftover_lines(&r.running_full_after_restart, &found, st));
    Ok(exit::OK)
}

fn short_list(names: &[String]) -> String {
    if names.len() <= 3 { names.join(", ") } else { format!("{} and {} more", names[..3].join(", "), names.len() - 3) }
}

pub fn plan_json(p: &SwitchPlan, turning_on: bool) -> Value {
    let blocked = match &p.blocked_by {
        Some(b) => json!({"code": b.code, "message": b.message, "nextStep": b.next_step}),
        None => Value::Null,
    };
    json!({
        "schemaVersion": fios_core::SCHEMA_VERSION, "dryRun": true, "turningOn": turning_on,
        "agentLabel": p.agent_label, "changesAgent": p.changes_agent,
        "wouldChange": p.would_change, "running": p.running, "blockedBy": blocked,
    })
}

pub fn plan_lines(p: &SwitchPlan, turning_on: bool, st: Styler) -> Vec<String> {
    let mut out = vec![format!("{} {}", st.bold("Dry run:"), st.dim("nothing was changed."))];
    if let Some(b) = &p.blocked_by {
        out.push(b.message.clone());
        out.push(format!("Next: {}", b.next_step));
        return out;
    }
    let n = p.would_change.len();
    let r = p.running.len();
    let s = |n: usize| if n == 1 { "" } else { "s" };
    if turning_on {
        out.push("fast-ios on would start the background helper, so new simulators start light.".into());
        out.push(if n == 0 {
            "No stopped simulator would change.".into()
        } else {
            format!("{n} stopped simulator{} would become light: {}.", s(n), short_list(&p.would_change))
        });
        if r > 0 {
            out.push(format!(
                "{r} running simulator{} would become light now, without a restart: {}.",
                s(r),
                short_list(&p.running)
            ));
        }
    } else {
        out.push(if p.changes_agent {
            "fast-ios off would stop and remove the background helper.".into()
        } else {
            "No fast-ios helper is installed here, so none would be removed.".into()
        });
        out.push(if n == 0 {
            "No stopped simulator would change.".into()
        } else {
            format!("{n} stopped simulator{} would become full: {}.", s(n), short_list(&p.would_change))
        });
        if r > 0 {
            out.push(format!(
                "{r} running simulator{} would get its services back now and be fully normal after the next start: {}.",
                s(r),
                short_list(&p.running)
            ));
        }
    }
    out.push("Run the same command without --dry-run to do it.".into());
    out
}

/// `fast-ios on --dry-run` and `fast-ios off --dry-run`: say what would
/// change, change nothing.
pub async fn dry_run(ctx: &Ctx, turning_on: bool) -> Result<i32> {
    let p = engine::plan(ctx, turning_on).await?;
    if ctx.json {
        output::json(&plan_json(&p, turning_on));
    } else {
        output::lines(plan_lines(&p, turning_on, style::out()));
    }
    Ok(exit::OK)
}

// MARK: - uninstall

/// `fast-ios uninstall`: off, then delete fast-ios's own files, then say
/// exactly what is left for the person to remove (the app, the command link).
pub async fn uninstall(ctx: &Ctx, dry_run: bool) -> Result<i32> {
    let config = engine::auto_config(ctx);
    let st = style::out();
    if dry_run {
        let before = engine::leftovers(ctx).await?;
        output::lines(uninstall_dry_run_lines(&before, st));
        return Ok(exit::OK);
    }
    let r = match engine::turn_off(ctx).await {
        Ok(r) => r,
        Err(e) => return Ok(fail_switch(ctx, &e)),
    };
    output::line(format!(
        "fast-ios is {}{}.",
        st.caution("off"),
        if r.agent_removed { format!(": removed the background helper {}", config.label) } else { String::new() }
    ));
    let (removed, failed) = engine::remove_leftovers(&engine::leftovers(ctx).await?);
    for i in &removed {
        output::line(format!("Removed {}: {}", i.what, i.path));
    }
    for (i, why) in &failed {
        output::line(format!("{} {}: {why}", st.bad("Could not remove"), i.path));
    }
    if !r.running_full_after_restart.is_empty() {
        output::line(format!(
            "{} still run light in memory until their next start; nothing is stored for them any more.",
            r.running_full_after_restart.join(", ")
        ));
    }
    let manual = engine::leftovers(ctx).await?;
    if manual.is_empty() {
        output::line(st.good("Every trace of fast-ios is gone from this Mac."));
    } else {
        output::line("Left for you to remove:");
        for i in &manual {
            output::line(format!(
                "  {}{}: {}",
                i.what,
                if i.path.is_empty() { String::new() } else { format!(" ({})", i.path) },
                i.how_to_remove.as_deref().unwrap_or("delete it")
            ));
        }
    }
    Ok(if failed.is_empty() { exit::OK } else { exit::FAILURE })
}

pub fn uninstall_dry_run_lines(before: &[Leftover], st: Styler) -> Vec<String> {
    let mut out = vec![
        format!("{} {}", st.bold("Dry run:"), st.dim("nothing was changed.")),
        "fast-ios uninstall would run `fast-ios off`, then delete:".to_string(),
    ];
    out.extend(before.iter().filter(|i| i.removable).map(|i| format!("  {}: {}", i.what, i.path)));
    let manual: Vec<&Leftover> = before.iter().filter(|i| !i.removable).collect();
    if !manual.is_empty() {
        out.push("You would remove these yourself:".into());
        for i in manual {
            out.push(format!(
                "  {}{}: {}",
                i.what,
                if i.path.is_empty() { String::new() } else { format!(" ({})", i.path) },
                i.how_to_remove.as_deref().unwrap_or("")
            ));
        }
    }
    out
}

// MARK: - the background helper

/// `fast-ios _agent`: each log line is "<ISO date> <what happened>".
pub async fn agent(ctx: &Ctx) -> Result<i32> {
    let log =
        |line: &str| output::line(format!("{} {line}", fios_core::json::date::format(&fios_core::json::date::now())));
    engine::run_agent(ctx, &log).await?;
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_in_words() {
        let r = OnResult {
            agent_label: "dev.fast-ios.auto".into(),
            already_on: false,
            made_light: vec!["A".into()],
            already_light: 1,
            made_light_running: vec!["B".into()],
            running_left_alone: vec![],
        };
        let lines = on_lines(&r, "S", false, &AutoConfig::default(), Styler::PLAIN);
        assert_eq!(
            lines[0],
            "fast-ios is on: 3 simulators are light now, and new ones will be light from their first start."
        );
        assert_eq!(lines[1], "S");
        assert_eq!(lines[2], "B was running full and is light now, without a restart. Your apps keep running.");
        let again = OnResult { already_on: true, made_light: vec![], made_light_running: vec![], ..r };
        assert_eq!(
            on_lines(&again, "S", false, &AutoConfig::default(), Styler::PLAIN)[0],
            "fast-ios is already on. Nothing was changed: 1 simulator is light."
        );
    }

    #[test]
    fn off_in_words() {
        let r = OffResult {
            agent_removed: false,
            made_full: vec!["A".into(), "B".into()],
            running_full_after_restart: vec!["C".into()],
        };
        let lines = off_lines(&r, true, &AutoConfig::default(), Styler::PLAIN);
        assert_eq!(
            lines[0],
            "fast-ios is off: its background helper no longer runs, 2 stopped simulators are full again and 1 running simulator becomes full at its next start."
        );
        assert_eq!(
            off_lines(&OffResult::default(), false, &AutoConfig::default(), Styler::PLAIN),
            vec!["fast-ios was already off. Nothing changed."]
        );
        assert_eq!(leftover_lines(&[], &[], Styler::PLAIN), vec!["Nothing of fast-ios is left on this Mac."]);
    }

    #[test]
    fn plan_in_words() {
        let p = SwitchPlan {
            agent_label: "L".into(),
            changes_agent: true,
            would_change: vec!["A".into(), "B".into(), "C".into(), "D".into()],
            running: vec![],
            blocked_by: None,
        };
        let lines = plan_lines(&p, true, Styler::PLAIN);
        assert_eq!(lines[0], "Dry run: nothing was changed.");
        assert_eq!(lines[2], "4 stopped simulators would become light: A, B, C and 1 more.");
        assert_eq!(plan_json(&p, true)["blockedBy"], Value::Null);
    }

    #[test]
    fn home_next_step() {
        let mut h = Home::default();
        assert_eq!(next_step(&h), "run `fast-ios on` to keep every simulator light.");
        h.is_on = true;
        h.agent_loaded = true;
        assert!(next_step(&h).starts_with("create a simulator"));
        h.simulators = 1;
        assert!(next_step(&h).starts_with("start a simulator"));
        let lines = home_lines(&h, false, None, Styler::PLAIN, None);
        assert_eq!(lines[1], "Automatic: on. Every simulator stays light.");
        assert_eq!(
            lines.last().unwrap(),
            "Next: start a simulator as usual (Xcode, or `fast-ios run` in your app's folder). It starts light."
        );
    }
}
