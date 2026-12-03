//! Follows a booted simulator's log, sees the app fail to reach a service
//! fast-ios turned off, turns that service on without a reboot, and saves
//! it to the app's profile.
//!
//! Proved on iOS 27.0 (15 Nov 2026) for photos (assetsd) and contacts
//! (contactsd): the app's own process logs the failed call with the Mach
//! service name, and `launchctl enable` + `bootstrap` makes the next call
//! work. Only the app's process is watched. Push is requested through
//! SpringBoard, which logged the failure once in three runs and also calls
//! apsd on its own timer, so push is left to the profile (`aps-environment`
//! keeps apsd, even with --strict). That every service fails this visibly
//! is not proved.
//!
//! Log lines are parsed straight from the raw bytes of `log stream` with
//! `memchr`: no regex engine, no allocation for the lines that report no
//! failure (nearly all of them).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fios_core::model::{LearnedService, SimDevice};
use fios_core::{Date, FiosError, SCHEMA_VERSION, never_disable};
use fios_host::shell;
use fios_sim::service_map::ServiceMap;
use fios_sim::{disabled_store, simctl, state_store};
use memchr::memmem;
use serde::Serialize;
use tokio::sync::{Mutex, mpsc};

use crate::heal_store::{self, HealEvent};

/// How one heal run behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealOptions {
    /// Stop after this long; None runs until the future is dropped.
    pub duration: Option<Duration>,
    /// After a repair attempt, ignore the same service for this long.
    pub cooldown: Duration,
    /// Most services one heal run may turn on.
    pub max_repairs: usize,
}

impl Default for HealOptions {
    fn default() -> Self {
        Self { duration: None, cooldown: Duration::from_secs(30), max_repairs: 10 }
    }
}

/// A failure a log line reports.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Failure {
    pub process: String,
    pub mach_service: String,
    /// The log line, cut to 400 characters.
    pub line: String,
}

/// Where a log stream is sent while it runs.
pub type Emit<'a> = &'a (dyn Fn(HealEvent) + Send + Sync);

// MARK: - Parsing

fn is_service_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\x0b' | b'\x0c' | b'\r' | b'\n')
}

/// The run of service-name bytes at the start of `s` (empty if none).
fn service_run(s: &[u8]) -> &[u8] {
    let end = s.iter().position(|b| !is_service_byte(*b)).unwrap_or(s.len());
    &s[..end]
}

/// `2026-11-15 18:40:12.483 E  Probe[5695:10f90d9] [subsystem:category] message`
/// -> (process, message). The same shape as the Swift pattern
/// `^\S+ \S+\s+\S+\s+([^\[\s]+)\[\d+:[0-9a-fx]+\] (.*)$`.
pub fn compact_line(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut i = 0;
    let n = line.len();
    let non_space = |i: &mut usize| {
        let start = *i;
        while *i < n && !is_space(line[*i]) {
            *i += 1;
        }
        *i > start
    };
    let spaces = |i: &mut usize| {
        let start = *i;
        while *i < n && is_space(line[*i]) {
            *i += 1;
        }
        *i > start
    };
    // Date, one space, time.
    if !non_space(&mut i) || i >= n || line[i] != b' ' {
        return None;
    }
    i += 1;
    if !non_space(&mut i) || !spaces(&mut i) {
        return None;
    }
    // Level.
    if !non_space(&mut i) || !spaces(&mut i) {
        return None;
    }
    // Process, up to `[`.
    let start = i;
    while i < n && line[i] != b'[' && !is_space(line[i]) {
        i += 1;
    }
    if i == start || i >= n || line[i] != b'[' {
        return None;
    }
    let process = &line[start..i];
    i += 1;
    // pid
    let pid = i;
    while i < n && line[i].is_ascii_digit() {
        i += 1;
    }
    if i == pid || i >= n || line[i] != b':' {
        return None;
    }
    i += 1;
    // thread id
    let tid = i;
    while i < n && matches!(line[i], b'0'..=b'9' | b'a'..=b'f' | b'x') {
        i += 1;
    }
    if i == tid || i >= n || line[i] != b']' {
        return None;
    }
    i += 1;
    if i >= n || line[i] != b' ' {
        return None;
    }
    let message = &line[i + 1..];
    if message.contains(&b'\n') {
        return None;
    }
    Some((process, message))
}

/// The Mach service a message names, from the failure lines seen in the
/// feasibility test, tried in this order:
///   NSCocoaErrorDomain Code=4099 "The connection to service named com.apple.photos.service …"
///   Service connection to com.apple.contactsd was invalidated
///   Connection Invalid for service com.apple.apsd (SpringBoard)
pub fn failed_service(message: &[u8]) -> Option<&[u8]> {
    // service named <name>
    for at in memmem::find_iter(message, b"service named ") {
        let run = service_run(&message[at + 14..]);
        if !run.is_empty() {
            return Some(run);
        }
    }
    // [Cc]onnection to <name> was invalidated
    for at in memmem::find_iter(message, b"onnection to ") {
        if at == 0 || !matches!(message[at - 1], b'C' | b'c') {
            continue;
        }
        let rest = &message[at + 13..];
        let run = service_run(rest);
        if !run.is_empty() && rest[run.len()..].starts_with(b" was invalidated") {
            return Some(run);
        }
    }
    // Connection Invalid for service <name>
    for at in memmem::find_iter(message, b"Connection Invalid for service ") {
        let run = service_run(&message[at + 31..]);
        if !run.is_empty() {
            return Some(run);
        }
    }
    None
}

/// The failure a compact log line reports, if any, from one of `processes`
/// (None: any process).
pub fn failure_in(line: &[u8], processes: Option<&BTreeSet<String>>) -> Option<Failure> {
    let (process, message) = compact_line(line)?;
    let process = std::str::from_utf8(process).ok()?;
    if let Some(p) = processes
        && !p.contains(process)
    {
        return None;
    }
    let service = failed_service(message)?;
    let text = String::from_utf8_lossy(line);
    Some(Failure {
        process: process.to_string(),
        // Service bytes are ASCII.
        mach_service: String::from_utf8_lossy(service).into_owned(),
        line: text.chars().take(400).collect(),
    })
}

/// [`failure_in`] for a line already in a string.
pub fn failure(line: &str, processes: Option<&BTreeSet<String>>) -> Option<Failure> {
    failure_in(line.as_bytes(), processes)
}

/// Splits a byte stream into lines as chunks arrive.
#[derive(Debug, Default)]
pub struct LineSplitter {
    pending: Vec<u8>,
}

impl LineSplitter {
    /// Calls `each` with every complete line in `chunk` (without `\n` or a
    /// trailing `\r`), keeping the rest for the next chunk.
    pub fn push(&mut self, chunk: &[u8], mut each: impl FnMut(&[u8])) {
        let mut rest = chunk;
        while let Some(at) = memchr::memchr(b'\n', rest) {
            if self.pending.is_empty() {
                each(trim_cr(&rest[..at]));
            } else {
                self.pending.extend_from_slice(&rest[..at]);
                let line = std::mem::take(&mut self.pending);
                each(trim_cr(&line));
            }
            rest = &rest[at + 1..];
        }
        self.pending.extend_from_slice(rest);
    }

    /// The last line, when the stream ended without a newline.
    pub fn finish(&mut self) -> Option<Vec<u8>> {
        let line = std::mem::take(&mut self.pending);
        if line.is_empty() { None } else { Some(trim_cr(&line).to_vec()) }
    }
}

fn trim_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

// MARK: - Deciding

/// What heal does about one failure line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Turn this label on.
    Repair { label: String },
    /// Not ours to fix; emit an "ignored" event (first time only).
    Ignore { label: Option<String>, why: String },
    /// The run hit --max-repairs; emit "cap-reached" (once per label).
    CapReached { label: String, why: String },
    /// Nothing to emit: protected, cooling down, or already reported.
    Silent,
}

/// Maps the Mach service to a label, skips protected labels, applies the
/// cool-down and the cap, and reports each ignored case once. No I/O except
/// the `disabled` closure, so it is testable without a simulator.
#[derive(Debug, Clone)]
pub struct HealDecider {
    pub cooldown: Duration,
    pub max_repairs: usize,
    repairs: usize,
    last_attempt: HashMap<String, Date>,
    reported: BTreeSet<String>,
}

impl HealDecider {
    pub fn new(cooldown: Duration, max_repairs: usize) -> Self {
        Self { cooldown, max_repairs, repairs: 0, last_attempt: HashMap::new(), reported: BTreeSet::new() }
    }

    /// Services turned on so far.
    pub fn repairs(&self) -> usize {
        self.repairs
    }

    fn once(&mut self, key: String, d: Decision) -> Decision {
        if self.reported.insert(key) { d } else { Decision::Silent }
    }

    /// `disabled` is read only when a decision needs it.
    pub fn decide(
        &mut self,
        f: &Failure,
        map: &ServiceMap,
        disabled: impl FnOnce() -> BTreeSet<String>,
        now: Date,
    ) -> Decision {
        // Some clients log the short name ("assetsd") instead of the Mach service.
        let label = map.label(&f.mach_service).or_else(|| map.label(&format!("com.apple.{}", f.mach_service)));
        let Some(label) = label.map(str::to_string) else {
            let why = format!("{} is not a service fast-ios turns off", f.mach_service);
            return self.once(format!("{}|{why}", f.mach_service), Decision::Ignore { label: None, why });
        };
        if never_disable::is_protected(&label) {
            return Decision::Silent;
        }
        if let Some(last) = self.last_attempt.get(&label)
            && seconds_between(*last, now) < self.cooldown.as_secs_f64()
        {
            return Decision::Silent;
        }
        if !disabled().contains(&label) {
            let why = format!("{label} is not disabled, so the failure has another cause");
            return self.once(format!("{}|{why}", f.mach_service), Decision::Ignore { label: Some(label), why });
        }
        if self.repairs >= self.max_repairs {
            let why = format!("already turned on {} services in this run (--max-repairs)", self.repairs);
            return self.once(format!("cap|{label}"), Decision::CapReached { label, why });
        }
        self.last_attempt.insert(label.clone(), now);
        self.repairs += 1;
        Decision::Repair { label }
    }
}

fn seconds_between(from: Date, to: Date) -> f64 {
    (to - from).num_microseconds().map(|us| us as f64 / 1e6).unwrap_or(f64::MAX)
}

// MARK: - Following the log

/// Turns a process name into the bundle id a repair is learned for.
enum Resolver {
    /// One app: only its executable counts.
    App { executable: String, bundle_id: String },
    /// Every user app installed on the simulator.
    UserApps(UserApps),
}

impl Resolver {
    async fn resolve(&mut self, process: &str) -> Option<String> {
        match self {
            Self::App { executable, bundle_id } => (process == executable).then(|| bundle_id.clone()),
            Self::UserApps(apps) => apps.bundle_id(process).await,
        }
    }
}

/// The `log stream` predicate for [`run_for_user_apps`]: only failure lines.
pub const USER_APPS_PREDICATE: &str = "eventMessage CONTAINS \"service named\" OR eventMessage CONTAINS \"was invalidated\" OR eventMessage CONTAINS \"Connection Invalid\"";

/// One heal run on one simulator, fed log output by whoever follows the
/// log: [`run`] and [`run_for_user_apps`] spawn `log stream` themselves; the
/// daemon can feed lines from a stream it owns. Feed it with
/// [`HealSession::on_log_chunk`] (raw bytes) or [`HealSession::on_log_line`].
pub struct HealSession {
    device: SimDevice,
    subject: String,
    subject_process: Option<String>,
    predicate: String,
    options: HealOptions,
    map: ServiceMap,
    resolver: Resolver,
    decider: HealDecider,
    splitter: LineSplitter,
}

impl HealSession {
    /// Heals one app: only its executable's lines count.
    pub async fn for_app(
        device: &SimDevice,
        bundle_id: &str,
        executable: &str,
        options: &HealOptions,
    ) -> Result<Self, FiosError> {
        let resolver = Resolver::App { executable: executable.into(), bundle_id: bundle_id.into() };
        Self::new(device, bundle_id, Some(executable), format!("process == \"{executable}\""), resolver, options).await
    }

    /// Heals every user app installed on the simulator.
    pub async fn for_user_apps(device: &SimDevice, options: &HealOptions) -> Result<Self, FiosError> {
        let resolver = Resolver::UserApps(UserApps::new(&device.udid));
        Self::new(device, "user apps", None, USER_APPS_PREDICATE.into(), resolver, options).await
    }

    async fn new(
        device: &SimDevice,
        subject: &str,
        subject_process: Option<&str>,
        predicate: String,
        resolver: Resolver,
        options: &HealOptions,
    ) -> Result<Self, FiosError> {
        if !device.is_booted() {
            return Err(FiosError::simulator(format!(
                "{} is not running. Start it first, then run heal again.",
                device.name
            )));
        }
        let map = fios_sim::service_map::load(&device.runtime_identifier).await?;
        Ok(Self {
            device: device.clone(),
            subject: subject.into(),
            subject_process: subject_process.map(str::to_string),
            predicate,
            options: options.clone(),
            map,
            resolver,
            decider: HealDecider::new(options.cooldown, options.max_repairs),
            splitter: LineSplitter::default(),
        })
    }

    /// The simulator being healed.
    pub fn device(&self) -> &SimDevice {
        &self.device
    }

    /// The `log stream --predicate` that keeps only the lines that matter.
    pub fn predicate(&self) -> &str {
        &self.predicate
    }

    /// `simctl spawn <udid> log stream --style compact --level debug --predicate …`, unchecked.
    pub async fn log_command(&self) -> shell::Cmd {
        simctl::command([
            "spawn",
            &self.device.udid,
            "log",
            "stream",
            "--style",
            "compact",
            "--level",
            "debug",
            "--predicate",
            &self.predicate,
        ])
        .await
        .unchecked()
    }

    /// The "healing" event that opens the run.
    pub fn started(&self) -> HealEvent {
        let mut e = HealEvent::new("healing", &self.device.udid, &self.subject);
        e.process = self.subject_process.clone();
        e.why = Some(format!(
            "following the log of {}; cool-down {} s, at most {} repairs",
            self.subject_process.as_deref().unwrap_or("every installed app"),
            self.options.cooldown.as_secs(),
            self.options.max_repairs
        ));
        e
    }

    /// The "stopped" event that closes the run.
    pub fn stopped(&self) -> HealEvent {
        let mut e = HealEvent::new("stopped", &self.device.udid, &self.subject);
        e.why = Some(format!("turned on {} service(s)", self.decider.repairs()));
        e
    }

    /// Services turned on so far.
    pub fn repairs(&self) -> usize {
        self.decider.repairs()
    }

    /// Raw `log stream` output, in any chunks: each complete failure line is
    /// handled; the rest are dropped without allocating.
    pub async fn on_log_chunk(&mut self, chunk: &[u8], emit: Emit<'_>) {
        let mut failures: Vec<Failure> = Vec::new();
        self.splitter.push(chunk, |l| failures.extend(failure_in(l, None)));
        for f in failures {
            self.on_failure(&f, emit).await;
        }
    }

    /// The stream ended: a last line without a newline is handled.
    pub async fn on_log_end(&mut self, emit: Emit<'_>) {
        if let Some(f) = self.splitter.finish().and_then(|l| failure_in(&l, None)) {
            self.on_failure(&f, emit).await;
        }
    }

    /// One whole log line.
    pub async fn on_log_line(&mut self, line: &[u8], emit: Emit<'_>) {
        if let Some(f) = failure_in(line, None) {
            self.on_failure(&f, emit).await;
        }
    }

    /// One failure: decide, repair, learn, record, emit.
    pub async fn on_failure(&mut self, f: &Failure, emit: Emit<'_>) {
        handle(&self.device, f, &mut self.resolver, &self.map, &mut self.decider, emit).await;
    }

    /// Follows the simulator's log until it ends or `options.duration`
    /// passes, between the "healing" and "stopped" events.
    pub async fn follow(&mut self, emit: Emit<'_>) {
        emit(self.started());
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
        let process = shell::stream(self.log_command().await, tx);
        let duration = self.options.duration;
        let deadline = async {
            match duration {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(process, deadline);
        let mut process_done = false;
        loop {
            tokio::select! {
                biased;
                _ = &mut deadline => break,
                chunk = rx.recv() => match chunk {
                    Some(c) => self.on_log_chunk(&c, emit).await,
                    None => {
                        self.on_log_end(emit).await;
                        break;
                    }
                },
                r = &mut process, if !process_done => {
                    process_done = true;
                    if let Err(e) = r {
                        tracing::debug!("log stream for {} ended: {e}", self.device.udid);
                    }
                }
            }
        }
        emit(self.stopped());
    }
}

/// Heals one app: follows only its process.
pub async fn run(
    device: &SimDevice,
    bundle_id: &str,
    executable: &str,
    options: &HealOptions,
    emit: Emit<'_>,
) -> Result<(), FiosError> {
    HealSession::for_app(device, bundle_id, executable, options).await?.follow(emit).await;
    Ok(())
}

/// Heals every app the user installed on the simulator (what the helper
/// runs). The log is filtered to failure lines on the simulator side, and a
/// line counts only when its process is an installed user app; the service
/// is learned for that app's bundle id.
pub async fn run_for_user_apps(device: &SimDevice, options: &HealOptions, emit: Emit<'_>) -> Result<(), FiosError> {
    HealSession::for_user_apps(device, options).await?.follow(emit).await;
    Ok(())
}

/// One failure line: decide, repair, learn, record, emit.
async fn handle(
    device: &SimDevice,
    f: &Failure,
    resolver: &mut Resolver,
    map: &ServiceMap,
    decider: &mut HealDecider,
    emit: Emit<'_>,
) {
    let Some(bundle_id) = resolver.resolve(&f.process).await else { return };
    let detected = Instant::now();
    // launchd_sim rewrites the store on every enable and disable, so it is
    // current, and reading it costs no simctl spawn.
    let decision =
        decider.decide(f, map, || disabled_store::disabled_labels(&device.udid), fios_host::clock::now());
    let label = match decision {
        Decision::Silent => return,
        Decision::Ignore { label, why } => {
            let mut e = HealEvent::new("ignored", &device.udid, &bundle_id);
            e.label = label;
            e.mach_service = Some(f.mach_service.clone());
            e.process = Some(f.process.clone());
            e.why = Some(why);
            e.evidence = Some(f.line.clone());
            emit(e);
            return;
        }
        Decision::CapReached { label, why } => {
            let mut e = HealEvent::new("cap-reached", &device.udid, &bundle_id);
            e.label = Some(label);
            e.mach_service = Some(f.mach_service.clone());
            e.why = Some(why);
            emit(e);
            return;
        }
        Decision::Repair { label } => label,
    };
    let mut e = HealEvent::new("repaired", &device.udid, &bundle_id);
    e.label = Some(label.clone());
    e.mach_service = Some(f.mach_service.clone());
    e.process = Some(f.process.clone());
    e.evidence = Some(f.line.clone());
    e.why = Some(format!(
        "{} failed to reach {}, served by {label}, which fast-ios had turned off",
        f.process, f.mach_service
    ));
    let result = async {
        enable_live(&device.udid, &label, map.plist_for_label.get(&label).map(String::as_str)).await?;
        let ms = detected.elapsed().as_millis() as i64;
        heal_store::learn(
            LearnedService {
                label: label.clone(),
                mach_service: f.mach_service.clone(),
                evidence: f.line.clone(),
                learned_at: fios_host::clock::now(),
                udid: device.udid.clone(),
            },
            &bundle_id,
        )?;
        Ok::<_, FiosError>(ms)
    }
    .await;
    match result {
        Ok(ms) => {
            e.repair_ms = Some(ms);
            e.saved_to_profile = Some(true);
        }
        Err(err) => {
            e = HealEvent::new("repair-failed", &device.udid, &bundle_id);
            e.label = Some(label);
            e.mach_service = Some(f.mach_service.clone());
            e.process = Some(f.process.clone());
            e.evidence = Some(f.line.clone());
            e.why = Some(err.to_string());
        }
    }
    heal_store::record(&e);
    emit(e);
}

/// `launchctl enable` lifts the override (launchd_sim also writes it to the
/// store, so it holds across reboots); `bootstrap` loads the job now.
pub async fn enable_live(udid: &str, label: &str, plist: Option<&str>) -> Result<(), FiosError> {
    let target = format!("system/{label}");
    simctl::simctl(["spawn", udid, "launchctl", "enable", &target]).await?;
    if let Some(plist) = plist {
        // Fails harmlessly when launchd already loaded it on demand.
        let _ = simctl::simctl_unchecked(["spawn", udid, "launchctl", "bootstrap", "system", plist]).await;
    }
    let loaded = simctl::simctl_unchecked(["spawn", udid, "launchctl", "print", &target]).await?;
    if loaded.status != 0 {
        return Err(FiosError::simulator(format!("{label} is enabled but launchd did not load it.")));
    }
    Ok(())
}

/// The app's bundle id and executable name, from a .app path or an
/// installed bundle id.
pub async fn app_identity(app: &str, udid: &str) -> Result<(String, String), FiosError> {
    let path: PathBuf = if app.ends_with(".app") || app.contains('/') {
        fios_inspect::locate_app(app)?
    } else {
        let out = simctl::simctl(["get_app_container", udid, app, "app"]).await?;
        PathBuf::from(out.text().trim())
    };
    identity_of(&fios_host::paths::standardize(&path))
}

/// Bundle id and executable from `<app>/Info.plist`.
pub fn identity_of(app: &Path) -> Result<(String, String), FiosError> {
    let info = plist::Value::from_file(app.join("Info.plist")).ok();
    let dict = info.as_ref().and_then(plist::Value::as_dictionary);
    let Some(bundle_id) = dict.and_then(|d| d.get("CFBundleIdentifier")).and_then(plist::Value::as_string) else {
        return Err(FiosError::app(format!(
            "{} has no readable Info.plist with a bundle identifier.",
            app.display()
        )));
    };
    let executable = dict
        .and_then(|d| d.get("CFBundleExecutable"))
        .and_then(plist::Value::as_string)
        .map(str::to_string)
        .unwrap_or_else(|| app.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    Ok((bundle_id.to_string(), executable))
}

/// The installed user apps of one simulator, executable name -> bundle id,
/// from `simctl listapps`. Refreshed when an unknown process shows up, at
/// most every 10 s, so a newly installed app is picked up.
#[derive(Debug)]
pub struct UserApps {
    udid: String,
    by_executable: BTreeMap<String, String>,
    loaded_at: Option<Instant>,
}

impl UserApps {
    pub fn new(udid: &str) -> Self {
        Self { udid: udid.into(), by_executable: BTreeMap::new(), loaded_at: None }
    }

    pub async fn bundle_id(&mut self, executable: &str) -> Option<String> {
        if let Some(id) = self.by_executable.get(executable) {
            return Some(id.clone());
        }
        if self.loaded_at.is_some_and(|t| t.elapsed() <= Duration::from_secs(10)) {
            return None;
        }
        self.loaded_at = Some(Instant::now());
        let out = simctl::simctl(["listapps", &self.udid]).await.ok()?;
        self.by_executable = parse_user_apps(&out.stdout)?;
        self.by_executable.get(executable).cloned()
    }
}

/// `simctl listapps` (any plist format) -> executable -> bundle id, user apps only.
pub fn parse_user_apps(bytes: &[u8]) -> Option<BTreeMap<String, String>> {
    let value = plist::Value::from_reader(std::io::Cursor::new(bytes)).ok()?;
    let mut map = BTreeMap::new();
    for (id, info) in value.as_dictionary()? {
        let Some(info) = info.as_dictionary() else { continue };
        if info.get("ApplicationType").and_then(plist::Value::as_string) != Some("User") {
            continue;
        }
        if let Some(exe) = info.get("CFBundleExecutable").and_then(plist::Value::as_string) {
            map.insert(exe.to_string(), id.clone());
        }
    }
    Some(map)
}

// MARK: - Commands

/// `heal --json` through MCP: every event of one bounded run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealOutput {
    pub schema_version: i64,
    pub udid: String,
    pub bundle_identifier: String,
    pub events: Vec<HealEvent>,
    pub repaired: usize,
}

/// `repairs --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepairsOutput {
    pub schema_version: i64,
    pub repairs: Vec<HealEvent>,
    /// bundle id -> labels heal learned and every later profile keeps.
    pub learned: BTreeMap<String, Vec<String>>,
}

/// The `heal` tool: resolves the simulator and the app, heals for
/// `seconds`, and returns every event (also passed to `emit` as it happens).
pub async fn heal(
    simulator: &str,
    app: &str,
    seconds: u64,
    cooldown: Option<u64>,
    max_repairs: Option<usize>,
    emit: Emit<'_>,
) -> Result<HealOutput, FiosError> {
    let device = simctl::resolve(simulator).await?;
    let (bundle_id, executable) = app_identity(app, &device.udid).await?;
    let mut options = HealOptions { duration: Some(Duration::from_secs(seconds)), ..Default::default() };
    if let Some(c) = cooldown {
        options.cooldown = Duration::from_secs(c);
    }
    if let Some(m) = max_repairs {
        options.max_repairs = m;
    }
    let events = std::sync::Mutex::new(Vec::new());
    run(&device, &bundle_id, &executable, &options, &|e: HealEvent| {
        events.lock().unwrap_or_else(|p| p.into_inner()).push(e.clone());
        emit(e);
    })
    .await?;
    let events = events.into_inner().unwrap_or_else(|p| p.into_inner());
    let repaired = events.iter().filter(|e| e.event == "repaired").count();
    Ok(HealOutput { schema_version: SCHEMA_VERSION, udid: device.udid, bundle_identifier: bundle_id, events, repaired })
}

/// The `repairs` command and tool.
pub fn repairs(udid: Option<&str>, bundle_id: Option<&str>, limit: Option<usize>) -> RepairsOutput {
    RepairsOutput {
        schema_version: SCHEMA_VERSION,
        repairs: heal_store::repairs(udid, bundle_id, limit.unwrap_or(100)),
        learned: heal_store::learned_labels(),
    }
}

/// How `heal` prints an event without `--json`.
pub fn event_line(e: &HealEvent) -> String {
    match e.event.as_str() {
        "repaired" => format!(
            "{} repaired {} in {} ms: {}",
            e.time,
            e.label.as_deref().unwrap_or(""),
            e.repair_ms.unwrap_or(0),
            e.why.as_deref().unwrap_or("")
        ),
        "repair-failed" => format!(
            "{} could not turn on {}: {}",
            e.time,
            e.label.as_deref().unwrap_or(""),
            e.why.as_deref().unwrap_or("")
        ),
        _ => format!(
            "{} {}{}: {}",
            e.time,
            e.event,
            e.label.as_deref().map(|l| format!(" {l}")).unwrap_or_default(),
            e.why.as_deref().unwrap_or("")
        ),
    }
}

/// The simulators a heal loop is already following, shared by the tasks
/// that heal them.
#[derive(Debug, Clone, Default)]
pub struct HealingSet(Arc<Mutex<BTreeSet<String>>>);

impl HealingSet {
    pub async fn contains(&self, udid: &str) -> bool {
        self.0.lock().await.contains(udid)
    }
    /// True when `udid` was not in the set.
    pub async fn insert(&self, udid: &str) -> bool {
        self.0.lock().await.insert(udid.to_string())
    }
    pub async fn remove(&self, udid: &str) {
        self.0.lock().await.remove(udid);
    }
}

/// `watch --heal <app>`: heals each booted simulator in the set that
/// fast-ios made light, one healer per simulator, started when it is seen
/// booted (every 5 s). A healer ends when its simulator shuts down (the log
/// stream closes) and removes itself, so the simulator is healed again
/// after its next boot. Runs until the future is dropped.
pub async fn heal_booted_simulators(app: &str, emit: Arc<dyn Fn(HealEvent) + Send + Sync>) {
    let healing = HealingSet::default();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        let slimmed = state_store::load().devices;
        for d in simctl::list_devices().await.unwrap_or_default() {
            if !d.is_booted() || !slimmed.contains_key(&d.udid) || healing.contains(&d.udid).await {
                continue;
            }
            let Ok((bundle_id, executable)) = app_identity(app, &d.udid).await else { continue };
            if !healing.insert(&d.udid).await {
                continue;
            }
            let (healing, emit) = (healing.clone(), emit.clone());
            fios_sim::spawn_scoped(&mut tasks, async move {
                let _ = run(&d, &bundle_id, &executable, &HealOptions::default(), &|e| emit(e)).await;
                healing.remove(&d.udid).await;
            });
        }
        while tasks.try_join_next().is_some() {}
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests;
