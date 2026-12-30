//! Leasing slim, booted simulators (Swift's `LeaseManager`): a free booted
//! pool simulator first, a shut-down one second, a new one last. New boots
//! wait in a first-come queue while memory is short; a simulator that does
//! not boot or answer is retired and the lease tried again.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use fios_core::memory_advice::{AppMemory, RunningSimulator};
use fios_core::model::{
    AdmissionPolicy, Lease, LeaseState, LeaseStatus, LeaseTicket, MemoryStatus, PoolDevice, ProcessRef, SimDevice,
    SlimProfile,
};
use fios_core::sim_health::{BootFailure, Replacement};
use fios_core::units::{duration, tenths};
use fios_core::{Date, FiosError};
use fios_host::{clock, process};
use fios_sim::sim_health::{BootFailureContext, PoolExhausted};
use fios_sim::{Log, disabled_store, displays, fold, memory_advice, sim_health, simctl, slimmer, state_store};
use serde::{Deserialize, Serialize};

use crate::trim::{self, Decision, Reason};
use crate::{current_set, memory, store, templates};

/// Name prefix of the simulators fast-ios creates for the pool.
pub const POOL_PREFIX: &str = "fast-ios-lease-";

/// How long a request waits behind others whose simulators are starting.
/// Waiting for the Mac itself to free memory is [`LeaseRequest::memory_wait`].
pub const DEFAULT_QUEUE_WAIT: f64 = 300.0;

/// How long a request waits for memory unless told otherwise.
pub const DEFAULT_MEMORY_WAIT: f64 = 300.0;

/// How often a waiting request says it is still waiting, in seconds.
const PROGRESS_EVERY: f64 = 20.0;

/// Least time between two passes that free memory, in seconds.
const RECLAIM_EVERY: f64 = 15.0;

/// A wait at least this long gets a notification when it ends.
const NOTIFY_AFTER: f64 = 15.0;

/// `FASTIOS_WAIT_FOR_MEMORY` ("5m", "0"), else [`DEFAULT_MEMORY_WAIT`].
pub fn default_memory_wait() -> f64 {
    std::env::var("FASTIOS_WAIT_FOR_MEMORY")
        .ok()
        .and_then(|v| fios_core::units::parse_duration(&v))
        .filter(|t| *t >= 0.0)
        .unwrap_or(DEFAULT_MEMORY_WAIT)
}

/// What a lease asks for.
#[derive(Debug, Clone)]
pub struct LeaseRequest {
    pub profile: SlimProfile,
    /// Runtime identifier, "iOS 27.0" or "27.0". None: newest iOS runtime.
    pub runtime: Option<String>,
    /// Device type identifier or name. None: newest iPhone Pro (not Max).
    pub device_type: Option<String>,
    /// Lease length in seconds (default 30 min).
    pub ttl: f64,
    pub owner: Option<String>,
    /// Pid whose exit ends the lease. None: the caller (first non-shell
    /// ancestor).
    pub owner_pid: Option<i32>,
    /// Seconds to wait while the Mac itself is short of memory, freeing
    /// what it can meanwhile. Default [`default_memory_wait`]; 0 refuses
    /// at once (after one pass that frees memory).
    pub memory_wait: f64,
    /// Seconds to wait behind other requests and simulators already
    /// starting, when memory alone would allow the boot. At least
    /// `memory_wait`.
    pub queue_wait: f64,
    pub policy: AdmissionPolicy,
    /// Also lease shut-down simulators fast-ios did not create.
    pub allow_existing: bool,
    /// Lease this simulator (UDID or name) and no other; wait while
    /// someone else holds it.
    pub udid: Option<String>,
    /// Prefer a simulator already signed in to this app environment
    /// ("staging"); the one leased is recorded as signed in to it.
    pub environment: Option<String>,
}

impl LeaseRequest {
    pub fn new(profile: SlimProfile) -> Self {
        Self {
            profile,
            runtime: None,
            device_type: None,
            ttl: 30.0 * 60.0,
            owner: None,
            owner_pid: None,
            memory_wait: default_memory_wait(),
            queue_wait: DEFAULT_QUEUE_WAIT,
            policy: AdmissionPolicy::default(),
            allow_existing: false,
            udid: None,
            environment: None,
        }
    }
}

/// Where a leased simulator came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    #[serde(rename = "reused-booted")]
    ReusedBooted,
    #[serde(rename = "booted-shut-down")]
    BootedShutdown,
    #[serde(rename = "created")]
    Created,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReusedBooted => "reused-booted",
            Self::BootedShutdown => "booted-shut-down",
            Self::Created => "created",
        }
    }
}

/// A granted lease.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseResult {
    /// "leased".
    pub status: String,
    pub udid: String,
    pub name: String,
    /// The custom device set, None for the default set.
    pub device_set: Option<String>,
    pub runtime: String,
    pub device_type: String,
    pub profile: String,
    /// True when the profile turns services off, whatever its name:
    /// "full" is every optional service off, not a full simulator.
    pub light: bool,
    pub source: Source,
    pub owner: String,
    pub owner_pid: Option<i32>,
    pub expires_at: Date,
    pub waited_seconds: f64,
    pub prepare_seconds: f64,
    /// True when the simulator was cloned from a slim template.
    pub cloned: bool,
    /// Simulators that failed to boot or answer and were retired first.
    pub replaced: Vec<Replacement>,
    /// The app environment the simulator is recorded as signed in to.
    pub environment: Option<String>,
    /// True when it was already signed in to the requested environment;
    /// false means the holder still has to sign in.
    pub environment_matched: bool,
    /// What fast-ios did to free memory while this request waited.
    pub reclaimed: Vec<String>,
}

/// No simulator was started: the Mac is short of memory, or others were
/// ahead and the wait ran out.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseRefusal {
    /// "refused".
    pub status: String,
    /// "memory" or "queue".
    pub reason: String,
    pub detail: String,
    pub waited_seconds: f64,
    pub queue_position: Option<i64>,
    pub memory: MemoryStatus,
    pub policy: AdmissionPolicy,
    /// What uses the memory, in plain words (running simulators, largest apps).
    pub usage: Vec<String>,
    /// What to do now, with the exact command or flag.
    pub next_step: String,
    /// Memory refusals: the running simulators and the largest apps.
    pub simulators: Vec<RunningSimulator>,
    pub largest_apps: Vec<AppMemory>,
    /// What fast-ios did to free memory before refusing.
    pub reclaimed: Vec<String>,
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn lowercased_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_lowercase().chain(c).collect(),
        None => String::new(),
    }
}

impl LeaseRefusal {
    /// The reason as a sentence.
    pub fn sentence(&self) -> String {
        if self.reason != "memory" {
            return format!("{}.", capitalized(&self.detail));
        }
        fios_core::memory_advice::sentence(&self.memory, &self.policy, 0)
    }

    /// "No simulator was started: <why>", with the wait when there was one.
    pub fn headline(&self) -> String {
        let s = self.sentence();
        if self.waited_seconds < 1.0 {
            return format!("No simulator was started: {s}");
        }
        format!("No simulator was started: after waiting {} s, {}", self.waited_seconds as i64, lowercased_first(&s))
    }

    /// The full message: headline, what was freed, usage lines, then "Next: …".
    pub fn message(&self) -> String {
        let mut lines = vec![self.headline()];
        if !self.reclaimed.is_empty() {
            lines.push(format!("fast-ios already freed what it could: {}.", self.reclaimed.join("; ")));
        }
        lines.extend(self.usage.iter().cloned());
        if !self.next_step.is_empty() {
            lines.push(format!("Next: {}", self.next_step));
        }
        lines.join("\n")
    }

    /// The error code: `memory_pressure` or `queue_timeout` (also for a
    /// simulator someone else held for the whole wait).
    pub fn code(&self) -> &'static str {
        if self.reason == "memory" { "memory_pressure" } else { "queue_timeout" }
    }
}

impl std::fmt::Display for LeaseRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for LeaseRefusal {}

impl From<LeaseRefusal> for FiosError {
    /// The JSON error Swift's `JSONOutput.error` wrote for a refused lease:
    /// `nextStep`, `reason`, `waitedSeconds`, `memory`, and for memory
    /// refusals `simulators` and `largestApps`.
    fn from(r: LeaseRefusal) -> Self {
        use serde_json::{Map, Value};
        let mut fields = Map::new();
        if !r.next_step.is_empty() {
            fields.insert("nextStep".into(), Value::String(r.next_step.clone()));
        }
        fields.insert("reason".into(), Value::String(r.reason.clone()));
        fields.insert(
            "waitedSeconds".into(),
            serde_json::Number::from_f64(r.waited_seconds).map(Value::Number).unwrap_or(Value::Null),
        );
        fields.insert("memory".into(), fios_core::json::to_value(&r.memory).unwrap_or(Value::Null));
        if r.reason == "memory" {
            fields.insert(
                "simulators".into(),
                fios_core::json::to_value(&r.simulators).unwrap_or(Value::Array(Vec::new())),
            );
            fields.insert(
                "largestApps".into(),
                fios_core::json::to_value(&r.largest_apps).unwrap_or(Value::Array(Vec::new())),
            );
        }
        FiosError::Coded { code: r.code().to_string(), message: r.message(), fields }
    }
}

/// Why a lease did not end with a simulator.
#[derive(Debug)]
pub enum LeaseError {
    /// The Mac is short of memory, or the queue wait ran out. `lease`
    /// answers with it; `run` turns it into a `memory_pressure` or
    /// `queue_timeout` error.
    Refused(Box<LeaseRefusal>),
    /// Anything else, including [`PoolExhausted`] after the last attempt.
    Failed(FiosError),
}

impl std::fmt::Display for LeaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(r) => r.fmt(f),
            Self::Failed(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for LeaseError {}

impl From<FiosError> for LeaseError {
    fn from(e: FiosError) -> Self {
        Self::Failed(e)
    }
}

impl From<LeaseError> for FiosError {
    fn from(e: LeaseError) -> Self {
        match e {
            LeaseError::Refused(r) => (*r).into(),
            LeaseError::Failed(e) => e,
        }
    }
}

/// One attempt's failure.
enum AttemptError {
    Boot(BootFailureContext),
    Lease(LeaseError),
}

impl From<FiosError> for AttemptError {
    fn from(e: FiosError) -> Self {
        Self::Lease(LeaseError::Failed(e))
    }
}

/// A line sink that lives as long as the task.
pub type SharedLog = Arc<dyn Fn(&str) + Send + Sync>;

tokio::task_local! {
    static WAIT_LOG: SharedLog;
}

/// Runs `fut` with `log` also getting the waiting lines. `--json` sends
/// them to stderr, so an agent sees a wait while stdout stays one JSON
/// document.
pub async fn with_wait_log<F: Future>(log: SharedLog, fut: F) -> F::Output {
    WAIT_LOG.scope(log, fut).await
}

fn wait_log() -> Option<SharedLog> {
    WAIT_LOG.try_with(Arc::clone).ok()
}

/// `FASTIOS_MAX_ATTEMPTS`, else 3.
pub fn max_attempts() -> usize {
    std::env::var("FASTIOS_MAX_ATTEMPTS").ok().and_then(|v| v.parse().ok()).unwrap_or(3)
}

/// Leases a slim, booted simulator: a free booted pool simulator first, a
/// shut-down one second, a new one last. New boots wait in a FIFO queue
/// while memory is short.
///
/// A simulator that does not boot within the adaptive timeout, fails to
/// boot, or boots without launchd answering is retired (deleted when
/// fast-ios created it, else only dropped from the pool) and the lease is
/// tried again, up to [`max_attempts`] times. Each one is in `replaced`.
pub async fn lease(req: &LeaseRequest, log: Log<'_>) -> Result<LeaseResult, LeaseError> {
    let max = max_attempts().max(1);
    let mut replaced = Vec::new();
    let mut n = 0;
    loop {
        n += 1;
        if n > 1 {
            log(&format!("attempt {n} of {max}"));
        }
        match lease_once(req, log).await {
            Ok(mut r) => {
                r.replaced = replaced;
                return Ok(r);
            }
            Err(AttemptError::Lease(e)) => return Err(e),
            Err(AttemptError::Boot(failed)) => {
                replaced.push(retire(&failed, log).await);
                if n >= max {
                    return Err(LeaseError::Failed(PoolExhausted { replaced }.into()));
                }
            }
        }
    }
}

/// Takes a failed simulator out of service: shut down, deleted if fast-ios
/// created it, removed from the pool and from any lease.
pub async fn retire(failed: &BootFailureContext, log: Log<'_>) -> Replacement {
    let delete = sim_health::should_delete(failed.adopted);
    log(&format!(
        "Simulator {} did not start properly ({}); {}.",
        failed.udid,
        failed.failure,
        if delete { "deleting it and trying another" } else { "leaving it alone and trying another" }
    ));
    let _ = simctl::simctl_unchecked(["shutdown", failed.udid.as_str()]).await;
    if delete {
        let _ = simctl::simctl_unchecked(["delete", failed.udid.as_str()]).await;
        disabled_store::remove(&failed.udid);
        let _ = state_store::forget(&failed.udid);
    }
    let _ = store::with_lock(|state| {
        state.pool.remove(&failed.udid);
        state.leases.remove(&failed.udid);
    });
    failed.replacement()
}

enum Step {
    /// Lease this one; true when it is already signed in to the requested
    /// environment.
    Use(String, Source, bool),
    Create(String),
    Reclaim(String),
    Wait {
        reason: String,
        detail: String,
        position: i64,
    },
}

/// Whether a new boot may start now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Go,
    /// Shut down this idle pool simulator of another kind first.
    Reclaim(String),
    /// reason "memory": the Mac itself is short, and only `memory_wait`
    /// waits. reason "queue": others go first or are still starting.
    Wait {
        reason: String,
        detail: String,
    },
}

/// Whether a new boot may start now. `position` is this request's place in
/// the queue, `pending` the boots already under way, `idle` a free running
/// pool simulator of another kind that could be shut down.
pub fn admission(
    position: i64,
    pending: i64,
    memory: &MemoryStatus,
    policy: &AdmissionPolicy,
    idle: Option<&str>,
) -> Admission {
    // The Mac itself is short: waiting for other agents does not help.
    let mac_short = !policy.admits(memory, 0);
    let short = Admission::Wait { reason: "memory".into(), detail: policy.reason(memory, 0) };
    if position != 0 {
        if mac_short && idle.is_none() {
            return short;
        }
        let ahead = if position == 1 {
            "1 other request for a new simulator was".to_string()
        } else {
            format!("{position} other requests for a new simulator were")
        };
        return Admission::Wait { reason: "queue".into(), detail: format!("{ahead} still ahead in the queue") };
    }
    if policy.admits(memory, pending) {
        return Admission::Go;
    }
    if let Some(idle) = idle {
        return Admission::Reclaim(idle.to_string());
    }
    if mac_short {
        return short;
    }
    // Memory is enough for one more, but not also for the ones already
    // starting: wait for them to finish.
    let starting =
        if pending == 1 { "1 other simulator was".to_string() } else { format!("{pending} other simulators were") };
    Admission::Wait {
        reason: "queue".into(),
        detail: format!("{starting} still starting, and there is memory for only one more at a time"),
    }
}

/// How long a request waits for `reason` before it is refused, in seconds.
pub fn wait_limit(reason: &str, req: &LeaseRequest) -> f64 {
    if reason == "memory" { req.memory_wait } else { req.memory_wait.max(req.queue_wait) }
}

/// What a waiting request is told, the first time and when the reason
/// changes: why, its place, what was freed, and how long it will wait.
#[allow(clippy::too_many_arguments)]
pub fn wait_sentence(
    reason: &str,
    detail: &str,
    memory: &MemoryStatus,
    policy: &AdmissionPolicy,
    position: i64,
    waiting: usize,
    freed: &[String],
    limit: f64,
) -> String {
    let mut s = match reason {
        "memory" => format!(
            "Mac memory is low, so fast-ios cannot start a new simulator yet. {}",
            fios_core::memory_advice::sentence(memory, policy, 0)
        ),
        "held" => format!("Waiting for the simulator you asked for: {detail}."),
        _ => format!("Waiting to start a new simulator: {detail}."),
    };
    if !freed.is_empty() {
        s.push_str(&format!(" Freed so far: {}.", freed.join("; ")));
    } else if reason == "memory" {
        s.push_str(" Nothing idle is left to shut down; waiting for memory or a released simulator.");
    }
    if waiting > 1 {
        s.push_str(&format!(" Place in line: {} of {waiting}.", position + 1));
    }
    let flag = if reason == "memory" { " (--wait-for-memory changes that; 0 answers at once)" } else { "" };
    s.push_str(&format!(" Gives up after {}{flag}.", duration(limit)));
    s
}

/// The refusal, with what uses the memory and the choices, read now.
pub async fn refusal(
    reason: &str,
    detail: &str,
    waited: f64,
    position: i64,
    memory: &MemoryStatus,
    req: &LeaseRequest,
) -> LeaseRefusal {
    let mut r = LeaseRefusal {
        status: "refused".into(),
        reason: reason.into(),
        detail: detail.into(),
        waited_seconds: waited.round(),
        queue_position: Some(position),
        memory: memory.clone(),
        policy: req.policy.clone(),
        usage: Vec::new(),
        next_step: String::new(),
        simulators: Vec::new(),
        largest_apps: Vec::new(),
        reclaimed: Vec::new(),
    };
    if reason != "memory" {
        r.next_step =
            "Try again in a minute, or wait longer with `--wait-for-memory 10m`. `fast-ios leases` shows the queue."
                .into();
        return r;
    }
    let advice = memory_advice::current(&req.policy, 0, memory, true, store::load()).await;
    r.usage = advice.usage;
    r.simulators = advice.simulators;
    r.largest_apps = advice.largest_apps;
    r.next_step = advice.next_step;
    // A lane needs no new simulator: about 37 MB in one that already runs.
    r.next_step.push_str(
        " To see, tap and type in the app, a lane needs no new simulator: `fast-ios lane start <app> --sim <udid of a running simulator>`.",
    );
    if req.memory_wait < 1.0 {
        r.next_step
            .push_str(" Or wait for memory with `--wait-for-memory 5m` (a line about every 20 s while it waits).");
    }
    r
}

/// Names of simulators by UDID, for messages.
pub async fn names_of<'a>(udids: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
    let wanted: BTreeSet<&str> = udids.collect();
    if wanted.is_empty() {
        return BTreeMap::new();
    }
    simctl::list_devices()
        .await
        .map(|d| d.into_iter().filter(|d| wanted.contains(d.udid.as_str())).map(|d| (d.udid, d.name)).collect())
        .unwrap_or_default()
}

fn seconds_since(earlier: Date) -> f64 {
    (clock::now() - earlier).num_milliseconds() as f64 / 1000.0
}

fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

async fn lease_once(req: &LeaseRequest, log: Log<'_>) -> Result<LeaseResult, AttemptError> {
    let started = clock::now();
    // A specific simulator brings its own runtime and device type.
    let wanted = match &req.udid {
        Some(sel) => Some(simctl::device(sel).await?),
        None => None,
    };
    let (runtime, device_type) = match &wanted {
        Some(d) => (d.runtime_identifier.clone(), d.device_type_identifier.clone().unwrap_or_default()),
        None => resolve_target(req.runtime.as_deref(), req.device_type.as_deref()).await?,
    };
    let me = process::current();
    let owner_process = req.owner_pid.and_then(process::of).or_else(process::owner_ancestor);
    let owner = req
        .owner
        .clone()
        .or_else(|| owner_process.as_ref().map(|p| format!("{}[{}]", p.name, p.pid)))
        .unwrap_or_else(|| format!("pid {}", me.pid));
    let set = current_set();
    let mut ticket = LeaseTicket::new(new_uuid(), me.clone(), owner.clone(), started, Some(set.clone()));
    ticket.runtime = Some(runtime.clone());
    ticket.device_type = Some(device_type.clone());
    ticket.udid = wanted.as_ref().map(|d| d.udid.clone());
    ticket.environment = req.environment.clone();
    store::with_lock(|state| {
        store::reap(state);
        state.queue.push(ticket.clone());
    })?;
    // Leaves the queue however this call ends, a dropped future included.
    let _dequeue = Dequeue(ticket.id.clone());
    let want_udid = wanted.as_ref().map(|d| d.udid.clone());

    let mut last_wait = String::new();
    let mut last_progress: Option<Date> = None;
    let mut last_reclaim: Option<Date> = None;
    let mut reclaimed: Vec<String> = Vec::new();
    let mut waited_for_memory = false;
    let echo = wait_log();
    let say = |line: &str| {
        log(line);
        if let Some(echo) = &echo {
            echo(line);
        }
    };
    loop {
        let devices = simctl::list_devices().await?;
        let memory = memory();
        let target = Target {
            ticket: &ticket.id,
            set: &set,
            runtime: &runtime,
            device_type: &device_type,
            udid: want_udid.as_deref(),
            owner: &owner,
            owner_process: &owner_process,
            me: &me,
        };
        let step = store::with_lock(|state| decide(state, &devices, &memory, req, &target))?;
        match step {
            Step::Wait { reason, detail, position } => {
                let waited = seconds_since(started);
                let wait = wait_limit(&reason, req);
                // Free memory before waiting on it, and again now and then.
                let mut freed_now = Vec::new();
                if reason == "memory" && last_reclaim.is_none_or(|t| seconds_since(t) >= RECLAIM_EVERY) {
                    last_reclaim = Some(clock::now());
                    freed_now = crate::reclaim::run(&req.policy, &memory, log).await;
                    reclaimed.extend(freed_now.iter().cloned());
                }
                let waiting = store::with_lock(|state| {
                    if let Some(t) = state.queue.iter_mut().find(|t| t.id == ticket.id) {
                        t.waiting_for = Some(reason.clone());
                        t.detail = Some(detail.clone());
                    }
                    state.queue.iter().filter(|t| t.device_set.as_deref().unwrap_or("") == set).count()
                })?;
                let notice = crate::notice::refresh(&memory, &freed_now);
                if !freed_now.is_empty() {
                    // Look again at once: what was freed may be enough.
                    continue;
                }
                if waited >= wait {
                    let mut r = refusal(&reason, &detail, waited, position, &memory, req).await;
                    r.reclaimed = reclaimed;
                    if reason == "memory" {
                        crate::notice::notify(
                            "No simulator: Mac memory stayed low",
                            &format!("{owner} gave up after {}. {}", duration(waited), r.sentence()),
                            true,
                        )
                        .await;
                    }
                    return Err(AttemptError::Lease(LeaseError::Refused(Box::new(r))));
                }
                if reason == "memory" && !waited_for_memory {
                    waited_for_memory = true;
                    if let Some(n) = &notice {
                        crate::notice::notify(&n.title, &n.detail, false).await;
                    }
                }
                // Say why and for how long at once, then about every 20 s.
                let limit = duration(wait);
                // A new reason gets the full sentence; the details (MB free, time
                // left on a lease) change every second and go in the progress line.
                if reason != last_wait {
                    say(&wait_sentence(&reason, &detail, &memory, &req.policy, position, waiting, &reclaimed, wait));
                    last_wait = reason.clone();
                    last_progress = Some(clock::now());
                } else if last_progress.is_none_or(|t| seconds_since(t) >= PROGRESS_EVERY) {
                    let tail = if reason == "memory" { String::new() } else { format!("; {detail}") };
                    let place =
                        if waiting > 1 { format!(", place {} of {waiting}", position + 1) } else { String::new() };
                    say(&format!(
                        "Still waiting: {} s of {limit}{place}. Memory pressure {}, {} MB free{tail}.",
                        waited as i64, memory.pressure, memory.available_mb
                    ));
                    last_progress = Some(clock::now());
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Step::Reclaim(udid) => {
                let name = names_of(std::iter::once(udid.as_str())).await.remove(&udid).unwrap_or(udid.clone());
                say(&format!("Freeing memory: shutting down idle simulator {name}…"));
                let _ = simctl::shutdown_and_wait(&udid).await;
                store::with_lock(|state| {
                    if let Some(d) = state.pool.get_mut(&udid) {
                        d.draining = false;
                    }
                })?;
                let line = format!("shut down idle simulator {name}");
                crate::notice::refresh(&memory, std::slice::from_ref(&line));
                reclaimed.push(line);
            }
            Step::Use(udid, source, matched) => {
                let owner_pid = owner_process.as_ref().map(|p| p.pid);
                let mut result =
                    prepare(&udid, source, req, &owner, owner_pid, started, &set, &runtime, &device_type, log).await?;
                result.environment_matched = matched;
                result.reclaimed = reclaimed;
                finished_waiting(&result, waited_for_memory).await;
                return Ok(result);
            }
            Step::Create(placeholder) => {
                let created = create(&placeholder, &set, &runtime, &device_type, req.environment.as_deref(), log).await;
                let (udid, cloned) = match created {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = store::with_lock(|state| {
                            state.leases.remove(&placeholder);
                        });
                        return Err(e.into());
                    }
                };
                let owner_pid = owner_process.as_ref().map(|p| p.pid);
                let mut result =
                    prepare(&udid, Source::Created, req, &owner, owner_pid, started, &set, &runtime, &device_type, log)
                        .await?;
                result.cloned = cloned;
                result.reclaimed = reclaimed;
                if !cloned {
                    templates::schedule_build(&runtime, &device_type, &req.policy, log);
                }
                finished_waiting(&result, waited_for_memory).await;
                return Ok(result);
            }
        }
    }
}

/// After a long wait for memory, says the simulator is ready.
async fn finished_waiting(r: &LeaseResult, waited_for_memory: bool) {
    if waited_for_memory && r.waited_seconds >= NOTIFY_AFTER {
        crate::notice::notify(
            "Simulator ready",
            &format!("{} got {} after waiting {} for memory.", r.owner, r.name, duration(r.waited_seconds)),
            false,
        )
        .await;
    }
}

/// What one request asks for, for [`decide`].
struct Target<'a> {
    ticket: &'a str,
    set: &'a str,
    runtime: &'a str,
    device_type: &'a str,
    udid: Option<&'a str>,
    owner: &'a str,
    owner_process: &'a Option<ProcessRef>,
    me: &'a ProcessRef,
}

/// Removes this call's queue ticket when dropped, and updates the notice.
struct Dequeue(String);

impl Drop for Dequeue {
    fn drop(&mut self) {
        let id = self.0.clone();
        let _ = store::with_lock(|state| state.queue.retain(|t| t.id != id));
        crate::notice::refresh(&memory(), &[]);
    }
}

/// Creates the pool simulator for a claimed placeholder and moves the
/// claim to it.
async fn create(
    placeholder: &str,
    set: &str,
    runtime: &str,
    device_type: &str,
    environment: Option<&str>,
    log: Log<'_>,
) -> Result<(String, bool), FiosError> {
    let short: String = new_uuid().chars().take(8).collect::<String>().to_lowercase();
    let name = format!("{POOL_PREFIX}{short}");
    let (udid, cloned) = templates::make_device(&name, runtime, device_type, log).await?;
    store::with_lock(|state| {
        state.pool.insert(
            udid.clone(),
            PoolDevice {
                udid: udid.clone(),
                name: name.clone(),
                device_set: set.to_string(),
                runtime: runtime.to_string(),
                device_type: device_type.to_string(),
                created_at: clock::now(),
                adopted: false,
                draining: false,
                idle_since: None,
                environment: environment.map(str::to_string),
            },
        );
        if let Some(mut lease) = state.leases.remove(placeholder) {
            lease.udid = udid.clone();
            state.leases.insert(udid.clone(), lease);
        }
    })?;
    Ok((udid, cloned))
}

/// The decision of one pass, under the lock.
fn decide(
    state: &mut LeaseState,
    devices: &[SimDevice],
    memory: &MemoryStatus,
    req: &LeaseRequest,
    t: &Target<'_>,
) -> Step {
    let (set, runtime, device_type) = (t.set, t.runtime, t.device_type);
    store::reap(state);
    let mut by_udid: BTreeMap<&str, &SimDevice> = BTreeMap::new();
    for d in devices {
        by_udid.entry(d.udid.as_str()).or_insert(d);
    }
    // Forget pool simulators of this set that someone deleted.
    let gone: Vec<String> = state
        .pool
        .iter()
        .filter(|(udid, d)| {
            d.device_set == set && !by_udid.contains_key(udid.as_str()) && !state.leases.contains_key(*udid)
        })
        .map(|(udid, _)| udid.clone())
        .collect();
    for udid in gone {
        state.pool.remove(&udid);
    }
    let same_set: Vec<&LeaseTicket> =
        state.queue.iter().filter(|q| q.device_set.as_deref().unwrap_or("") == set).collect();
    let position = same_set.iter().position(|q| q.id == t.ticket).unwrap_or(0) as i64;
    // Earlier waiters of this set; a freed simulator goes to the first one
    // it suits.
    let ahead: Vec<LeaseTicket> = same_set.iter().take(position as usize).map(|q| (*q).clone()).collect();
    let environment = req.environment.clone();
    let claim = |state: &mut LeaseState, udid: &str| {
        let now = clock::now();
        state.leases.insert(
            udid.to_string(),
            Lease {
                udid: udid.to_string(),
                owner: t.owner.to_string(),
                owner_process: t.owner_process.clone(),
                preparer: t.me.clone(),
                device_set: set.to_string(),
                leased_at: now,
                expires_at: now + chrono::Duration::milliseconds((req.ttl * 1000.0) as i64),
                profile_name: req.profile.name.clone(),
                status: LeaseStatus::Preparing,
            },
        );
        if let Some(env) = &environment
            && let Some(d) = state.pool.get_mut(udid)
        {
            d.environment = Some(env.clone());
        }
        state.queue.retain(|q| q.id != t.ticket);
    };
    let matched = |d: &PoolDevice| environment.is_some() && d.environment == environment;
    let pending = state.leases.values().filter(|l| l.status == LeaseStatus::Preparing).count() as i64;
    // Free memory held by an idle simulator of another kind.
    let idle_other = |state: &LeaseState, not: Option<&str>| {
        state
            .pool
            .values()
            .filter(|d| {
                d.device_set == set
                    && Some(d.udid.as_str()) != not
                    && !d.draining
                    && !state.leases.contains_key(&d.udid)
                    && by_udid.get(d.udid.as_str()).is_some_and(|s| s.is_booted())
            })
            .min_by_key(|d| trim::free_since(d))
            .map(|d| d.udid.clone())
    };

    // MARK: a specific simulator
    if let Some(want) = t.udid {
        let Some(dev) = by_udid.get(want).copied() else {
            return Step::Wait {
                reason: "held".into(),
                detail: format!("{want} is not in this device set right now"),
                position,
            };
        };
        if let Some(l) = state.leases.get(want) {
            let left = ((l.expires_at - clock::now()).num_seconds()).max(0);
            return Step::Wait {
                reason: "held".into(),
                detail: format!(
                    "{} is held by {}, whose lease ends in {} at the latest",
                    dev.name,
                    l.owner,
                    duration(left as f64)
                ),
                position,
            };
        }
        if ahead.iter().any(|q| q.udid.as_deref() == Some(want)) {
            return Step::Wait {
                reason: "held".into(),
                detail: format!("another request asked for {} first", dev.name),
                position,
            };
        }
        if state.pool.get(want).is_some_and(|d| d.draining) {
            return Step::Wait { reason: "held".into(), detail: format!("{} is shutting down", dev.name), position };
        }
        if !state.pool.contains_key(want) {
            // Leasing one fast-ios did not create: adopted, never deleted.
            state.pool.insert(
                want.to_string(),
                PoolDevice {
                    udid: want.to_string(),
                    name: dev.name.clone(),
                    device_set: set.to_string(),
                    runtime: runtime.to_string(),
                    device_type: device_type.to_string(),
                    created_at: clock::now(),
                    adopted: true,
                    draining: false,
                    idle_since: None,
                    environment: None,
                },
            );
        }
        let was = state.pool.get(want).is_some_and(&matched);
        if dev.is_booted() {
            claim(state, want);
            return Step::Use(want.to_string(), Source::ReusedBooted, was);
        }
        // Stopped: starting it needs memory like any boot.
        let idle = idle_other(state, Some(want));
        match admission(0, pending, memory, &req.policy, idle.as_deref()) {
            Admission::Go => {
                claim(state, want);
                return Step::Use(want.to_string(), Source::BootedShutdown, was);
            }
            Admission::Reclaim(udid) => {
                if let Some(d) = state.pool.get_mut(&udid) {
                    d.draining = true;
                }
                return Step::Reclaim(udid);
            }
            Admission::Wait { reason, detail } => return Step::Wait { reason, detail, position },
        }
    }

    // MARK: any simulator of the kind
    let mut free: Vec<PoolDevice> = state
        .pool
        .values()
        .filter(|d| {
            d.device_set == set
                && d.runtime == runtime
                && d.device_type == device_type
                && !d.draining
                && !state.leases.contains_key(&d.udid)
                && by_udid.get(d.udid.as_str()).is_some_and(|s| s.is_available)
        })
        .cloned()
        .collect();
    // Signed in to the requested environment first, then none recorded,
    // then another environment; oldest first within each.
    let rank = |d: &PoolDevice| -> u8 {
        match (&environment, &d.environment) {
            (Some(want), Some(has)) if want == has => 0,
            (_, None) => 1,
            _ => 2,
        }
    };
    free.sort_by_key(|d| (rank(d), d.created_at));
    // A released simulator goes to the first earlier waiter it suits.
    let suits = |q: &LeaseTicket, d: &PoolDevice| {
        q.udid.is_none()
            && q.runtime.as_deref() == Some(runtime)
            && q.device_type.as_deref() == Some(device_type)
            && (q.environment.is_none() || q.environment == d.environment || environment.is_none())
    };
    let mine = |d: &PoolDevice| !ahead.iter().any(|q| suits(q, d));

    // A free booted simulator costs no new memory: take it even when others
    // are queued for a boot, unless an earlier waiter wants this kind.
    let booted_free: Vec<&PoolDevice> =
        free.iter().filter(|d| by_udid.get(d.udid.as_str()).is_some_and(|s| s.is_booted())).collect();
    if let Some(d) = booted_free.iter().find(|d| mine(d)) {
        let was = matched(d);
        claim(state, &d.udid);
        return Step::Use(d.udid.clone(), Source::ReusedBooted, was);
    }
    if !booted_free.is_empty() {
        return Step::Wait {
            reason: "queue".into(),
            detail: "an earlier request is taking the simulator that was just released".into(),
            position,
        };
    }
    let idle = idle_other(state, None);
    match admission(position, pending, memory, &req.policy, idle.as_deref()) {
        Admission::Go => {}
        Admission::Reclaim(udid) => {
            if let Some(d) = state.pool.get_mut(&udid) {
                d.draining = true;
            }
            return Step::Reclaim(udid);
        }
        Admission::Wait { reason, detail } => return Step::Wait { reason, detail, position },
    }
    if let Some(d) = free.iter().find(|d| by_udid.get(d.udid.as_str()).is_some_and(|s| s.state == "Shutdown")) {
        let was = matched(d);
        claim(state, &d.udid);
        return Step::Use(d.udid.clone(), Source::BootedShutdown, was);
    }
    if req.allow_existing
        && let Some(d) = devices.iter().find(|d| {
            d.state == "Shutdown"
                && d.is_available
                && d.runtime_identifier == runtime
                && d.device_type_identifier.as_deref() == Some(device_type)
                && !state.pool.contains_key(&d.udid)
                && !state.leases.contains_key(&d.udid)
        })
    {
        state.pool.insert(
            d.udid.clone(),
            PoolDevice {
                udid: d.udid.clone(),
                name: d.name.clone(),
                device_set: set.to_string(),
                runtime: runtime.to_string(),
                device_type: device_type.to_string(),
                created_at: clock::now(),
                adopted: true,
                draining: false,
                idle_since: None,
                environment: None,
            },
        );
        claim(state, &d.udid);
        return Step::Use(d.udid.clone(), Source::BootedShutdown, false);
    }
    let placeholder = format!("pending-{}", new_uuid());
    claim(state, &placeholder);
    Step::Create(placeholder)
}

/// True when the pool simulator existed before fast-ios (`--allow-existing`),
/// or is not in the pool at all.
pub fn is_adopted(udid: &str) -> bool {
    store::with_lock(|state| state.pool.get(udid).map(|d| d.adopted)).ok().flatten().unwrap_or(true)
}

/// Closes a pool simulator that folds and holds it upright: whoever had it
/// before may have left it open, or crashed. A new one is closed already,
/// and one fast-ios did not create is left as it is. Boxed for the
/// same reason as in [`prepare`].
fn close_foldable<'a>(udid: &'a str, name: &'a str, log: Log<'a>) -> fios_host::shell::BoxFuture<'a, ()> {
    Box::pin(async move {
        if is_adopted(udid) || simctl::device_set().is_some() {
            return;
        }
        if let Err(e) = fold::reset(udid).await {
            log(&format!("Could not close {name}, so it may still be open: {e}"));
        }
    })
}

#[allow(clippy::too_many_arguments)]
async fn prepare(
    udid: &str,
    source: Source,
    req: &LeaseRequest,
    owner: &str,
    owner_pid: Option<i32>,
    started: Date,
    set: &str,
    runtime: &str,
    device_type: &str,
    log: Log<'_>,
) -> Result<LeaseResult, AttemptError> {
    let prep_start = clock::now();
    // Boxed: the futures of a lease nest deeply, and this is the largest.
    let result = Box::pin(prepare_inner(
        udid,
        source,
        req,
        owner,
        owner_pid,
        started,
        prep_start,
        set,
        runtime,
        device_type,
        log,
    ))
    .await;
    if result.is_err() {
        let _ = store::with_lock(|state| {
            state.leases.remove(udid);
        });
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn prepare_inner(
    udid: &str,
    source: Source,
    req: &LeaseRequest,
    owner: &str,
    owner_pid: Option<i32>,
    started: Date,
    prep_start: Date,
    set: &str,
    runtime: &str,
    device_type: &str,
    log: Log<'_>,
) -> Result<LeaseResult, AttemptError> {
    let device = simctl::device(udid).await?;
    let timeout = sim_health::boot_timeout(&memory(), sim_health::default_base());
    if source == Source::ReusedBooted {
        log(&format!("Using {}, already running; making it light for this app…", device.name));
    } else {
        log(&format!(
            "Making {} light, then starting it (fast-ios replaces it if it hangs for {})…",
            device.name,
            duration(timeout)
        ));
    }
    let slimmed = simctl::with_boot_timeout(Some(timeout), slimmer::slim(&device, &req.profile, true, log)).await;
    match slimmed {
        Ok(_) => {}
        Err(FiosError::Boot(failure)) => {
            return Err(AttemptError::Boot(BootFailureContext::new(udid, is_adopted(udid), failure)));
        }
        // Booted, but launchd inside it did not answer the override check.
        Err(FiosError::CommandFailed { command, stderr, .. }) if command.contains("launchctl") => {
            let failure = BootFailure::NotResponding(stderr.trim().to_string());
            return Err(AttemptError::Boot(BootFailureContext::new(udid, is_adopted(udid), failure)));
        }
        Err(e) => return Err(e.into()),
    }
    if source != Source::Created && displays::is_foldable_type(device_type) {
        close_foldable(udid, &device.name, log).await;
    }
    let expires = clock::now() + chrono::Duration::milliseconds((req.ttl * 1000.0) as i64);
    store::with_lock(|state| {
        if let Some(l) = state.leases.get_mut(udid) {
            l.status = LeaseStatus::Ready;
            l.expires_at = expires;
        }
    })?;
    Ok(LeaseResult {
        status: "leased".into(),
        udid: udid.to_string(),
        name: device.name.clone(),
        device_set: if set.is_empty() { None } else { Some(set.to_string()) },
        runtime: runtime.to_string(),
        device_type: device_type.to_string(),
        profile: req.profile.name.clone(),
        light: !req.profile.disable_set().is_empty(),
        source,
        owner: owner.to_string(),
        owner_pid,
        expires_at: expires,
        waited_seconds: tenths((prep_start - started).num_milliseconds() as f64 / 1000.0),
        prepare_seconds: tenths(seconds_since(prep_start)),
        cloned: false,
        replaced: Vec::new(),
        environment: store::with_lock(|state| state.pool.get(udid).and_then(|d| d.environment.clone())).ok().flatten(),
        environment_matched: false,
        reclaimed: Vec::new(),
    })
}

/// Ends a lease. The simulator stays booted for the next lease unless
/// `shutdown` is set or the trim decides otherwise. True when there was a
/// lease.
pub async fn release(udid: &str, shutdown: bool, log: Log<'_>) -> Result<bool, FiosError> {
    let had = store::with_lock(|state| {
        store::reap(state);
        let had = state.leases.remove(udid).is_some();
        if had && let Some(d) = state.pool.get_mut(udid) {
            d.idle_since = Some(clock::now());
        }
        had
    })?;
    if shutdown && store::with_lock(|state| state.pool.contains_key(udid))? {
        store::with_lock(|state| {
            if let Some(d) = state.pool.get_mut(udid) {
                d.draining = true;
            }
        })?;
        let _ = simctl::shutdown_and_wait(udid).await;
        store::with_lock(|state| {
            if let Some(d) = state.pool.get_mut(udid) {
                d.draining = false;
            }
        })?;
    }
    trim_idle(log).await;
    Ok(had)
}

tokio::task_local! {
    static WARM_SIZE: i64;
}

/// Runs `fut` with [`warm_size`] fixed at `size` (what bench's app scenario
/// does with `FASTIOS_MAX_IDLE=1`).
pub async fn with_warm_size<F: Future>(size: i64, fut: F) -> F::Output {
    WARM_SIZE.scope(size, fut).await
}

/// The warm size: `FASTIOS_MAX_IDLE`, else `fast-ios pool --size`, else 1.
pub fn warm_size() -> i64 {
    if let Ok(n) = WARM_SIZE.try_with(|n| *n) {
        return n;
    }
    std::env::var("FASTIOS_MAX_IDLE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| crate::pool::PoolConfig::load().size)
}

/// Shuts down free pool simulators that are not worth their memory
/// ([`trim`]): all of them while memory is short, any free longer than the
/// idle limit, and the oldest beyond the warm size. Never one that is
/// leased or that fast-ios did not create. Returns what it shut down. Auto
/// mode calls this on its timer.
pub async fn trim_idle(log: Log<'_>) -> Vec<Decision> {
    trim_idle_with(&AdmissionPolicy::default(), None, log).await
}

/// [`trim_idle`] with an explicit policy and memory reading.
pub async fn trim_idle_with(policy: &AdmissionPolicy, memory: Option<MemoryStatus>, log: Log<'_>) -> Vec<Decision> {
    let Ok(devices) = simctl::list_devices().await else { return Vec::new() };
    let booted: BTreeSet<String> = devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
    let set = current_set();
    let mem = memory.unwrap_or_else(crate::memory);
    let size = warm_size();
    let limit = trim::idle_limit();
    let to_stop = store::with_lock(|state| {
        store::reap(state);
        let pool: Vec<PoolDevice> = state.pool.values().cloned().collect();
        let leased: BTreeSet<String> = state.leases.keys().cloned().collect();
        let mut d = trim::decide(&pool, &leased, &booted, &set, &mem, policy, size, limit, clock::now());
        // Keep a free simulator that a waiting request can take: shutting
        // it down would make that request boot one again.
        d.retain(|x| {
            let Some(p) = state.pool.get(&x.udid) else { return true };
            !state.queue.iter().any(|q| {
                q.device_set.as_deref().unwrap_or("") == p.device_set
                    && (q.udid.as_deref() == Some(p.udid.as_str())
                        || (q.udid.is_none()
                            && q.runtime.as_deref() == Some(p.runtime.as_str())
                            && q.device_type.as_deref() == Some(p.device_type.as_str())))
            })
        });
        for x in &d {
            if let Some(p) = state.pool.get_mut(&x.udid) {
                p.draining = true;
            }
        }
        d
    })
    .unwrap_or_default();
    let names: BTreeMap<&str, &str> = devices.iter().map(|d| (d.udid.as_str(), d.name.as_str())).rev().collect();
    for x in &to_stop {
        let why = match x.reason {
            Reason::Memory => format!("memory is short ({}, {} MB free)", mem.pressure, mem.available_mb),
            Reason::Idle => format!("nobody used it for {} min", (limit / 60.0) as i64),
            Reason::OverSize => format!("more than {size} were kept warm"),
        };
        let name = names.get(x.udid.as_str()).copied().unwrap_or(x.udid.as_str());
        log(&format!("Shutting down free pool simulator {name}: {why}."));
        let _ = simctl::shutdown_and_wait(&x.udid).await;
        let _ = store::with_lock(|state| {
            if let Some(p) = state.pool.get_mut(&x.udid) {
                p.draining = false;
            }
        });
    }
    to_stop
}

/// One lease, as `leases` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct ListingRow {
    pub udid: String,
    pub name: Option<String>,
    pub owner: String,
    pub owner_pid: Option<i32>,
    pub owner_alive: Option<bool>,
    pub status: String,
    pub profile: String,
    pub leased_at: Date,
    pub expires_at: Date,
    pub remaining_seconds: i64,
}

/// Everything `leases` shows.
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseListing {
    pub leases: Vec<ListingRow>,
    /// Every pool simulator, oldest first.
    pub pool: Vec<PoolDevice>,
    pub queue: Vec<LeaseTicket>,
    /// Leases this call freed (TTL passed or owner exited).
    pub released: Vec<String>,
    pub memory: MemoryStatus,
    /// Free pool simulators this call shut down, and why.
    pub shut_down: Vec<Decision>,
    /// One line per pool simulator of this set.
    pub pool_status: Vec<String>,
}

/// The leases, the pool and the queue. Listing also frees leases whose
/// holder is gone and stops free pool simulators not worth their memory.
pub async fn list() -> Result<LeaseListing, FiosError> {
    let stopped = trim_idle(&|_| {}).await;
    let listed = simctl::list_devices().await.ok();
    let devices = listed.clone().unwrap_or_default();
    let names: BTreeMap<String, String> = devices.iter().rev().map(|d| (d.udid.clone(), d.name.clone())).collect();
    let set = current_set();
    let (state, released) = store::with_lock(|state| {
        let released = store::reap(state);
        if listed.is_some() {
            let gone: Vec<String> = state
                .pool
                .iter()
                .filter(|(udid, d)| {
                    d.device_set == set && !names.contains_key(*udid) && !state.leases.contains_key(*udid)
                })
                .map(|(udid, _)| udid.clone())
                .collect();
            for udid in gone {
                state.pool.remove(&udid);
            }
        }
        (state.clone(), released)
    })?;
    let now = clock::now();
    let mut leases: Vec<&Lease> = state.leases.values().collect();
    leases.sort_by_key(|l| l.leased_at);
    let rows = leases
        .into_iter()
        .map(|l| ListingRow {
            udid: l.udid.clone(),
            name: names.get(&l.udid).cloned(),
            owner: l.owner.clone(),
            owner_pid: l.owner_process.as_ref().map(|p| p.pid),
            owner_alive: l.owner_process.as_ref().map(process::is_alive),
            status: match l.status {
                LeaseStatus::Preparing => "preparing".into(),
                LeaseStatus::Ready => "ready".into(),
            },
            profile: l.profile_name.clone(),
            leased_at: l.leased_at,
            expires_at: l.expires_at,
            remaining_seconds: ((l.expires_at - now).num_milliseconds() / 1000).max(0),
        })
        .collect();
    let memory = crate::memory();
    let booted: BTreeSet<String> = devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
    let mut pool: Vec<PoolDevice> = state.pool.values().cloned().collect();
    pool.sort_by_key(|d| d.created_at);
    let leased: BTreeSet<String> = state.leases.keys().cloned().collect();
    let pool_status = trim::describe(
        &pool,
        &leased,
        &booted,
        &set,
        &memory,
        &AdmissionPolicy::default(),
        warm_size(),
        trim::idle_limit(),
        now,
    );
    Ok(LeaseListing {
        leases: rows,
        pool,
        queue: state.queue.clone(),
        released: released.into_iter().map(|l| l.udid).collect(),
        memory,
        shut_down: stopped,
        pool_status,
    })
}

// MARK: - Runtime and device type

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Runtimes {
    runtimes: Vec<Runtime>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Runtime {
    identifier: String,
    name: String,
    version: String,
    platform: Option<String>,
    is_available: bool,
    supported_device_types: Option<Vec<DeviceType>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceType {
    identifier: String,
    name: String,
    product_family: Option<String>,
}

/// Compares like Foundation's `.numeric` option: runs of digits compare as
/// numbers ("iPhone 18 Pro" after "iPhone 9 Pro", "27.0" after "26.5").
pub fn numeric_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let x = std::str::from_utf8(&a[si..i]).unwrap_or("0").trim_start_matches('0');
            let y = std::str::from_utf8(&b[sj..j]).unwrap_or("0").trim_start_matches('0');
            let ord = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = a[i].cmp(&b[j]);
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

fn max_by_numeric<'a, T>(items: impl Iterator<Item = &'a T>, key: impl Fn(&T) -> &str) -> Option<&'a T> {
    let mut best: Option<&T> = None;
    for item in items {
        // Like Swift's max(by:): a later equal element wins.
        if best.is_none_or(|b| numeric_cmp(key(b), key(item)) != std::cmp::Ordering::Greater) {
            best = Some(item);
        }
    }
    best
}

/// The runtime and device type identifiers for a request. `runtime`: an
/// identifier, a name ("iOS 27.0") or a version ("27.0"); None picks the
/// newest iOS runtime that offers an iPhone Pro. `device_type`: an
/// identifier or name; None picks the highest-numbered iPhone Pro.
pub async fn resolve_target(runtime: Option<&str>, device_type: Option<&str>) -> Result<(String, String), FiosError> {
    let out = simctl::simctl(["list", "runtimes", "-j"]).await?;
    pick_target(&out.stdout, runtime, device_type)
}

/// [`resolve_target`] on `simctl list runtimes -j` output.
pub fn pick_target(
    json: &[u8],
    runtime: Option<&str>,
    device_type: Option<&str>,
) -> Result<(String, String), FiosError> {
    let list: Runtimes = serde_json::from_slice(json)?;
    let ios: Vec<&Runtime> =
        list.runtimes.iter().filter(|r| r.is_available && r.platform.as_deref().unwrap_or("iOS") == "iOS").collect();
    let has_pro = |r: &Runtime| {
        r.supported_device_types
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|t| t.product_family.as_deref() == Some("iPhone") && t.name.ends_with(" Pro"))
    };
    let rt: Option<&Runtime> = match runtime {
        Some(want) => ios.iter().copied().find(|r| r.identifier == want || r.name == want || r.version == want),
        None => {
            // Newest runtime that offers an iPhone Pro; a runtime with only an
            // unusual device type (a beta's single model) is a poor default.
            max_by_numeric(ios.iter().copied().filter(|r| has_pro(r)), |r| &r.version)
                .or_else(|| max_by_numeric(ios.iter().copied(), |r| &r.version))
        }
    };
    let Some(rt) = rt else {
        return Err(FiosError::simulator(format!(
            "No available iOS runtime matches {}.",
            runtime.unwrap_or("(newest)")
        )));
    };
    let types = rt.supported_device_types.as_deref().unwrap_or_default();
    let dt: Option<&DeviceType> = match device_type {
        Some(want) => types.iter().find(|t| t.identifier == want || t.name == want),
        None => {
            // The highest-numbered iPhone Pro; simctl's list order is not a promise.
            let iphone = |t: &&DeviceType| t.product_family.as_deref() == Some("iPhone");
            max_by_numeric(types.iter().filter(iphone).filter(|t| t.name.ends_with(" Pro")), |t| &t.name)
                .or_else(|| max_by_numeric(types.iter().filter(iphone), |t| &t.name))
        }
    };
    let Some(dt) = dt else {
        return Err(FiosError::simulator(format!(
            "{} has no device type {}.",
            rt.name,
            device_type.unwrap_or("iPhone")
        )));
    };
    Ok((rt.identifier.clone(), dt.identifier.clone()))
}
