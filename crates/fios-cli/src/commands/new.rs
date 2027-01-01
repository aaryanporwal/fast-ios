//! Human output for bench, run, pool and doctor. With `--json`, run, pool
//! and doctor go through their MCP tools (dispatch); bench prints its own JSON.

use serde_json::Value;

use fios_core::{FiosError, Result};

use super::{arr, boolean, duration, fmt1, int, num, opt_int, opt_s, s, strs};
use crate::context::Ctx;
use crate::engine::{self, BenchOptions, BuildBenchOptions, RunRequest};
use crate::errors::exit;
use crate::style::{self, Styler, left_pad, pad};
use crate::{args, output, tools};

// MARK: - bench

pub async fn bench(ctx: &Ctx, f: &args::Parsed) -> Result<i32> {
    let me = std::env::current_exe().map_err(|_| FiosError::usage("Cannot find the fast-ios binary path."))?;
    let mut o = BenchOptions { fast_ios_path: me.display().to_string(), ..Default::default() };
    // `--only startup` measures CLI start-up alone, with no simulator.
    // "full" is the word people read; "stock" stays the variant's ID in JSON.
    if let Some(only) = f.value("--only") {
        o.variants = Some(
            only.split(',')
                .filter(|v| !v.is_empty())
                .map(|v| if v == "full" { "stock".to_string() } else { v.to_string() })
                .filter(|v| v != "startup")
                .collect(),
        );
    }
    if let Some(v) = f.value("--settle") {
        match tools::parse_int(&v) {
            Some(n) if n >= 0 => o.settle_seconds = Some(n),
            _ => return Err(FiosError::usage("--settle needs a number of seconds, e.g. --settle 180.")),
        }
    }
    if let Some(v) = f.value("--runs") {
        match tools::parse_int(&v) {
            Some(n) if n > 0 => o.startup_runs = Some(n),
            _ => return Err(FiosError::usage("--runs needs a positive number, e.g. --runs 10.")),
        }
    }
    if let Some(v) = f.value("--repeat") {
        match tools::parse_int(&v) {
            Some(n) if n > 0 => o.repeats = Some(n),
            _ => return Err(FiosError::usage("--repeat needs a positive number, e.g. --repeat 3.")),
        }
    }
    if let Some(v) = f.value("--scenario") {
        if !["boot", "app", "all", "parallel", "shot", "build"].contains(&v.as_str()) {
            return Err(FiosError::usage(format!(
                "--scenario takes boot, app, all, parallel, shot or build; got {v}."
            )));
        }
        o.scenario = Some(v);
    }
    if o.scenario.as_deref() == Some("build") {
        return build_bench(ctx, f).await;
    }
    if let Some(v) = f.value("--agents") {
        match tools::parse_int(&v) {
            Some(n) if (1..=16).contains(&n) => o.agents = Some(n),
            _ => return Err(FiosError::usage("--agents needs a number from 1 to 16, e.g. --agents 3.")),
        }
    }
    o.inject_fault = f.has("--inject-fault");
    o.app = f.value("--app");
    o.runtime = f.value("--runtime");
    o.device_type = f.value("--device-type");
    o.simslim_path = f.value("--simslim").or_else(|| find_on_path("simslim"));
    let result = engine::bench(ctx, &o, &output::progress).await?;
    if ctx.json {
        output::json(&result);
    } else {
        output::lines(bench_lines(&result, style::out()));
    }
    Ok(exit::OK)
}

/// The first executable `name` on PATH, then in Homebrew's folders.
pub fn find_on_path(name: &str) -> Option<String> {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':')
        .filter(|d| !d.is_empty())
        .chain(["/opt/homebrew/bin", "/usr/local/bin"])
        .map(|d| format!("{d}/{name}"))
        .find(|p| is_executable(std::path::Path::new(p)))
}

fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// `fast-ios bench --scenario build --project <folder> --build "<command>"`
async fn build_bench(ctx: &Ctx, f: &args::Parsed) -> Result<i32> {
    let (Some(project), Some(build)) = (f.value("--project"), f.value("--build")) else {
        return Err(FiosError::usage(
            "--scenario build needs --project <folder> and --build \"<command that compiles the app>\". Nothing was run.",
        ));
    };
    let mut o = BuildBenchOptions { project, build, built_app: f.value("--built-app"), ..Default::default() };
    o.configuration = f.value("--configuration");
    if let Some(v) = f.value("--repeat") {
        match tools::parse_int(&v) {
            Some(n) if n > 0 => o.repeats = Some(n),
            _ => return Err(FiosError::usage("--repeat needs a positive number, e.g. --repeat 3.")),
        }
    }
    let r = engine::build_bench(ctx, &o, &output::progress).await?;
    if ctx.json {
        output::json(&r);
        return Ok(exit::OK);
    }
    output::lines(build_bench_lines(&r, style::out()));
    Ok(exit::OK)
}

pub fn build_bench_lines(r: &Value, st: Styler) -> Vec<String> {
    let keyed = if s(r, "kind") == "expo" {
        "native inputs (@expo/fingerprint)".to_string()
    } else {
        format!("every file ({} inputs)", int(r, "inputs"))
    };
    let f2 = |k: &str| format!("{:.2}", num(r, k).unwrap_or(0.0));
    let mut out = vec![
        format!("App cache bench: {}, keyed by {keyed}. Xcode {}, {}.", s(r, "project"), s(r, "xcode"), s(r, "mac")),
        format!("  Compile with --build (a miss):            {} s", fmt1(num(r, "compileSeconds").unwrap_or(0.0))),
        format!(
            "  App cache hit (fingerprint + lookup):      {} s, median of {}",
            f2("hitMedian"),
            arr(r, "hitSeconds").len()
        ),
        format!(
            "  Fingerprint alone:                         {} s, median of {}",
            f2("fingerprintMedian"),
            arr(r, "fingerprintSeconds").len()
        ),
        format!("  Saved by each hit:                         {} s", fmt1(num(r, "savedSeconds").unwrap_or(0.0))),
    ];
    out.extend(strs(r, "notes").iter().map(|n| st.dim(&format!("  {n}"))));
    out
}

fn secs(x: Option<f64>) -> String {
    x.map(|v| format!("{} s", fmt1(v))).unwrap_or_else(|| "n/a".into())
}

/// BenchOutput in words.
pub fn bench_lines(r: &Value, st: Styler) -> Vec<String> {
    let mut out = Vec::new();
    let host = r.get("host").cloned().unwrap_or(Value::Null);
    out.push(
        st.accent("fast-ios bench")
            + &st.dim(&format!(
                " · {} · {} {}, {} GB, macOS {}, {}",
                s(r, "date"),
                s(&host, "model"),
                s(&host, "cpu"),
                int(&host, "memoryGB"),
                s(&host, "macOS"),
                s(&host, "xcode")
            )),
    );
    out.push(st.dim(&format!(
        "{} on {}; fast-ios profile: {}{}",
        s(r, "deviceType"),
        s(r, "runtime"),
        s(r, "fastIOSProfile"),
        opt_s(r, "simslimVersion").map(|v| format!("; {v}")).unwrap_or_default()
    )));
    out.push(String::new());
    if !arr(r, "variants").is_empty() {
        out.extend(variant_lines(r, st));
    }
    let app = arr(r, "app");
    if !app.is_empty() {
        let n = app.first().map(|m| arr(m, "samples").len()).unwrap_or(0);
        out.push(
            st.bold("Time to the app running")
                + &st.dim(&format!(" (create to `simctl launch` returned; median of {n})")),
        );
        for m in app {
            let runs: Vec<String> =
                arr(m, "samples").iter().filter_map(Value::as_f64).map(|x| format!("{x:.1}")).collect();
            out.push(format!(
                "  {}{}   runs: {}",
                pad(s(m, "method"), 36),
                left_pad(&format!("{} s", fmt1(num(m, "seconds").unwrap_or(0.0))), 9),
                runs.join(" / ")
            ));
        }
        out.push(String::new());
    }
    let shot = arr(r, "shot");
    if !shot.is_empty() {
        let runs = shot.first().map(|x| arr(x, "samplesMs").len()).unwrap_or(0);
        out.push(
            st.bold("Shot")
                + &st.dim(&format!(
                    " (median of {runs} run{}; app already installed)",
                    if runs == 1 { "" } else { "s" }
                )),
        );
        out.push(format!(
            "  {}{}{}{}{}",
            pad("", 38),
            left_pad("total", 9),
            left_pad("tree", 9),
            left_pad("screen", 9),
            left_pad("PNG", 14)
        ));
        let ms = |v: Option<i64>| v.map(|m| format!("{:.1} s", m as f64 / 1000.0)).unwrap_or_else(|| "-".into());
        for row in shot {
            let png = format!("{} px {} KB", int(row, "screenshotWidth"), int(row, "screenshotBytes") / 1024);
            out.push(format!(
                "  {}{}{}{}{}",
                pad(s(row, "name"), 38),
                left_pad(&ms(opt_int(row, "totalMs")), 9),
                left_pad(&ms(opt_int(row, "treeMs")), 9),
                left_pad(&ms(opt_int(row, "screenMs")), 9),
                left_pad(&png, 14)
            ));
        }
        out.push(String::new());
    }
    let parallel = arr(r, "parallel");
    if !parallel.is_empty() {
        out.push(st.bold(&format!("{} agents calling `fast-ios run` at once", int(&parallel[0], "agents"))));
        for (i, p) in parallel.iter().enumerate() {
            let agents: Vec<String> =
                arr(p, "agentSeconds").iter().filter_map(Value::as_f64).map(|x| format!("{x:.0}")).collect();
            out.push(format!(
                "  round {}: {}/{} launched, {} simulator(s) replaced, wall {} s, agents {} s, lowest available {} MB, worst pressure {}",
                i + 1,
                int(p, "succeeded"),
                int(p, "agents"),
                int(p, "retries"),
                fmt1(num(p, "wallSeconds").unwrap_or(0.0)),
                agents.join("/"),
                int(p, "minAvailableMB"),
                s(p, "worstPressure")
            ));
            for e in strs(p, "errors") {
                out.push(format!("    {} {e}", st.bad("error:")));
            }
            for rep in arr(p, "replaced") {
                let fate = if boolean(rep, "deleted") == Some(true) { "deleted" } else { "dropped from the pool" };
                out.push(format!("    replaced {}: {} ({fate})", s(rep, "udid"), s(rep, "reason")));
            }
        }
        out.push(String::new());
    }
    let capabilities = arr(r, "capabilities");
    for c in capabilities {
        out.push(format!(
            "{}\n  {} {}\n  {} {}",
            st.bold(s(c, "name")),
            st.accent("fast-ios:"),
            s(c, "fastIOS"),
            st.dim("simslim: "),
            s(c, "simslim")
        ));
    }
    if !capabilities.is_empty() {
        out.push(String::new());
    }
    let notes = |out: &mut Vec<String>| {
        for n in strs(r, "notes") {
            out.push(format!("{} {n}", st.caution("Note:")));
        }
        if boolean(r, "noisy") == Some(true) {
            out.push(format!("{} memory pressure was not normal. Do not publish these numbers.", st.bad("NOISY:")));
        }
    };
    let startup = arr(r, "startup");
    if startup.is_empty() {
        notes(&mut out);
        return out;
    }
    out.push(st.bold("CLI start-up") + &st.dim(&format!(" (median of {} runs)", int(&startup[0], "runs"))));
    for x in startup {
        out.push(format!(
            "  {}{}  (min {} ms)",
            pad(s(x, "command"), 28),
            left_pad(&format!("{} ms", fmt1(num(x, "medianMs").unwrap_or(0.0))), 10),
            fmt1(num(x, "minMs").unwrap_or(0.0))
        ));
    }
    notes(&mut out);
    out
}

fn variant_lines(r: &Value, st: Styler) -> Vec<String> {
    let variants = arr(r, "variants");
    let cols: Vec<&str> = variants.iter().map(|v| s(v, "variant")).collect();
    let mut out = Vec::new();
    let row = |out: &mut Vec<String>, label: &str, values: Vec<String>, header: bool| {
        // Pad first, colour after, so escape codes never break the columns.
        let padded: Vec<String> = values.iter().map(|v| left_pad(v, 12)).collect();
        let cells: String = if header {
            padded.iter().map(|p| st.bold(p)).collect()
        } else {
            cols.iter().zip(&padded).map(|(c, p)| if *c == "fast-ios" { st.accent(p) } else { p.clone() }).collect()
        };
        out.push(st.dim(&pad(label, 30)) + &cells);
    };
    let runs = variants.iter().map(|v| int(v, "runs")).max().unwrap_or(1);
    let settle = int(r, "settleSeconds");
    let header = if runs > 1 { format!("(timings: median of {runs} runs)") } else { String::new() };
    row(
        &mut out,
        &header,
        cols.iter().map(|c| if *c == "stock" { "full".into() } else { c.to_string() }).collect(),
        true,
    );
    row(&mut out, "Make-light command", variants.iter().map(|v| secs(num(v, "slimSeconds"))).collect(), false);
    row(
        &mut out,
        "Fresh simulator to ready",
        variants.iter().map(|v| secs(num(v, "firstReadySeconds"))).collect(),
        false,
    );
    row(&mut out, "Cold boot to ready", variants.iter().map(|v| secs(num(v, "coldBootSeconds"))).collect(), false);
    if runs > 1 {
        row(
            &mut out,
            "  fresh-to-ready runs",
            variants
                .iter()
                .map(|v| {
                    let xs: Vec<String> = arr(v, "firstReadySamples")
                        .iter()
                        .filter_map(Value::as_f64)
                        .map(|x| format!("{x:.0}"))
                        .collect();
                    xs.join("/")
                })
                .collect(),
            false,
        );
    }
    row(
        &mut out,
        &format!("Processes after {settle} s"),
        variants.iter().map(|v| int(v, "processes").to_string()).collect(),
        false,
    );
    row(
        &mut out,
        &format!("Memory after {settle} s"),
        variants.iter().map(|v| format!("{} MB", int(v, "memoryBytes") / 1_048_576)).collect(),
        false,
    );
    row(
        &mut out,
        "Services disabled",
        variants.iter().map(|v| int(v, "servicesDisabled").to_string()).collect(),
        false,
    );
    row(
        &mut out,
        "Memory pressure",
        variants
            .iter()
            .map(|v| {
                let (b, a) = (s(v, "pressureBefore"), s(v, "pressureAfter"));
                if b == a { b.to_string() } else { format!("{b}→{a}") }
            })
            .collect(),
        false,
    );
    out.push(String::new());
    out
}

// MARK: - run

/// `run`'s progress for a person: file paths and counts only with --verbose.
pub fn plain_progress(line: &str) -> Option<&str> {
    const DETAIL: [&str; 4] = ["Wrote ", "attempt ", "Building a light template", "not building a template"];
    if DETAIL.iter().any(|d| line.starts_with(d)) { None } else { Some(line) }
}

pub async fn run(ctx: &Ctx, f: &args::Parsed) -> Result<i32> {
    let mut r = RunRequest { launch: true, ..Default::default() };
    if let Some(p) = f.value("--max-pressure") {
        if p != "normal" && p != "warning" {
            return Err(FiosError::usage(format!("--max-pressure takes normal or warning; got {p}.")));
        }
        r.max_pressure = Some(p);
    }
    // --timeout is the old name of --wait-for-memory.
    if let Some(t) = f.value("--wait-for-memory").or_else(|| f.value("--timeout")) {
        match args::parse_duration(&t) {
            Some(v) if v >= 0.0 => r.memory_wait_seconds = Some(v),
            _ => {
                return Err(FiosError::usage(format!(
                    "--wait-for-memory needs a duration such as 90s, 5m or 1h; got {t}."
                )));
            }
        }
    }
    r.keep = engine::validate_keep(&f.values("--keep"))?;
    r.app = f.value("--app");
    r.url = f.value("--url");
    r.grant = engine::validate_grant(&f.values("--grant"))?;
    r.runtime = f.value("--runtime");
    r.device_type = f.value("--device-type");
    r.simulator = f.value("--simulator");
    r.environment = f.value("--env");
    r.launch = !f.has("--no-launch");
    r.cache = super::shot::cache_request(|k| f.value(k))?;
    if let Some(ttl) = f.value("--ttl") {
        let Some(t) = args::parse_duration(&ttl) else {
            return Err(FiosError::usage(format!("--ttl needs a duration such as 90s, 30m or 2h; got {ttl}.")));
        };
        r.ttl_seconds = Some(t);
    }
    // A person sees the steps in plain words; --verbose adds the details.
    let plain = |line: &str| {
        if let Some(l) = plain_progress(line) {
            output::progress(l);
        }
    };
    let log: engine::Log<'_> = if ctx.verbose { &output::progress } else { &plain };
    let out = engine::run_app(ctx, &r, log).await?;
    let app_path = s(&out, "app");
    let app = std::path::Path::new(app_path)
        .file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| app_path.to_string());
    let launched = boolean(&out, "launched") == Some(true);
    let what = if launched { format!("Opened {app}") } else { format!("Installed {app}") };
    let seconds = out.get("seconds").cloned().unwrap_or(Value::Null);
    let waited = num(&seconds, "waited").unwrap_or(0.0);
    let wait = if waited >= 1.0 { format!(", {} s of it waiting for memory", fmt1(waited)) } else { String::new() };
    let name = s(&out, "name");
    let udid = s(&out, "udid");
    output::progress(&format!(
        "{what} on {name}, a light simulator, in {} s{wait}.",
        fmt1(num(&seconds, "total").unwrap_or(0.0))
    ));
    // Show it, unless nobody is watching (pipe, --json) or --headless.
    if launched && ctx.is_person && !f.has("--headless") {
        let (opened, text) = engine::show_simulator_window(ctx, udid, name).await;
        if opened {
            output::progress(&format!("{text} Pass --headless to skip the window."));
        } else {
            output::progress(&text);
        }
    }
    if s(&out, "simulatorSource") == "leased" {
        output::progress(&format!("When you are done: `fast-ios release {udid}`."));
    }
    if let Some(v) = engine::savings(ctx).await {
        output::savings_progress(&serde_json::json!({ "savings": v }));
    }
    // stdout is the UDID alone, for UDID=$(fast-ios run)
    output::line(udid);
    Ok(exit::OK)
}

// MARK: - pool

/// "7d" or "7" in days, "never" as 0.
fn parse_days(s: &str) -> Option<i64> {
    if s == "never" {
        return Some(0);
    }
    s.strip_suffix('d').unwrap_or(s).parse().ok().filter(|n| (1..=3650).contains(n))
}

pub async fn pool(ctx: &Ctx, f: &args::Parsed) -> Result<i32> {
    if let Some(after) = f.value("--delete-after") {
        let Some(days) = parse_days(&after) else {
            return Err(FiosError::usage(format!("--delete-after needs days such as 7d, or never; got {after}.")));
        };
        engine::pool_set_delete_after_days(days)?;
    }
    let Some(size) = f.value("--size") else {
        if let Some(idle) = f.value("--idle") {
            match args::parse_duration(&idle) {
                Some(v) if v >= 60.0 => engine::pool_set_idle_minutes(ctx, (v / 60.0) as i64).await?,
                _ => return Err(FiosError::usage(format!("--idle needs at least 1m, such as 30m or 2h; got {idle}."))),
            }
        }
        let l = engine::pool_list(ctx).await?;
        output::line(format!(
            "Warm size {}; a free running one is shut down after {}, or at once while memory is short. Change them with `fast-ios pool --size N` and `--idle 30m`.",
            l.warm_size,
            duration(l.idle_limit_seconds)
        ));
        output::line(match engine::pool_delete_after() {
            Some(after) => format!(
                "With `fast-ios on`, a stopped one nobody used for {after} is deleted. Change it with `--delete-after 7d` or `never`; rename one to keep it."
            ),
            None => "Stopped ones are never deleted. Change it with `--delete-after 1d`.".into(),
        });
        output::lines(super::lease::pool_lines(&l.shut_down, &l.pool_status));
        return Ok(exit::OK);
    };
    if tools::parse_int(&size).is_none() {
        return Err(FiosError::usage("--size needs a whole number, e.g. --size 1."));
    }
    let out = super::core::call_tool(ctx, "pool", f).await?;
    let free = strs(&out, "free");
    output::line(format!(
        "Warm size {size}: {} free booted simulator(s){}.",
        free.len(),
        if free.is_empty() { String::new() } else { format!(": {}", free.join(", ")) }
    ));
    if let Some(why) = opt_s(&out, "shortBecause") {
        output::line(format!("Short of {size} because {why}."));
    }
    Ok(exit::OK)
}

// MARK: - doctor

/// DoctorOutput in words, and whether it passed.
pub fn doctor_lines(d: &Value, st: Styler) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    for c in arr(d, "checks") {
        // The word stays ("ok", "warn", "FAIL"); colour only adds to it.
        let mark = match s(c, "status") {
            "ok" => st.good("ok  "),
            "warn" => st.caution("warn"),
            _ => st.bad("FAIL"),
        };
        out.push(format!("{mark}  {}: {}", st.bold(s(c, "id")), st.code(s(c, "summary"))));
        if let Some(fix) = opt_s(c, "fix") {
            out.push(format!("      {} {}", st.dim("fix:"), st.code(fix)));
        }
    }
    let ok = boolean(d, "ok") == Some(true);
    if !ok {
        out.push(format!("\n{}", st.bad("Fix the FAIL lines first.")));
    } else if boolean(d, "canStartSimulator") == Some(false) {
        out.push(format!(
            "\n{} {}",
            st.caution("fast-ios is set up, but a new simulator cannot start right now."),
            st.code("Simulators that are already running still work. See the memory line above.")
        ));
    } else {
        out.push(format!("\n{}", st.good("fast-ios can run here, and a new simulator can start now.")));
    }
    (out, ok)
}

pub async fn doctor(ctx: &Ctx) -> Result<i32> {
    let d = engine::doctor(ctx).await?;
    let (lines, ok) = doctor_lines(&d, style::out());
    output::lines(lines);
    if let Some(v) = engine::savings(ctx).await {
        output::savings(&serde_json::json!({ "savings": v }));
    }
    Ok(if ok { exit::OK } else { exit::FAILURE })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_after_takes_days_or_never() {
        assert_eq!(parse_days("7d"), Some(7));
        assert_eq!(parse_days("1"), Some(1));
        assert_eq!(parse_days("never"), Some(0));
        for bad in ["0d", "-1d", "30m", "12h", "d", ""] {
            assert_eq!(parse_days(bad), None, "{bad}");
        }
    }

    #[test]
    fn doctor_in_words() {
        let d = serde_json::json!({"ok": true, "canStartSimulator": false, "checks": [
            {"id": "xcode", "status": "ok", "summary": "Xcode 27.2", "fix": null},
            {"id": "memory", "status": "warn", "summary": "Pressure warning", "fix": "Close apps"}]});
        let (lines, ok) = doctor_lines(&d, Styler::PLAIN);
        assert!(ok);
        assert_eq!(lines[0], "ok    xcode: Xcode 27.2");
        assert_eq!(lines[1], "warn  memory: Pressure warning");
        assert_eq!(lines[2], "      fix: Close apps");
        assert!(lines[3].starts_with("\nfast-ios is set up, but"));
    }

    #[test]
    fn run_hides_details_from_people() {
        assert_eq!(plain_progress("Wrote /tmp/x"), None);
        assert_eq!(plain_progress("Installing MyApp"), Some("Installing MyApp"));
    }

    #[test]
    fn bench_startup_only() {
        let r = serde_json::json!({"date": "D", "host": {"model": "Mac", "cpu": "M5", "memoryGB": 24, "macOS": "27.1", "xcode": "Xcode 27.2"},
            "deviceType": "iPhone", "runtime": "iOS 27.0", "fastIOSProfile": "full", "variants": [], "app": [], "shot": [],
            "parallel": [], "capabilities": [], "notes": [], "noisy": false, "settleSeconds": 180,
            "startup": [{"command": "fast-ios --version", "medianMs": 4.2, "minMs": 3.9, "runs": 10}]});
        let lines = bench_lines(&r, Styler::PLAIN);
        assert_eq!(lines[0], "fast-ios bench · D · Mac M5, 24 GB, macOS 27.1, Xcode 27.2");
        assert_eq!(lines[3], "CLI start-up (median of 10 runs)");
        assert_eq!(lines[4], "  fast-ios --version              4.2 ms  (min 3.9 ms)");
    }
}
