//! `fast-ios bench`: stock vs fast-ios vs simslim on throwaway simulators in
//! a private device set, one simulator at a time. The source of every number
//! fast-ios publishes (Swift's `Bench`, `BuildBench` and the shot scenario).
//!
//! Per variant, on a newly created (never booted) simulator:
//! - slimSeconds: the slim command on the shut-down simulator. fast-ios:
//!   `fast-ios slim <udid> --full` (or `--app`). simslim: `simslim on
//!   <udid>`, which boots stock, disables, and reboots slim, so it ends
//!   booted.
//! - firstReadySeconds: from the fresh shut-down simulator to slim, booted
//!   and ready (`simctl bootstatus -b` returned). stock: the first boot.
//! - coldBootSeconds: shut down, then boot to ready again (second boot).
//! - processes / memoryBytes: `settle_seconds` after that cold boot, every
//!   process under the simulator's launchd_sim, summed footprint.
//!
//! CLI start-up: median wall time of `help` and of the list command.
//!
//! Public API: [`BenchOptions`] and [`run`]`(&BenchOptions, log) ->
//! Result<BenchOutput>` (scenarios boot, app, all, parallel, shot);
//! [`build::BuildBenchOptions`] and [`build::run`] (scenario build). The
//! private device set is scoped with `fios_sim::simctl::with_device_set`,
//! the shot scenario with `with_default_device_set`, and Swift's
//! `FASTIOS_MAX_IDLE=1` with `fios_lease::manager::with_warm_size`; child
//! `fast-ios` processes get their settings as arguments and environment.

pub mod build;
pub mod shot;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fios_core::json::date;
use fios_core::sim_health::Replacement;
use fios_core::units::{fmt1, hundredths};
use fios_core::{FiosError, SCHEMA_VERSION};
use fios_host::clock;
use fios_host::shell::{Cmd, ShellResult, run as shell_run};
use fios_lease::{manager, templates};
use fios_sim::sim_health::MemorySampler;
use fios_sim::{Log, disabled_store, measure, simctl, spawn_scoped, state_store};
use serde::Serialize;
use serde_json::Value;

pub use shot::BenchShotRow;

/// What to measure.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchOptions {
    pub variants: Vec<String>,
    pub settle_seconds: u64,
    pub runtime: Option<String>,
    pub device_type: Option<String>,
    /// The fast-ios binary to measure (normally this one).
    pub fast_ios_path: String,
    pub simslim_path: Option<String>,
    /// Derive fast-ios's profile from this app instead of `--full`.
    pub app: Option<String>,
    pub startup_runs: usize,
    /// Fresh simulators per variant. Rounds interleave the variants (stock,
    /// fast-ios, simslim, stock, …) so load drift hits each alike.
    pub repeats: usize,
    /// "boot" (the variants above), "app" (time to the app running), "all",
    /// "parallel" or "shot" (shot timings, in the default device set). "app",
    /// "parallel" and "shot" need `app`.
    pub scenario: String,
    /// Scenario "parallel": concurrent `fast-ios run` calls per round.
    pub agents: usize,
    /// Scenario "parallel": the first agent's first boot hangs past a 1 s
    /// deadline (FASTIOS_INJECT_BOOT_TIMEOUT), to exercise replacement.
    pub inject_fault: bool,
}

impl BenchOptions {
    pub fn new(fast_ios_path: impl Into<String>) -> Self {
        Self {
            variants: vec!["stock".into(), "fast-ios".into(), "simslim".into()],
            settle_seconds: 180,
            runtime: None,
            device_type: None,
            fast_ios_path: fast_ios_path.into(),
            simslim_path: None,
            app: None,
            startup_runs: 10,
            repeats: 1,
            scenario: "boot".into(),
            agents: 3,
            inject_fault: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct BenchHost {
    pub model: String,
    pub cpu: String,
    #[serde(rename = "memoryGB")]
    pub memory_gb: i64,
    #[serde(rename = "macOS")]
    pub mac_os: String,
    pub xcode: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BenchVariant {
    /// "stock", "fast-ios" or "simslim".
    pub variant: String,
    /// The command that slimmed the simulator, or null for stock.
    pub slim_command: Option<String>,
    /// Medians over `runs` fresh simulators.
    pub slim_seconds: Option<f64>,
    pub first_ready_seconds: f64,
    pub cold_boot_seconds: f64,
    /// Every run's value, in run order.
    pub slim_samples: Vec<f64>,
    pub first_ready_samples: Vec<f64>,
    pub cold_boot_samples: Vec<f64>,
    pub runs: usize,
    /// Measured once, after the first run's cold boot and the settle time.
    pub processes: usize,
    pub memory_bytes: i64,
    /// Labels launchd reports as disabled after the cold boot.
    pub services_disabled: usize,
    /// Memory pressure when the variant started and when it was measured.
    pub pressure_before: String,
    pub pressure_after: String,
    /// True when pressure was not "normal": timings are not comparable.
    pub noisy: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BenchStartup {
    pub tool: String,
    pub command: String,
    pub runs: usize,
    pub median_ms: f64,
    pub min_ms: f64,
}

/// One way to get from nothing to the app running on a slim simulator.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct BenchAppMethod {
    pub method: String,
    /// The steps timed, as commands.
    pub steps: String,
    /// Median seconds from the first step until `simctl launch` returned.
    pub seconds: f64,
    pub samples: Vec<f64>,
}

/// Something fast-ios does that simslim has no command for, stated as a
/// fact with what was measured, not as a speed claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct BenchCapability {
    pub name: String,
    #[serde(rename = "fastIOS")]
    pub fast_ios: String,
    pub simslim: String,
    /// True when `fastIOS` holds a number this bench run measured.
    pub measured: bool,
}

/// One round of N agents calling `fast-ios run` at the same moment.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BenchParallelRound {
    pub agents: usize,
    pub succeeded: usize,
    /// Simulators retired and replaced across all agents.
    pub retries: usize,
    /// From the first call until the last one returned.
    pub wall_seconds: f64,
    pub agent_seconds: Vec<f64>,
    pub replaced: Vec<Replacement>,
    pub errors: Vec<String>,
    /// Lowest available memory and worst pressure seen during the round.
    #[serde(rename = "minAvailableMB")]
    pub min_available_mb: i64,
    pub worst_pressure: String,
}

/// `bench --json`.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BenchOutput {
    pub schema_version: i64,
    pub date: String,
    pub host: BenchHost,
    pub runtime: String,
    pub device_type: String,
    /// "full" or the app fast-ios derived its profile from.
    #[serde(rename = "fastIOSProfile")]
    pub fast_ios_profile: String,
    pub simslim_version: Option<String>,
    pub settle_seconds: u64,
    pub variants: Vec<BenchVariant>,
    /// Time to the app running, per method (scenario "app"). Empty otherwise.
    pub app: Vec<BenchAppMethod>,
    /// Shot timings and sizes (scenario "shot"). Empty otherwise.
    pub shot: Vec<BenchShotRow>,
    /// Scenario "parallel": one entry per round. Empty otherwise.
    pub parallel: Vec<BenchParallelRound>,
    pub capabilities: Vec<BenchCapability>,
    pub startup: Vec<BenchStartup>,
    /// True when any variant ran under memory pressure.
    pub noisy: bool,
    pub notes: Vec<String>,
}

fn pressure() -> String {
    fios_lease::memory().pressure
}

fn usage(message: impl Into<String>) -> FiosError {
    FiosError::usage(message)
}

fn failed(command: &str, out: &ShellResult, stderr: String) -> FiosError {
    FiosError::CommandFailed { command: command.into(), status: out.status, stderr }
}

/// Runs the bench.
pub async fn run(o: &BenchOptions, log: Log<'_>) -> Result<BenchOutput, FiosError> {
    if o.scenario == "shot" {
        return shot::scenario(o, log).await;
    }
    let short = uuid::Uuid::new_v4().to_string().to_uppercase();
    let set_path = std::env::temp_dir().join(format!("fast-ios-bench-{}", &short[..8]));
    std::fs::create_dir_all(&set_path)?;
    struct RemoveSet(std::path::PathBuf);
    impl Drop for RemoveSet {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _remove = RemoveSet(set_path.clone());
    let set = set_path.to_string_lossy().into_owned();
    simctl::with_device_set(Some(set.clone()), run_in_set(o, &set, log)).await
}

async fn run_in_set(o: &BenchOptions, set_path: &str, log: Log<'_>) -> Result<BenchOutput, FiosError> {
    let (runtime, device_type) = manager::resolve_target(o.runtime.as_deref(), o.device_type.as_deref()).await?;
    log(&format!("Device set {set_path}; {device_type} on {runtime}; {} s settle", o.settle_seconds));
    let mut notes: Vec<String> = Vec::new();
    let mut simslim_version = None;
    if let Some(s) = &o.simslim_path {
        simslim_version =
            shell_run(Cmd::new(s).arg("--version").unchecked()).await.ok().map(|r| r.text().trim().to_string());
    }

    let mut variants = o.variants.clone();
    if variants.iter().any(|v| v == "simslim") && o.simslim_path.is_none() {
        notes.push("simslim is not installed: its variant was skipped.".into());
        variants.retain(|v| v != "simslim");
    }
    if o.scenario == "app" || o.scenario == "parallel" {
        variants.clear();
    }
    if o.scenario != "boot" && o.app.is_none() {
        return Err(usage(format!("The {} scenario needs --app <built .app or folder>.", o.scenario)));
    }
    let mut samples: BTreeMap<String, Vec<Sample>> = BTreeMap::new();
    let rounds = o.repeats.max(1);
    if !variants.is_empty() {
        for round in 1..=rounds {
            for variant in &variants {
                log(&format!("[{variant}] run {round} of {rounds}: creating a simulator"));
                let udid = simctl::simctl(["create", &format!("fast-ios-bench-{variant}"), &device_type, &runtime])
                    .await?
                    .text()
                    .trim()
                    .to_string();
                let sample = measure_variant(variant, &udid, set_path, o, round == 1, log).await;
                discard(&udid).await;
                samples.entry(variant.clone()).or_default().push(sample?);
            }
        }
    }
    let results: Vec<BenchVariant> = variants.iter().filter_map(|v| samples.get(v).map(|s| aggregate(v, s))).collect();
    let mut app_methods = Vec::new();
    let mut app_noisy = false;
    if (o.scenario == "app" || o.scenario == "all")
        && let Some(app) = &o.app
    {
        (app_methods, app_noisy) =
            manager::with_warm_size(1, app_scenario(app, o, set_path, &runtime, &device_type, log)).await?;
    }
    let mut parallel = Vec::new();
    if o.scenario == "parallel"
        && let Some(app) = &o.app
    {
        parallel = parallel_scenario(app, o, set_path, log).await?;
        if parallel.iter().any(|r| r.worst_pressure != "normal") {
            app_noisy = true;
            notes.push("The parallel rounds ran under memory pressure (a loaded Mac): wall times are not comparable to a quiet Mac.".into());
        }
        notes.push("Parallel agents run with FASTIOS_TEMPLATE=off, so every agent creates its simulator; lease admission queues boots while memory is short.".into());
    }
    let capabilities = capability_rows(o).await;

    log(&format!("CLI start-up: {} runs each", o.startup_runs));
    let mut startup = vec![
        time_command("fast-ios", &o.fast_ios_path, &["help"], o.startup_runs, false).await?,
        time_command("fast-ios", &o.fast_ios_path, &["status", "--json"], o.startup_runs, true).await?,
    ];
    if let Some(s) = &o.simslim_path {
        startup.push(time_command("simslim", s, &["--help"], o.startup_runs, false).await?);
        startup.push(time_command("simslim", s, &["list"], o.startup_runs, true).await?);
        notes.push("List commands run on the default device set: `fast-ios status --json` and `simslim list` (simslim also scans Xcode's testing set).".into());
    }
    if o.variants.iter().any(|v| v == "simslim") {
        notes.push("simslim's time is `simslim on`, its one-shot command; `simslim watch` can also slim before the first boot and is not measured here.".into());
    }
    let noisy = results.iter().any(|r| r.noisy) || app_noisy;
    if noisy {
        notes.push(
            "Memory pressure was not normal during at least one variant: timings are noisy. Rerun on a quiet Mac."
                .into(),
        );
    }
    Ok(BenchOutput {
        schema_version: SCHEMA_VERSION,
        date: date::format(&clock::now()),
        host: host().await,
        runtime,
        device_type,
        fast_ios_profile: o.app.clone().unwrap_or_else(|| "full".into()),
        simslim_version,
        settle_seconds: o.settle_seconds,
        variants: results,
        app: app_methods,
        shot: Vec::new(),
        parallel,
        capabilities,
        startup,
        noisy,
        notes,
    })
}

// MARK: - N agents at once

/// Per round: `agents` concurrent `fast-ios run` calls into an empty pool,
/// then every simulator they got is released and deleted (all were created
/// by fast-ios in the private set).
async fn parallel_scenario(
    app: &str,
    o: &BenchOptions,
    set_path: &str,
    log: Log<'_>,
) -> Result<Vec<BenchParallelRound>, FiosError> {
    let app_path = fios_inspect::locate_app(app)?.to_string_lossy().into_owned();
    let args: Vec<String> = [
        "run",
        "--app",
        &app_path,
        "--set",
        set_path,
        "--max-pressure",
        "warning",
        "--timeout",
        "10m",
        "--ttl",
        "15m",
        "--json",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut rounds = Vec::new();
    let total = o.repeats.max(1);
    for round in 1..=total {
        let fault = if o.inject_fault { ", fault injected into agent 1" } else { "" };
        log(&format!("[parallel] round {round} of {total}: {} agents at once{fault}", o.agents));
        let sampler = Arc::new(MemorySampler::new());
        let s = sampler.clone();
        let sampling = tokio::spawn(async move { s.run().await });
        let start = Instant::now();
        let mut set = tokio::task::JoinSet::new();
        for i in 0..o.agents.max(1) {
            let mut cmd = Cmd::new(&o.fast_ios_path)
                .args(args.clone())
                .unchecked()
                .env("FASTIOS_MAX_IDLE", o.agents.to_string())
                .env("FASTIOS_TEMPLATE", "off");
            if o.inject_fault && i == 0 {
                cmd = cmd.env("FASTIOS_INJECT_BOOT_TIMEOUT", "1");
            }
            spawn_scoped(&mut set, async move {
                let t0 = Instant::now();
                let out = shell_run(cmd).await.ok();
                (i, t0.elapsed().as_secs_f64(), out)
            });
        }
        let mut results: Vec<(usize, f64, Option<ShellResult>)> = set.join_all().await.into_iter().collect();
        results.sort_by_key(|r| r.0);
        let wall = start.elapsed().as_secs_f64();
        sampling.abort();
        let (min_mb, worst) = sampler.result_with(&fios_lease::memory());

        let mut succeeded = 0;
        let mut replaced: Vec<Replacement> = Vec::new();
        let mut errors = Vec::new();
        let mut udids = Vec::new();
        for (i, _, out) in &results {
            let Some(v) = out.as_ref().and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()) else {
                errors.push(format!("agent {}: no JSON output", i + 1));
                continue;
            };
            if let Some(u) = v["udid"].as_str() {
                udids.push(u.to_string());
            }
            if v["launched"].as_bool() == Some(true) {
                succeeded += 1;
            } else {
                let message = v["error"]["message"].as_str().unwrap_or("did not launch");
                errors.push(format!("agent {}: {message}", i + 1));
            }
            for r in v["replaced"].as_array().into_iter().flatten() {
                if let Ok(rep) = serde_json::from_value::<Replacement>(r.clone()) {
                    replaced.push(rep);
                }
            }
        }
        // Clean up: every simulator in the private set was made by fast-ios.
        for u in &udids {
            let _ = manager::release(u, true, &|_| {}).await;
        }
        for d in simctl::list_devices().await.unwrap_or_default() {
            discard(&d.udid).await;
        }
        let _ = manager::list().await;

        log(&format!(
            "[parallel] {succeeded}/{} launched, {} replaced, wall {} s, worst pressure {worst}",
            o.agents,
            replaced.len(),
            fmt1(wall)
        ));
        rounds.push(BenchParallelRound {
            agents: o.agents,
            succeeded,
            retries: replaced.len(),
            wall_seconds: hundredths(wall),
            agent_seconds: results.iter().map(|r| hundredths(r.1)).collect(),
            replaced,
            errors,
            min_available_mb: min_mb,
            worst_pressure: worst,
        });
    }
    Ok(rounds)
}

// MARK: - Time to the app running

const STOCK: &str = "stock + simctl";
const SIMSLIM: &str = "simslim + simctl";
const COLD: &str = "fast-ios run (cold)";
const WARM_SAME: &str = "fast-ios run (warm, same build)";
const WARM_CHANGED: &str = "fast-ios run (warm, changed build)";
const FROM_TEMPLATE: &str = "fast-ios run (cold, from template)";
const TEMPLATE_BUILD: &str = "fast-ios template build (once per runtime and device type)";

fn json_of(out: &ShellResult) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
}

/// Copies a folder tree, keeping symbolic links.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
    } else if kind.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

struct AppRun<'a> {
    o: &'a BenchOptions,
    set_path: &'a str,
    runtime: &'a str,
    device_type: &'a str,
    app_path: String,
    bundle: String,
    log: Log<'a>,
}

/// Per round: stock + simctl, simslim + simctl, `fast-ios run` on an empty
/// pool (cold), then `fast-ios run` again after release (warm). Each method
/// starts from nothing (create included) and ends when `simctl launch`
/// returns, which is when the app process exists, not when its first frame
/// is drawn. One simulator runs at a time. Runs inside
/// `with_warm_size(1, …)`: one released simulator stays warm.
async fn app_scenario(
    app: &str,
    o: &BenchOptions,
    set_path: &str,
    runtime: &str,
    device_type: &str,
    log: Log<'_>,
) -> Result<(Vec<BenchAppMethod>, bool), FiosError> {
    let app_url = fios_inspect::locate_app(app)?;
    let Some(bundle) = fios_inspect::inspect(&app_url)?.bundle_identifier else {
        return Err(FiosError::app(format!(
            "{} has no CFBundleIdentifier, so it cannot be launched.",
            app_url.display()
        )));
    };
    let a = AppRun { o, set_path, runtime, device_type, app_path: app_url.to_string_lossy().into_owned(), bundle, log };
    let mut times: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut noisy = false;

    // The slim template, built once; its cost is reported as its own row.
    log("[app] building the slim template (once)");
    noisy |= pressure() != "normal";
    let t0 = Instant::now();
    templates::build(runtime, device_type, log).await?;
    times.entry(TEMPLATE_BUILD).or_default().push(t0.elapsed().as_secs_f64());
    let rounds = a.rounds(&mut times, &mut noisy).await;
    templates::remove(runtime, device_type, log).await;
    rounds?;

    let steps = |m: &str| match m {
        STOCK => "simctl create; simctl bootstatus -b; simctl install; simctl launch",
        SIMSLIM => "simctl create; simslim on; simctl install; simctl launch",
        COLD => "fast-ios run --app <app> (empty pool: creates, slims, boots, installs, launches)",
        WARM_SAME => {
            "fast-ios run --app <app> after a release: reuses the booted slim simulator; the same bundle is installed again"
        }
        WARM_CHANGED => {
            "fast-ios run --app <new build> after a release: reuses the booted slim simulator; installs the changed bundle"
        }
        FROM_TEMPLATE => {
            "fast-ios run --app <app> with an empty pool and a ready template: clones it, slims, boots, installs, launches"
        }
        TEMPLATE_BUILD => "simctl create; full slim overrides; first boot; shutdown",
        _ => "",
    };
    let order = [STOCK, SIMSLIM, COLD, FROM_TEMPLATE, WARM_SAME, WARM_CHANGED, TEMPLATE_BUILD];
    let methods = order
        .iter()
        .filter_map(|m| {
            times.get(m).map(|t| BenchAppMethod {
                method: m.to_string(),
                steps: steps(m).into(),
                seconds: hundredths(median(t)),
                samples: t.iter().map(|x| hundredths(*x)).collect(),
            })
        })
        .collect();
    Ok((methods, noisy))
}

impl AppRun<'_> {
    fn run_args(&self, app: &str) -> Vec<String> {
        ["run", "--app", app, "--set", self.set_path, "--max-pressure", "warning", "--ttl", "10m", "--json"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    async fn fast_ios_run(&self, app: &str, template: bool) -> Result<(ShellResult, f64), FiosError> {
        let mut cmd = Cmd::new(&self.o.fast_ios_path).args(self.run_args(app)).env("FASTIOS_MAX_IDLE", "1");
        if !template {
            cmd = cmd.env("FASTIOS_TEMPLATE", "off");
        }
        let t0 = Instant::now();
        let out = shell_run(cmd).await?;
        Ok((out, t0.elapsed().as_secs_f64()))
    }

    async fn create(&self, name: &str) -> Result<String, FiosError> {
        Ok(simctl::simctl(["create", name, self.device_type, self.runtime]).await?.text().trim().to_string())
    }

    async fn rounds(&self, times: &mut BTreeMap<&'static str, Vec<f64>>, noisy: &mut bool) -> Result<(), FiosError> {
        let log = self.log;
        let total = self.o.repeats.max(1);
        let (app, bundle) = (self.app_path.as_str(), self.bundle.as_str());
        for round in 1..=total {
            log(&format!("[app] run {round} of {total}: stock + simctl"));
            *noisy |= pressure() != "normal";
            let t0 = Instant::now();
            let mut udid = String::new();
            let stock = async {
                udid = self.create("fast-ios-bench-app-stock").await?;
                simctl::boot_and_wait(&udid).await?;
                simctl::simctl(["install", udid.as_str(), app]).await?;
                simctl::simctl(["launch", udid.as_str(), bundle]).await?;
                Ok::<(), FiosError>(())
            }
            .await;
            let t = t0.elapsed().as_secs_f64();
            discard(&udid).await;
            stock?;
            times.entry(STOCK).or_default().push(t);
            log(&format!("[app] stock + simctl {} s", fmt1(t)));

            if let Some(simslim) = &self.o.simslim_path {
                log("[app] simslim + simctl");
                *noisy |= pressure() != "normal";
                let t0 = Instant::now();
                let mut udid = String::new();
                let r = async {
                    udid = self.create("fast-ios-bench-app-simslim").await?;
                    shell_run(Cmd::new(simslim).args(["--set", self.set_path, "on", udid.as_str()])).await?;
                    if !simctl::device(&udid).await?.is_booted() {
                        simctl::boot_and_wait(&udid).await?;
                    }
                    simctl::simctl(["install", udid.as_str(), app]).await?;
                    simctl::simctl(["launch", udid.as_str(), bundle]).await?;
                    Ok::<(), FiosError>(())
                }
                .await;
                let t = t0.elapsed().as_secs_f64();
                discard(&udid).await;
                r?;
                times.entry(SIMSLIM).or_default().push(t);
                log(&format!("[app] simslim + simctl {} s", fmt1(t)));
            }

            log("[app] fast-ios run (cold)");
            *noisy |= pressure() != "normal";
            let (out, cold) = self.fast_ios_run(app, false).await?;
            let first = json_of(&out);
            let leased = match (first["udid"].as_str(), first["launched"].as_bool()) {
                (Some(u), Some(true)) => u.to_string(),
                _ => return Err(failed("fast-ios run", &out, format!("did not launch: {}", out.text()))),
            };
            times.entry(COLD).or_default().push(cold);
            log(&format!("[app] fast-ios run (cold) {} s", fmt1(cold)));
            manager::release(&leased, false, &|_| {}).await?; // stays booted: the warm pool

            log("[app] fast-ios run (warm)");
            *noisy |= pressure() != "normal";
            let (out, warm) = self.fast_ios_run(app, false).await?;
            let second = json_of(&out);
            if second["udid"].as_str() != Some(leased.as_str()) || second["launched"].as_bool() != Some(true) {
                let _ = manager::release(second["udid"].as_str().unwrap_or(&leased), true, &|_| {}).await;
                discard(&leased).await;
                return Err(failed(
                    "fast-ios run",
                    &out,
                    format!("warm run did not reuse the booted simulator: {}", out.text()),
                ));
            }
            times.entry(WARM_SAME).or_default().push(warm);
            log(&format!("[app] fast-ios run (warm, same build) {} s", fmt1(warm)));
            manager::release(&leased, false, &|_| {}).await?;

            // What an agent does after each code change: a new build of the
            // same app. A copy of the bundle with one extra file makes
            // `simctl install` copy and register it again (copying is not timed).
            log("[app] fast-ios run (warm, changed build)");
            let id = uuid::Uuid::new_v4().to_string().to_uppercase();
            let changed_dir = std::env::temp_dir().join(format!("fast-ios-bench-build-{}", &id[..8]));
            let changed = changed_dir.join(Path::new(app).file_name().unwrap_or_default());
            std::fs::create_dir_all(&changed_dir)?;
            let copied = copy_tree(Path::new(app), &changed)
                .and_then(|_| std::fs::write(changed.join("fast-ios-bench-build-id.txt"), &id));
            *noisy |= pressure() != "normal";
            let result = match copied {
                Ok(()) => self.fast_ios_run(&changed.to_string_lossy(), false).await,
                Err(e) => Err(e.into()),
            };
            let _ = std::fs::remove_dir_all(&changed_dir);
            let (out, warm_changed) = result?;
            let third = json_of(&out);
            let reused = third["udid"].as_str() == Some(leased.as_str()) && third["launched"].as_bool() == Some(true);
            let _ = manager::release(third["udid"].as_str().unwrap_or(&leased), true, &|_| {}).await;
            discard(&leased).await;
            if let Some(other) = third["udid"].as_str()
                && other != leased
            {
                discard(other).await;
            }
            let _ = manager::list().await; // forgets the deleted pool simulators
            if !reused {
                return Err(failed(
                    "fast-ios run",
                    &out,
                    format!("changed-build run did not reuse the booted simulator: {}", out.text()),
                ));
            }
            times.entry(WARM_CHANGED).or_default().push(warm_changed);
            log(&format!("[app] fast-ios run (warm, changed build) {} s", fmt1(warm_changed)));

            // Cold again, with the pool empty, but cloning the slim template.
            log("[app] fast-ios run (cold, from template)");
            *noisy |= pressure() != "normal";
            let (out, from_template) = self.fast_ios_run(app, true).await?;
            let fourth = json_of(&out);
            let cloned_udid = fourth["udid"].as_str().map(String::from);
            let _ = manager::release(cloned_udid.as_deref().unwrap_or(""), true, &|_| {}).await;
            if let Some(u) = &cloned_udid {
                discard(u).await;
            }
            let _ = manager::list().await;
            if fourth["cloned"].as_bool() != Some(true) || fourth["launched"].as_bool() != Some(true) {
                return Err(failed(
                    "fast-ios run",
                    &out,
                    format!("template run did not clone the template: {}", out.text()),
                ));
            }
            times.entry(FROM_TEMPLATE).or_default().push(from_template);
            log(&format!("[app] fast-ios run (cold, from template) {} s", fmt1(from_template)));
        }
        Ok(())
    }
}

// MARK: - What simslim has no command for

/// The capability rows; with an app, the profile row is measured.
pub async fn capability_rows(o: &BenchOptions) -> Vec<BenchCapability> {
    let mut profile_fact =
        "Reads Info.plist, entitlements and linked frameworks; pass --app to measure it.".to_string();
    let mut measured = false;
    if let Some(app) = &o.app {
        let cmd = || Cmd::new(&o.fast_ios_path).args(["profile", app.as_str(), "--json"]);
        let t0 = Instant::now();
        let timed = shell_run(cmd()).await;
        let t = t0.elapsed().as_secs_f64();
        if timed.is_ok()
            && let Ok(out) = shell_run(cmd()).await
        {
            let v = json_of(&out);
            if let (Some(keep), Some(disable)) = (v["profile"]["keep"].as_object(), v["profile"]["disable"].as_array())
            {
                profile_fact = format!(
                    "Derived from the built app in {} s: {} services kept, {} off, each kept one with its reason.",
                    fmt1(t),
                    keep.len(),
                    disable.len()
                );
                measured = true;
            }
        }
    }
    vec![
        BenchCapability {
            name: "Profile from the built app".into(),
            fast_ios: profile_fact,
            simslim: "No app reading: a hand-written --profile JSON, or --except/--keep flags (simslim 0.14.0 help).".into(),
            measured,
        },
        BenchCapability {
            name: "Repair while the app runs".into(),
            fast_ios: "`fast-ios heal` sees the app fail to reach a service that is off and turns it on with no reboot, then saves it to the app's profile. Not timed by bench: it needs the app to call the service (see README, Self-repair).".into(),
            simslim: "`simslim enable <udid> <ids>` turns services on live, but you must know which ones.".into(),
            measured: false,
        },
    ]
}

/// One fresh simulator's numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub slim_command: Option<String>,
    pub slim: Option<f64>,
    pub first_ready: f64,
    pub cold: f64,
    pub processes: usize,
    pub bytes: i64,
    pub disabled: usize,
    pub before: String,
    pub after: String,
}

/// The median; the mean of the middle two for an even count; 0 when empty.
pub fn median(xs: &[f64]) -> f64 {
    let mut s = xs.to_vec();
    s.sort_by(f64::total_cmp);
    match s.len() {
        0 => 0.0,
        n if n % 2 == 1 => s[n / 2],
        n => (s[n / 2 - 1] + s[n / 2]) / 2.0,
    }
}

fn worst(p: &[&str]) -> String {
    if p.contains(&"critical") {
        "critical"
    } else if p.contains(&"warning") {
        "warning"
    } else {
        "normal"
    }
    .into()
}

/// One variant's row from its runs (at least one).
pub fn aggregate(variant: &str, runs: &[Sample]) -> BenchVariant {
    let first = &runs[0];
    let slims: Vec<f64> = runs.iter().filter_map(|r| r.slim).collect();
    let before: Vec<&str> = runs.iter().map(|r| r.before.as_str()).collect();
    let after: Vec<&str> = runs.iter().map(|r| r.after.as_str()).collect();
    let firsts: Vec<f64> = runs.iter().map(|r| r.first_ready).collect();
    let colds: Vec<f64> = runs.iter().map(|r| r.cold).collect();
    BenchVariant {
        variant: variant.into(),
        slim_command: first.slim_command.clone(),
        slim_seconds: (!slims.is_empty()).then(|| hundredths(median(&slims))),
        first_ready_seconds: hundredths(median(&firsts)),
        cold_boot_seconds: hundredths(median(&colds)),
        slim_samples: slims.iter().map(|x| hundredths(*x)).collect(),
        first_ready_samples: firsts.iter().map(|x| hundredths(*x)).collect(),
        cold_boot_samples: colds.iter().map(|x| hundredths(*x)).collect(),
        runs: runs.len(),
        processes: first.processes,
        memory_bytes: first.bytes,
        services_disabled: first.disabled,
        pressure_before: worst(&before),
        pressure_after: worst(&after),
        noisy: before.iter().chain(&after).any(|p| *p != "normal"),
    }
}

async fn timed<T, F: Future<Output = Result<T, FiosError>>>(fut: F) -> Result<f64, FiosError> {
    let t0 = Instant::now();
    fut.await?;
    Ok(t0.elapsed().as_secs_f64())
}

async fn measure_variant(
    variant: &str,
    udid: &str,
    set_path: &str,
    o: &BenchOptions,
    measure_memory: bool,
    log: Log<'_>,
) -> Result<Sample, FiosError> {
    let before = pressure();
    let mut slim_command = None;
    let mut slim_seconds = None;
    let first_ready;
    match variant {
        "stock" => {
            log("[stock] first boot");
            first_ready = timed(simctl::boot_and_wait(udid)).await?;
        }
        "fast-ios" => {
            let mut args = vec!["slim".to_string(), udid.into(), "--set".into(), set_path.into()];
            match &o.app {
                Some(app) => args.extend(["--app".into(), app.clone()]),
                None => args.push("--full".into()),
            }
            let command = format!("fast-ios {}", args.join(" ").replace(set_path, "<set>"));
            log(&format!("[fast-ios] {command}"));
            slim_command = Some(command);
            let s = timed(shell_run(Cmd::new(&o.fast_ios_path).args(args))).await?;
            log("[fast-ios] first boot");
            let b = timed(simctl::boot_and_wait(udid)).await?;
            slim_seconds = Some(s);
            first_ready = s + b;
        }
        "simslim" => {
            let Some(simslim) = &o.simslim_path else { return Err(usage("simslim is not installed.")) };
            let command = format!("simslim --set <set> on {udid}");
            log(&format!("[simslim] {command}"));
            slim_command = Some(command);
            let s = timed(shell_run(Cmd::new(simslim).args(["--set", set_path, "on", udid]))).await?;
            slim_seconds = Some(s);
            if !simctl::device(udid).await?.is_booted() {
                first_ready = s + timed(simctl::boot_and_wait(udid)).await?;
            } else {
                simctl::boot_and_wait(udid).await?; // returns at once when ready
                first_ready = s;
            }
        }
        other => {
            return Err(usage(format!("Unknown bench variant {other}. Use stock, fast-ios or simslim.")));
        }
    }
    log(&format!("[{variant}] ready after {} s; shutting down for a cold boot", fmt1(first_ready)));
    simctl::shutdown_and_wait(udid).await?;
    let cold = timed(simctl::boot_and_wait(udid)).await?;
    let mut sample = Sample {
        slim_command,
        slim: slim_seconds,
        first_ready,
        cold,
        processes: 0,
        bytes: 0,
        disabled: 0,
        before,
        after: pressure(),
    };
    if !measure_memory {
        log(&format!("[{variant}] cold boot {} s", fmt1(cold)));
        return Ok(sample);
    }
    log(&format!("[{variant}] cold boot {} s; settling {} s", fmt1(cold), o.settle_seconds));
    tokio::time::sleep(Duration::from_secs(o.settle_seconds)).await;
    let procs = measure::detailed(udid).await?;
    sample.disabled = simctl::print_disabled(udid).await.map(|d| d.len()).unwrap_or(0);
    sample.after = pressure();
    sample.processes = procs.len();
    sample.bytes = procs.iter().map(|p| p.bytes).sum();
    log(&format!(
        "[{variant}] {} processes, {} MB, {} disabled",
        procs.len(),
        sample.bytes / 1_048_576,
        sample.disabled
    ));
    Ok(sample)
}

/// Shuts down and deletes a bench simulator and forgets it.
pub async fn discard(udid: &str) {
    if udid.is_empty() {
        return;
    }
    let _ = simctl::simctl_unchecked(["shutdown", udid]).await;
    let _ = simctl::simctl_unchecked(["delete", udid]).await;
    let _ = std::fs::remove_dir_all(disabled_store::folder(udid));
    let _ = state_store::update(|s| s.devices.remove(udid));
}

/// Median and fastest wall time of `runs` runs of a command, in ms.
/// `unset_set` runs it on the default device set.
pub async fn time_command(
    tool: &str,
    path: &str,
    args: &[&str],
    runs: usize,
    unset_set: bool,
) -> Result<BenchStartup, FiosError> {
    let mut times = Vec::new();
    for _ in 0..runs.max(1) {
        let mut cmd = Cmd::new(path).args(args.iter().copied()).unchecked();
        if unset_set {
            cmd = cmd.env("FASTIOS_DEVICE_SET", "");
        }
        times.push(timed(shell_run(cmd)).await? * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let mut words = vec![tool];
    words.extend(args);
    Ok(BenchStartup {
        tool: tool.into(),
        command: words.join(" "),
        runs: times.len(),
        median_ms: hundredths(times[times.len() / 2]),
        min_ms: hundredths(times[0]),
    })
}

/// A sysctl value as text (`sysctl -n`), "" when unknown.
pub async fn sysctl_string(name: &str) -> String {
    shell_run(Cmd::new("/usr/sbin/sysctl").args(["-n", name]).unchecked())
        .await
        .ok()
        .filter(|r| r.status == 0)
        .map(|r| r.text().trim().to_string())
        .unwrap_or_default()
}

/// The Mac the bench ran on.
pub async fn host() -> BenchHost {
    let mac_os = shell_run(Cmd::new("/usr/bin/sw_vers").arg("-productVersion"))
        .await
        .map(|r| r.text().trim().to_string())
        .unwrap_or_else(|_| "?".into());
    let xcode = shell_run(Cmd::new("/usr/bin/xcrun").args(["xcodebuild", "-version"]))
        .await
        .map(|r| r.text().split('\n').filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|_| "?".into());
    BenchHost {
        model: sysctl_string("hw.model").await,
        cpu: sysctl_string("machdep.cpu.brand_string").await,
        memory_gb: fios_lease::memory().total_mb / 1024,
        mac_os,
        xcode,
    }
}
