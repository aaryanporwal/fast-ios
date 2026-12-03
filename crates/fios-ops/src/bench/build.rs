//! `fast-ios bench --scenario build` (Swift's BuildBench): what the app
//! cache saves on one project. Runs the caller's build command once (the
//! compile a miss pays), stores the app in a throwaway cache, then times
//! cache hits (fingerprint + lookup, what a hit pays) and the fingerprint
//! alone. No simulator: install and launch take the same time either way.

use std::time::Instant;

use fios_cache::AppCacheRequest;
use fios_core::units::tenths;
use fios_core::{FiosError, SCHEMA_VERSION};
use fios_inspect::fingerprint::{self, FingerprintOptions};
use fios_sim::Log;
use serde::Serialize;

/// What to measure.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildBenchOptions {
    pub project: String,
    pub build: String,
    pub built_app: Option<String>,
    pub configuration: String,
    pub repeats: usize,
}

impl BuildBenchOptions {
    pub fn new(project: impl Into<String>, build: impl Into<String>) -> Self {
        Self {
            project: project.into(),
            build: build.into(),
            built_app: None,
            configuration: "Debug".into(),
            repeats: 3,
        }
    }
}

/// `bench --scenario build --json`.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BuildBenchResult {
    pub schema_version: i64,
    /// "build".
    pub scenario: String,
    pub project: String,
    /// expo (native inputs only) or files (every file).
    pub kind: String,
    pub fingerprint: String,
    pub inputs: usize,
    pub xcode: String,
    pub mac: String,
    pub compile_seconds: f64,
    pub fingerprint_seconds: Vec<f64>,
    pub fingerprint_median: f64,
    pub hit_seconds: Vec<f64>,
    pub hit_median: f64,
    pub saved_seconds: f64,
    pub app_bytes: i64,
    pub notes: Vec<String>,
}

/// The median, the middle two averaged and rounded to hundredths; 0 when empty.
pub fn median(xs: &[f64]) -> f64 {
    let mut s = xs.to_vec();
    s.sort_by(f64::total_cmp);
    match s.len() {
        0 => 0.0,
        n if n % 2 == 1 => s[n / 2],
        n => ((s[n / 2 - 1] + s[n / 2]) / 2.0 * 100.0).round() / 100.0,
    }
}

/// The CPU, else the architecture.
pub async fn mac_model() -> String {
    let cpu = super::sysctl_string("machdep.cpu.brand_string").await;
    if cpu.is_empty() { fingerprint::host_arch().to_string() } else { cpu }
}

fn hundredths_since(t0: Instant) -> f64 {
    (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0
}

/// Runs the build bench in a throwaway cache, so it never fills or reads
/// the real one.
pub async fn run(o: &BuildBenchOptions, log: Log<'_>) -> Result<BuildBenchResult, FiosError> {
    let id = uuid::Uuid::new_v4().to_string().to_uppercase();
    let temp = std::env::temp_dir().join(format!("fast-ios-bench-cache-{id}"));
    let result = fios_cache::with_cache_dir(temp.clone(), run_in_cache(o, log)).await;
    let _ = std::fs::remove_dir_all(&temp);
    result
}

async fn run_in_cache(o: &BuildBenchOptions, log: Log<'_>) -> Result<BuildBenchResult, FiosError> {
    let options = FingerprintOptions { configuration: o.configuration.clone(), ..Default::default() };
    log(&format!("Fingerprint: one warm-up run, then {} timed runs…", o.repeats));
    let mut fp = fingerprint::compute(&o.project, &options).await?;
    let mut fp_times = Vec::new();
    for _ in 0..o.repeats {
        let t0 = Instant::now();
        fp = fingerprint::compute(&o.project, &options).await?;
        fp_times.push(hundredths_since(t0));
    }
    log(&format!("Compiling with `{}` (the cost of a miss)…", o.build));
    let root = fios_cache::store::absolute(&o.project);
    let (app, compile) =
        fios_cache::build::run_build(&o.build, &root, o.built_app.as_deref(), &o.configuration).await?;
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stored = fios_cache::store::add(&app, &fp, &name, None, Some(compile))?;
    log(&format!("Timing {} app cache hits (fingerprint + lookup)…", o.repeats));
    let request = AppCacheRequest { options, ..Default::default() };
    let mut hit_times = Vec::new();
    for _ in 0..o.repeats {
        let t0 = Instant::now();
        let status = fios_cache::build::resolve(&o.project, &request, &|_| {})
            .await?
            .map(|r| r.summary.status)
            .unwrap_or_else(|| "none".into());
        hit_times.push(hundredths_since(t0));
        if status != "hit" {
            return Err(FiosError::internal(format!(
                "The project changed while the bench ran (a cache lookup was a {status}, not a hit). Run the bench again on a project nobody is editing."
            )));
        }
    }
    let (fp_median, hit_median) = (median(&fp_times), median(&hit_times));
    Ok(BuildBenchResult {
        schema_version: SCHEMA_VERSION,
        scenario: "build".into(),
        project: name,
        kind: fp.kind.as_str().into(),
        fingerprint: fp.hash.clone(),
        inputs: fp.inputs.len(),
        xcode: fp.inputs.get("xcode").cloned().unwrap_or_else(|| "unknown".into()),
        mac: mac_model().await,
        compile_seconds: tenths(compile),
        fingerprint_seconds: fp_times,
        fingerprint_median: fp_median,
        hit_seconds: hit_times,
        hit_median,
        saved_seconds: tenths(compile - hit_median),
        app_bytes: stored.size_bytes,
        notes: vec![
            "The compile is whatever the build command does, run once: give it a fresh -derivedDataPath to measure a cold compile.".into(),
            "A hit is the fingerprint plus the cache lookup. Installing and launching take the same time either way and are not included.".into(),
            format!("Medians of {} runs after one warm-up fingerprint.", o.repeats),
        ],
    })
}
