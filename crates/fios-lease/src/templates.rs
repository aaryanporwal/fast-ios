//! Slim templates (Swift's `Templates`): one shut-down simulator per device
//! set, runtime and device type that has already finished its first boot.
//! New pool simulators are `simctl clone`s of it, so they skip first-boot
//! setup (measured: slim boot 14 s fresh, 3 s from a clone). A clone does
//! not copy launchd overrides (they are keyed by UDID), so the lease writes
//! them again as usual.
//!
//! A template never gets an app installed and is never leased, so clones
//! carry no app data or caches. Templates are created and deleted only by
//! fast-ios (`fast-ios-template-…`). `FASTIOS_TEMPLATE=off` turns them off.
//!
//! State: `templates.json` beside leases.json, under flock on
//! `templates.lock`, ISO 8601 dates as Swift wrote them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use fios_core::json::date::{self, Date};
use fios_core::model::{AdmissionPolicy, ProcessRef};
use fios_core::units::tenths;
use fios_core::{FiosError, profile};
use fios_host::{clock, fsx, paths, process, shell};
use fios_sim::{Log, disabled_store, sim_health, simctl};
use serde::{Deserialize, Serialize, Serializer};

/// Name prefix of every template.
pub const PREFIX: &str = "fast-ios-template-";

/// One template, as `templates.json` stores it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateRecord {
    pub udid: String,
    pub name: String,
    pub device_set: String,
    pub runtime: String,
    pub device_type: String,
    #[serde(with = "date::iso")]
    pub created_at: Date,
    /// False while it is being built.
    pub ready: bool,
    /// The process building it, while not ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builder: Option<ProcessRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_seconds: Option<f64>,
}

/// `templates.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TemplateState {
    /// Keyed by [`key`].
    #[serde(default)]
    pub templates: BTreeMap<String, TemplateRecord>,
}

/// Swift's default `Date` encoding: seconds since 2001-01-01, a number.
fn swift_reference<S: Serializer>(d: &Date, s: S) -> Result<S::Ok, S::Error> {
    let unix = d.timestamp() as f64 + f64::from(d.timestamp_subsec_nanos()) / 1e9;
    s.serialize_f64(unix - date::SWIFT_REFERENCE_EPOCH as f64)
}

/// A template as `template --json` prints it. The Swift CLI encoded the
/// record with a plain `JSONEncoder`, so `createdAt` is a number of seconds
/// since 2001-01-01; kept for identical output.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplateOutput {
    pub udid: String,
    pub name: String,
    pub device_set: String,
    pub runtime: String,
    pub device_type: String,
    /// Seconds since 2001-01-01 (Swift's reference date).
    #[serde(serialize_with = "swift_reference")]
    #[schemars(with = "f64")]
    pub created_at: Date,
    pub ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builder: Option<ProcessRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_seconds: Option<f64>,
}

impl From<&TemplateRecord> for TemplateOutput {
    fn from(r: &TemplateRecord) -> Self {
        Self {
            udid: r.udid.clone(),
            name: r.name.clone(),
            device_set: r.device_set.clone(),
            runtime: r.runtime.clone(),
            device_type: r.device_type.clone(),
            created_at: r.created_at,
            ready: r.ready,
            builder: r.builder.clone(),
            build_seconds: r.build_seconds,
        }
    }
}

/// `template --json`: `{"schemaVersion": 1, "templates": [...]}`.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemplatesOutput {
    pub schema_version: i64,
    pub templates: Vec<TemplateOutput>,
}

/// `template --json` for every template.
pub fn output() -> TemplatesOutput {
    TemplatesOutput {
        schema_version: fios_core::SCHEMA_VERSION,
        templates: list().iter().map(TemplateOutput::from).collect(),
    }
}

/// False when `FASTIOS_TEMPLATE=off`.
pub fn enabled() -> bool {
    std::env::var("FASTIOS_TEMPLATE").map(|v| v.to_lowercase() != "off").unwrap_or(true)
}

/// `<state folder>/templates.json`
pub fn path() -> PathBuf {
    paths::state_file("templates.json")
}

fn lock_path() -> PathBuf {
    paths::state_file("templates.lock")
}

/// "<set>|<runtime>|<device type>"
pub fn key(set: &str, runtime: &str, device_type: &str) -> String {
    format!("{set}|{runtime}|{device_type}")
}

/// Runs `body` on the template table under the lock and writes it back.
pub fn with_lock<T>(body: impl FnOnce(&mut TemplateState) -> T) -> Result<T, FiosError> {
    fsx::with_lock(&lock_path(), || {
        let mut state: TemplateState = fsx::read_json(&path()).unwrap_or_default();
        let out = body(&mut state);
        fsx::write_json_pretty(&path(), &state)?;
        Ok(out)
    })
}

fn current_key(runtime: &str, device_type: &str) -> String {
    key(&crate::current_set(), runtime, device_type)
}

/// The ready template's UDID, if one exists and is shut down.
pub async fn ready(runtime: &str, device_type: &str) -> Option<String> {
    if !enabled() {
        return None;
    }
    let k = current_key(runtime, device_type);
    let rec = with_lock(|s| s.templates.get(&k).cloned()).ok().flatten()?;
    if !rec.ready {
        return None;
    }
    let device = simctl::device(&rec.udid).await.ok()?;
    (device.state == "Shutdown" && device.is_available).then_some(rec.udid)
}

/// A new simulator for the pool: a clone of the ready template, or a plain
/// `simctl create` when there is none (or cloning fails). Returns the UDID
/// and whether it was cloned.
pub async fn make_device(
    name: &str,
    runtime: &str,
    device_type: &str,
    log: Log<'_>,
) -> Result<(String, bool), FiosError> {
    if let Some(template) = ready(runtime, device_type).await {
        match simctl::simctl(["clone", template.as_str(), name]).await {
            Ok(out) => {
                let udid = out.text().trim().to_string();
                if process::is_uuid(&udid) {
                    log(&format!(
                        "Copied {name} from a light template (a ready-made light simulator), which skips first-start setup."
                    ));
                    return Ok((udid, true));
                }
            }
            Err(e) => {
                log(&format!("clone from template {template} failed ({e}); creating instead"));
                remove(runtime, device_type, log).await;
            }
        }
    }
    log(&format!("Creating a new simulator, {name}…"));
    let udid = simctl::simctl(["create", name, device_type, runtime]).await?.text().trim().to_string();
    Ok((udid, false))
}

fn last_component(id: &str) -> &str {
    id.rsplit('.').next().unwrap_or(id)
}

/// The template's name: `fast-ios-template-ios-27-0-iphone-18-pro`.
pub fn name(runtime: &str, device_type: &str) -> String {
    format!("{PREFIX}{}-{}", last_component(runtime), last_component(device_type)).to_lowercase()
}

/// Builds the template: create, write the full slim overrides, boot once
/// (first-boot setup runs here), shut down. Returns the record. A second
/// builder of the same template backs off.
pub async fn build(runtime: &str, device_type: &str, log: Log<'_>) -> Result<TemplateRecord, FiosError> {
    let set = crate::current_set();
    let k = key(&set, runtime, device_type);
    let started = clock::now();
    let name = name(runtime, device_type);
    let record = |udid: &str, ready: bool, builder: Option<ProcessRef>, seconds: Option<f64>| TemplateRecord {
        udid: udid.to_string(),
        name: name.clone(),
        device_set: set.clone(),
        runtime: runtime.to_string(),
        device_type: device_type.to_string(),
        created_at: started,
        ready,
        builder,
        build_seconds: seconds,
    };
    // Claim the build; a second builder backs off.
    let claimed = with_lock(|state| {
        if let Some(r) = state.templates.get(&k)
            && (r.ready || r.builder.as_ref().is_some_and(process::is_alive))
        {
            return false;
        }
        state.templates.insert(k.clone(), record("", false, Some(process::current()), None));
        true
    })?;
    if !claimed {
        if let Some(r) = with_lock(|s| s.templates.get(&k).cloned())?
            && r.ready
        {
            return Ok(r);
        }
        return Err(FiosError::simulator(format!(
            "A template for {} on {} is already being built by another fast-ios.",
            last_component(device_type),
            last_component(runtime)
        )));
    }
    // A cancelled build drops the claim and the half-built simulator.
    let mut guard = BuildGuard { key: k.clone(), udid: String::new(), done: false };
    let built = build_claimed(&k, &name, runtime, device_type, started, &record, &mut guard.udid, log).await;
    guard.done = true;
    match built {
        Ok(rec) => Ok(rec),
        Err(e) => {
            let _ = with_lock(|s| s.templates.remove(&k));
            if !guard.udid.is_empty() {
                discard(&guard.udid).await;
            }
            Err(e)
        }
    }
}

/// Makes a record from (udid, ready, builder, build seconds).
type MakeRecord<'a> = dyn Fn(&str, bool, Option<ProcessRef>, Option<f64>) -> TemplateRecord + Send + Sync + 'a;

#[allow(clippy::too_many_arguments)]
async fn build_claimed(
    k: &str,
    name: &str,
    runtime: &str,
    device_type: &str,
    started: Date,
    record: &MakeRecord<'_>,
    created: &mut String,
    log: Log<'_>,
) -> Result<TemplateRecord, FiosError> {
    log(&format!("building template {name}"));
    let udid = simctl::simctl(["create", name, device_type, runtime]).await?.text().trim().to_string();
    *created = udid.clone();
    with_lock(|s| s.templates.insert(k.to_string(), record(&udid, false, Some(process::current()), None)))?;
    disabled_store::apply(&udid, &profile::full(&[]).disable_set())?;
    let timeout = sim_health::boot_timeout(&crate::memory(), sim_health::default_base());
    simctl::with_boot_timeout(Some(timeout), simctl::boot_and_wait(&udid)).await?;
    simctl::shutdown_and_wait(&udid).await?;
    let seconds = tenths((clock::now() - started).num_milliseconds() as f64 / 1000.0);
    let rec = record(&udid, true, None, Some(seconds));
    with_lock(|s| s.templates.insert(k.to_string(), rec.clone()))?;
    log(&format!("template {name} ready in {seconds} s"));
    Ok(rec)
}

/// Undoes a template build that was cancelled (a dropped future).
struct BuildGuard {
    key: String,
    udid: String,
    done: bool,
}

impl Drop for BuildGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let key = self.key.clone();
        let _ = with_lock(|s| s.templates.remove(&key));
        if !self.udid.is_empty() {
            discard_detached(&self.udid);
        }
    }
}

/// Deletes the half-built simulator from a drop, where nothing can be
/// awaited: simctl runs to completion on its own.
fn discard_detached(udid: &str) {
    disabled_store::remove(udid);
    let set = simctl::device_set();
    let mut args = vec!["simctl".to_string()];
    if let Some(set) = set {
        args.extend(["--set".to_string(), set]);
    }
    let mut shutdown = args.clone();
    shutdown.extend(["shutdown".to_string(), udid.to_string()]);
    let mut delete = args;
    delete.extend(["delete".to_string(), udid.to_string()]);
    let script = format!(
        "/usr/bin/xcrun {} >/dev/null 2>&1; /usr/bin/xcrun {} >/dev/null 2>&1",
        shell_words(&shutdown),
        shell_words(&delete)
    );
    shell::spawn_detached("/bin/sh", &["-c".to_string(), script]);
}

fn shell_words(words: &[String]) -> String {
    words.iter().map(|w| format!("'{}'", w.replace('\'', "'\\''"))).collect::<Vec<_>>().join(" ")
}

/// Deletes the template (only ever one fast-ios built).
pub async fn remove(runtime: &str, device_type: &str, log: Log<'_>) {
    let k = current_key(runtime, device_type);
    let Some(rec) = with_lock(|s| s.templates.remove(&k)).ok().flatten() else { return };
    if rec.udid.is_empty() || !rec.name.starts_with(PREFIX) {
        return;
    }
    log(&format!("deleting template {}", rec.name));
    discard(&rec.udid).await;
}

/// Every template, oldest first.
pub fn list() -> Vec<TemplateRecord> {
    let mut all: Vec<TemplateRecord> = with_lock(|s| s.templates.values().cloned().collect()).unwrap_or_default();
    all.sort_by_key(|t| t.created_at);
    all
}

async fn discard(udid: &str) {
    let _ = simctl::simctl_unchecked(["shutdown", udid]).await;
    let _ = simctl::simctl_unchecked(["delete", udid]).await;
    disabled_store::remove(udid);
}

/// Starts `fast-ios template --build` in its own process group, so the
/// caller returns at once. Only from the fast-ios CLI binary, only when no
/// template exists or is being built, and only when memory admits a boot.
pub fn schedule_build(runtime: &str, device_type: &str, policy: &AdmissionPolicy, log: Log<'_>) {
    if !enabled() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    if exe.file_name().and_then(|n| n.to_str()) != Some("fast-ios") {
        return;
    }
    let k = current_key(runtime, device_type);
    if let Some(r) = with_lock(|s| s.templates.get(&k).cloned()).ok().flatten()
        && (r.ready || r.builder.as_ref().is_some_and(process::is_alive))
    {
        return;
    }
    let memory = crate::memory();
    if !policy.admits(&memory, 0) {
        log(&format!("not building a template now: {}", policy.reason(&memory, 0)));
        return;
    }
    let mut args: Vec<String> = ["template", "--build", "--runtime", runtime, "--device-type", device_type]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Some(set) = simctl::device_set() {
        args.extend(["--set".to_string(), set]);
    }
    if shell::spawn_detached(&exe.to_string_lossy(), &args) {
        log("Building a light template in the background, so the next new simulator starts faster.");
    }
}
