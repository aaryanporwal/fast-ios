//! `bench --scenario shot` (Swift's BenchShot.swift): first shot (runner
//! session starts), next shot (session reused), a shot without a session
//! (one xcodebuild per tree), a shot without the tree, and a downscaled
//! one. The tree needs the default device set, so this creates one
//! simulator there, named fast-ios-bench-shot, and deletes it at the end.

use std::collections::BTreeMap;
use std::time::Duration;

use fios_cache::AppCacheSummary;
use fios_core::json::date;
use fios_core::{FiosError, SCHEMA_VERSION};
use fios_host::clock;
use fios_lease::manager;
use fios_shot::shot::{self as shot_cmd, Options};
use fios_shot::{ShotResult, shot_runner, shot_session};
use fios_sim::{Log, simctl};
use serde::Serialize;

use super::{BenchOptions, BenchOutput, discard, host, median, pressure, usage};

/// One way of taking a shot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BenchShotRow {
    pub name: String,
    /// The shot options, as CLI flags.
    pub flags: String,
    /// Median of the whole `shot` call, in milliseconds.
    pub total_ms: i64,
    /// Median of the tree part (session start + read, or one xcodebuild
    /// run); null without a tree.
    pub tree_ms: Option<i64>,
    /// Median wait for the screen to settle (depends on the app's screen,
    /// not on fast-ios).
    pub screen_ms: i64,
    pub screenshot_bytes: i64,
    pub screenshot_width: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_elements: Option<i64>,
    pub samples_ms: Vec<i64>,
}

struct Case {
    name: &'static str,
    flags: &'static str,
    configure: fn(&mut Options),
    cold_session: bool,
}

const CASES: [Case; 5] = [
    Case { name: "First shot with tree (runner starts)", flags: "", configure: |_| {}, cold_session: true },
    Case { name: "Next shot with tree (runner reused)", flags: "", configure: |_| {}, cold_session: false },
    Case {
        name: "Shot with tree, no session",
        flags: "--no-session",
        configure: |o| o.session = false,
        cold_session: true,
    },
    Case { name: "Shot without tree", flags: "--no-tree", configure: |o| o.tree = false, cold_session: false },
    Case {
        name: "Shot without tree, 400 px wide",
        flags: "--no-tree --max-width 400",
        configure: |o| {
            o.tree = false;
            o.max_width = Some(400);
        },
        cold_session: false,
    },
];

const STOP_WAIT: Duration = Duration::from_secs(30);

type Shot = ShotResult<AppCacheSummary>;

/// The rows from each case's results.
pub fn rows(samples: &BTreeMap<&str, Vec<Shot>>) -> Vec<BenchShotRow> {
    CASES
        .iter()
        .map(|c| {
            let rs: &[Shot] = samples.get(c.name).map(Vec::as_slice).unwrap_or(&[]);
            let med = |f: &dyn Fn(&Shot) -> Option<i64>| {
                let xs: Vec<f64> = rs.iter().filter_map(f).map(|x| x as f64).collect();
                (!xs.is_empty()).then(|| median(&xs) as i64)
            };
            let step = |r: &Shot, names: &[&str]| {
                let hits: Vec<i64> =
                    r.timings.iter().filter(|t| names.contains(&t.step.as_str())).map(|t| t.ms).collect();
                (!hits.is_empty()).then(|| hits.iter().sum())
            };
            let last = rs.last();
            BenchShotRow {
                name: c.name.into(),
                flags: c.flags.into(),
                total_ms: med(&|r| Some(r.total_ms)).unwrap_or(0),
                tree_ms: med(&|r| step(r, &["treeSession", "tree"])),
                screen_ms: med(&|r| step(r, &["stableScreen"])).unwrap_or(0),
                screenshot_bytes: med(&|r| Some(r.screenshot_bytes as i64)).unwrap_or(0),
                screenshot_width: last.map(|r| r.screenshot_width as i64).unwrap_or(0),
                tree_elements: last.and_then(|r| r.tree_elements.map(|n| n as i64)),
                samples_ms: rs.iter().map(|r| r.total_ms).collect(),
            }
        })
        .collect()
}

/// The shot scenario, in the default device set.
pub async fn scenario(o: &BenchOptions, log: Log<'_>) -> Result<BenchOutput, FiosError> {
    let Some(app_path) = o.app.clone() else {
        return Err(usage("The shot scenario needs --app <built .app or folder>."));
    };
    simctl::with_default_device_set(scenario_in_default_set(o, &app_path, log)).await
}

async fn scenario_in_default_set(o: &BenchOptions, app_path: &str, log: Log<'_>) -> Result<BenchOutput, FiosError> {
    let (runtime, device_type) = manager::resolve_target(o.runtime.as_deref(), o.device_type.as_deref()).await?;
    let pressure_before = pressure();
    log(&format!("Shot scenario: creating fast-ios-bench-shot ({device_type} on {runtime}) in the default device set"));
    let udid =
        simctl::simctl(["create", "fast-ios-bench-shot", &device_type, &runtime]).await?.text().trim().to_string();
    let measured = measure(o, app_path, &udid, log).await;
    shot_session::stop_and_wait(&udid, STOP_WAIT).await;
    discard(&udid).await;
    let rows = measured?;

    let pressure_after = pressure();
    let noisy = pressure_before != "normal" || pressure_after != "normal";
    let mut notes = vec![
        "Shot scenario: the app was installed before the first row; each row relaunches it. Tree time is the runner session start plus the read, or one xcodebuild run with --no-session.".to_string(),
        "Screen time is the wait for this app's screen to settle and depends on the app, not on fast-ios.".to_string(),
    ];
    if noisy {
        notes
            .push(format!("Memory pressure was not normal ({pressure_before} → {pressure_after}): timings are noisy."));
    }
    Ok(BenchOutput {
        schema_version: SCHEMA_VERSION,
        date: date::format(&clock::now()),
        host: host().await,
        runtime,
        device_type,
        fast_ios_profile: app_path.into(),
        simslim_version: None,
        settle_seconds: 0,
        variants: Vec::new(),
        app: Vec::new(),
        shot: rows,
        parallel: Vec::new(),
        capabilities: Vec::new(),
        startup: Vec::new(),
        noisy,
        notes,
    })
}

async fn measure(o: &BenchOptions, app_path: &str, udid: &str, log: Log<'_>) -> Result<Vec<BenchShotRow>, FiosError> {
    simctl::boot_and_wait(udid).await?;
    shot_runner::prepare(log).await?;
    // Install once, so no row pays for it.
    let mut warm = Options::new(app_path, std::env::temp_dir().join("fast-ios-bench-shots"));
    warm.udid = Some(udid.to_string());
    warm.tree = false;
    shot_cmd::run_with_log(&warm, log).await?;

    let mut samples: BTreeMap<&str, Vec<Shot>> = BTreeMap::new();
    for round in 1..=o.repeats.max(1) {
        for c in &CASES {
            if c.cold_session {
                shot_session::stop_and_wait(udid, STOP_WAIT).await;
            }
            log(&format!("[shot] round {round}: {}", c.name));
            let mut opts = warm.clone();
            opts.tree = true;
            (c.configure)(&mut opts);
            samples.entry(c.name).or_default().push(shot_cmd::run_with_log(&opts, &|_| {}).await?);
        }
    }
    Ok(rows(&samples))
}
