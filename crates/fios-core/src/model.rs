//! Data shared by every crate: simulators, profiles, the state file and the
//! lease table. Field names and date formats match what the Swift fast-ios
//! wrote, so 1.0 reads every file an older version left behind.
//!
//! Only data and pure logic live here. Anything that needs the host (is a
//! pid alive? what is the memory?) lives in fios-host and fios-sim.
//!
//! Serde conventions, matching Swift's synthesized `Codable`:
//! - camelCase keys;
//! - an `Option` that is `None` is left out (`skip_serializing_if`), and a
//!   missing key reads as `None` (`default`);
//! - dates are ISO 8601 whole seconds (`json::date::iso`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::json::date::{self, Date};

/// A simulator, as `simctl list devices -j` describes it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimDevice {
    pub udid: String,
    pub name: String,
    /// "Booted", "Shutdown", "Booting", "Shutting Down", …
    pub state: String,
    pub is_available: bool,
    /// "com.apple.CoreSimulator.SimRuntime.iOS-27-0"
    pub runtime_identifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type_identifier: Option<String>,
}

impl SimDevice {
    pub fn is_booted(&self) -> bool {
        self.state == "Booted"
    }

    /// "com.apple.CoreSimulator.SimRuntime.iOS-27-0" -> "iOS 27.0"
    pub fn runtime_name(&self) -> String {
        runtime_name(&self.runtime_identifier)
    }
}

/// "com.apple.CoreSimulator.SimRuntime.iOS-27-0" -> "iOS 27.0"
pub fn runtime_name(identifier: &str) -> String {
    let tail = identifier.rsplit('.').next().unwrap_or(identifier);
    let mut parts = tail.split('-');
    match parts.next() {
        Some(platform) => {
            let rest: Vec<&str> = parts.collect();
            format!("{platform} {}", rest.join("."))
        }
        None => tail.to_string(),
    }
}

/// Which services a slim simulator keeps, and why.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SlimProfile {
    /// "auto: MyApp.app", "full" or "custom".
    pub name: String,
    /// The app this profile was derived from, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_path: Option<String>,
    /// Kept slimmable label -> the reasons it is kept.
    pub keep: BTreeMap<String, Vec<String>>,
    /// Labels to disable, sorted.
    pub disable: Vec<String>,
}

impl SlimProfile {
    pub fn disable_set(&self) -> BTreeSet<String> {
        self.disable.iter().cloned().collect()
    }
}

/// `state.json`: what fast-ios applied to each simulator.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FastIosState {
    #[serde(default)]
    pub devices: BTreeMap<String, DeviceRecord>,
    /// The last profile `slim` derived; the helper uses it for new simulators.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<SlimProfile>,
    /// UDID -> when `fast-ios off` turned its services back on while it ran.
    /// Until its next start it is still light in memory.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "date::iso_map_opt")]
    pub full_after_restart: Option<BTreeMap<String, Date>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecord {
    pub profile_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_path: Option<String>,
    pub disabled_count: usize,
    #[serde(with = "date::iso")]
    pub updated_at: Date,
    /// The labels the profile turned off, so the helper can write them again
    /// when macOS deletes the overrides (it empties /private/var/tmp on
    /// restart). None in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<Vec<String>>,
}

/// A process, identified by pid plus start time so a reused pid is not
/// mistaken for the original owner. Liveness: `fios_host::process::is_alive`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProcessRef {
    pub pid: i32,
    /// Seconds since 1970.
    pub start_time: f64,
    pub name: String,
}

impl Eq for ProcessRef {}
impl std::hash::Hash for ProcessRef {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.pid.hash(state);
        self.start_time.to_bits().hash(state);
        self.name.hash(state);
    }
}

/// A simulator fast-ios created for leasing (or adopted with
/// `--allow-existing`). Only these are leased, shut down or reslimmed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolDevice {
    pub udid: String,
    pub name: String,
    pub device_set: String,
    pub runtime: String,
    pub device_type: String,
    #[serde(with = "date::iso")]
    pub created_at: Date,
    /// True when the simulator existed before fast-ios leased it.
    pub adopted: bool,
    /// Being shut down by an idle trim; not leasable until that finishes.
    #[serde(default)]
    pub draining: bool,
    /// When its last lease ended; None until then.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "date::iso_opt")]
    pub idle_since: Option<Date>,
    /// The app environment a holder signed in to on it ("staging"), kept
    /// across leases so a later request for the same environment reuses
    /// the sign-in. None: no environment recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeaseStatus {
    Preparing,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    /// The simulator, or "pending-<uuid>" while fast-ios creates it.
    pub udid: String,
    pub owner: String,
    /// The process whose exit ends the lease.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_process: Option<ProcessRef>,
    /// The fast-ios process preparing the lease; if it dies mid-boot the
    /// claim is dropped.
    pub preparer: ProcessRef,
    pub device_set: String,
    #[serde(with = "date::iso")]
    pub leased_at: Date,
    #[serde(with = "date::iso")]
    pub expires_at: Date,
    pub profile_name: String,
    pub status: LeaseStatus,
}

/// One waiting `lease` call. The queue is first come, first served.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseTicket {
    /// Swift wrote UUIDs upper-case.
    pub id: String,
    pub process: ProcessRef,
    pub owner: String,
    #[serde(with = "date::iso")]
    pub enqueued_at: Date,
    /// The queue is per device set; None in state written before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    /// What the request asks for, so a released simulator goes to the
    /// first waiter it suits. None in state written before these fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    /// A specific simulator (`lease --udid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udid: Option<String>,
    /// The signed-in environment asked for (`--env`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// While waiting: "memory", "queue" or "held", and why, in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl LeaseTicket {
    /// A ticket with only the fields every release wrote.
    pub fn new(id: String, process: ProcessRef, owner: String, enqueued_at: Date, device_set: Option<String>) -> Self {
        Self {
            id,
            process,
            owner,
            enqueued_at,
            device_set,
            runtime: None,
            device_type: None,
            udid: None,
            environment: None,
            waiting_for: None,
            detail: None,
        }
    }
}

/// What fast-ios is doing about low memory, for the menu bar and `status`
/// (`memory-notice.json` in the state folder). Written by whichever
/// waiting request last looked; stale once `updated_at` is old.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryNotice {
    /// True while at least one request waits for a simulator.
    pub active: bool,
    /// One line: "Mac memory is low: 2 agents are waiting for a simulator".
    pub title: String,
    /// What fast-ios is doing about it, in words.
    pub detail: String,
    /// Requests waiting.
    pub waiting: i64,
    /// Recent things fast-ios did to free memory, newest last.
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(with = "date::iso")]
    pub updated_at: Date,
    /// The last macOS notification, so they are not repeated too often.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "date::iso_opt")]
    pub notified_at: Option<Date>,
}

/// The file a [`SimulatorAlert`] is handed over in.
pub const ALERT_FILE: &str = "notification.json";

/// A Mac notification about a wait for a simulator (`notification.json` in
/// the state folder). A waiting request writes it; the menu bar app posts
/// it, so it carries the fast-ios name and icon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorAlert {
    /// The wait has started, so this is out of date once nobody waits.
    pub waiting: bool,
    pub title: String,
    pub body: String,
    #[serde(with = "date::iso")]
    pub at: Date,
}

/// A lease fast-ios ended because its simulator stayed off. Kept for a day,
/// or until the simulator is leased again, so its holder is told why.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoppedLease {
    pub udid: String,
    pub owner: String,
    #[serde(with = "date::iso")]
    pub ended_at: Date,
    /// How long the simulator had been off.
    pub off_minutes: i64,
}

impl StoppedLease {
    /// Why it ended and how to get another.
    pub fn message(&self) -> String {
        format!(
            "{}'s lease on {} ended at {} because the simulator had been off for {} minutes. Lease another with `fast-ios lease`, or this one with `fast-ios lease --udid {}`.",
            self.owner,
            self.udid,
            date::format(&self.ended_at),
            self.off_minutes,
            self.udid
        )
    }
}

/// `leases.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseState {
    #[serde(default)]
    pub pool: BTreeMap<String, PoolDevice>,
    #[serde(default)]
    pub leases: BTreeMap<String, Lease>,
    #[serde(default)]
    pub queue: Vec<LeaseTicket>,
    /// By the udid that was leased.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stopped_leases: BTreeMap<String, StoppedLease>,
}

impl LeaseState {
    /// Ends the lease on a simulator that stayed off, and keeps why. None
    /// when it has no lease that is ready.
    pub fn end_stopped(&mut self, udid: &str, now: Date, off_minutes: i64) -> Option<Lease> {
        if self.leases.get(udid)?.status != LeaseStatus::Ready {
            return None;
        }
        let lease = self.leases.remove(udid)?;
        if let Some(d) = self.pool.get_mut(udid) {
            d.idle_since = Some(now);
        }
        let note = StoppedLease { udid: udid.into(), owner: lease.owner.clone(), ended_at: now, off_minutes };
        self.stopped_leases.insert(udid.into(), note);
        Some(lease)
    }

    /// Why the last lease on `udid` ended, when its simulator had stayed off
    /// and nobody has leased it since.
    pub fn stopped_lease(&self, udid: &str) -> Option<&StoppedLease> {
        self.stopped_leases
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(udid) && !self.leases.contains_key(*k))
            .map(|(_, v)| v)
    }

    /// Drops leases whose TTL passed, whose owner exited, or whose preparing
    /// fast-ios process died; drops tickets of dead waiters. Returns the
    /// leases that ended. `alive` answers whether a process still runs
    /// (`fios_host::process::is_alive` in production, a fake in tests).
    pub fn reap(&mut self, now: Date, alive: impl Fn(&ProcessRef) -> bool) -> Vec<Lease> {
        let mut released = Vec::new();
        let keys: Vec<String> = self.leases.keys().cloned().collect();
        for key in keys {
            let lease = &self.leases[&key];
            let owner_gone = lease.owner_process.as_ref().is_some_and(|p| !alive(p));
            let expired = lease.status == LeaseStatus::Ready && lease.expires_at < now;
            let preparer_gone = lease.status == LeaseStatus::Preparing && !alive(&lease.preparer);
            if owner_gone || expired || preparer_gone {
                if let Some(l) = self.leases.remove(&key) {
                    released.push(l);
                }
                if let Some(d) = self.pool.get_mut(&key) {
                    d.idle_since = Some(now);
                }
            }
        }
        self.queue.retain(|t| alive(&t.process));
        let leases = &self.leases;
        self.stopped_leases.retain(|k, s| !leases.contains_key(k) && now - s.ended_at < chrono::Duration::days(1));
        released
    }
}

/// A service `heal` turned back on for an app; every later profile for that
/// app keeps it. Stored in learned.json (bundle id -> label -> this).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LearnedService {
    pub label: String,
    pub mach_service: String,
    /// The log line that showed the failed call.
    pub evidence: String,
    #[serde(with = "date::iso")]
    pub learned_at: Date,
    pub udid: String,
}

/// Memory of one booted simulator: every process under its launchd_sim.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimMeasurement {
    /// Processes in the simulator's launchd tree, launchd_sim included.
    pub processes: usize,
    /// Summed phys_footprint of those processes, in bytes.
    pub bytes: i64,
}

/// The Mac's memory: the kernel's pressure level and what the VM can hand
/// out without paging (free + inactive + speculative + purgeable pages).
/// Read with `fios_host::memory::status()`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MemoryStatus {
    #[serde(rename = "availableMB")]
    pub available_mb: i64,
    #[serde(rename = "totalMB")]
    pub total_mb: i64,
    /// "normal", "warning" or "critical".
    pub pressure: String,
}

/// When a new boot is allowed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionPolicy {
    /// Memory one more slim simulator is expected to take.
    #[serde(rename = "needMB")]
    pub need_mb: i64,
    /// Memory that must stay available after the new simulator.
    #[serde(rename = "reserveMB")]
    pub reserve_mb: i64,
    /// Highest pressure level at which a boot may start: "normal" or "warning".
    pub max_pressure: String,
}

impl AdmissionPolicy {
    /// Defaults, overridden by `FASTIOS_NEED_MB`, `FASTIOS_RESERVE_MB` and
    /// `FASTIOS_MAX_PRESSURE`, then by explicit values.
    pub fn new(need_mb: Option<i64>, reserve_mb: Option<i64>, max_pressure: Option<String>) -> Self {
        let env_i = |k: &str| std::env::var(k).ok().and_then(|v| v.parse().ok());
        Self {
            need_mb: need_mb.or_else(|| env_i("FASTIOS_NEED_MB")).unwrap_or(1500),
            reserve_mb: reserve_mb.or_else(|| env_i("FASTIOS_RESERVE_MB")).unwrap_or(2048),
            max_pressure: max_pressure
                .or_else(|| std::env::var("FASTIOS_MAX_PRESSURE").ok())
                .unwrap_or_else(|| "normal".into()),
        }
    }

    pub fn pressure_ok(&self, m: &MemoryStatus) -> bool {
        m.pressure == "normal" || (m.pressure == "warning" && self.max_pressure == "warning")
    }

    /// `pending_boots`: leases still booting, whose memory is not used yet.
    pub fn admits(&self, m: &MemoryStatus, pending_boots: i64) -> bool {
        self.pressure_ok(m) && m.available_mb - pending_boots * self.need_mb - self.need_mb >= self.reserve_mb
    }

    pub fn reason(&self, m: &MemoryStatus, pending_boots: i64) -> String {
        if !self.pressure_ok(m) {
            return format!("memory pressure is {}", m.pressure);
        }
        format!(
            "{} MB available, {} boot(s) pending; a new simulator needs {} MB and {} MB must stay free",
            m.available_mb, pending_boots, self.need_mb, self.reserve_mb
        )
    }
}

impl Default for AdmissionPolicy {
    fn default() -> Self {
        Self::new(None, None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_name_from_identifier() {
        assert_eq!(runtime_name("com.apple.CoreSimulator.SimRuntime.iOS-27-0"), "iOS 27.0");
        assert_eq!(runtime_name("com.apple.CoreSimulator.SimRuntime.watchOS-12-1"), "watchOS 12.1");
    }

    #[test]
    fn reads_swift_state_file() {
        let text = r#"{
          "devices" : {
            "ABC" : { "disabledCount" : 3, "profileName" : "full", "updatedAt" : "2026-11-30T10:00:00Z" }
          },
          "fullAfterRestart" : { "ABC" : "2026-11-30T11:00:00Z" }
        }"#;
        let s: FastIosState = serde_json::from_str(text).unwrap();
        assert_eq!(s.devices["ABC"].disabled_count, 3);
        assert!(s.devices["ABC"].disabled.is_none());
        let out = crate::json::to_string(&s).unwrap();
        assert!(out.contains(r#""fullAfterRestart":{"ABC":"2026-11-30T11:00:00Z"}"#));
        assert!(!out.contains("defaultProfile"));
    }

    #[test]
    fn a_lease_ended_for_a_stopped_simulator_says_why() {
        let p = ProcessRef { pid: 1, start_time: 0.0, name: "x".into() };
        let now = date::now();
        let lease = |status| Lease {
            udid: "U".into(),
            owner: "agent".into(),
            owner_process: None,
            preparer: p.clone(),
            device_set: "".into(),
            leased_at: now,
            expires_at: now + chrono::Duration::hours(1),
            profile_name: "full".into(),
            status,
        };
        let mut s = LeaseState::default();
        assert!(s.end_stopped("U", now, 10).is_none(), "no lease");
        s.leases.insert("U".into(), lease(LeaseStatus::Preparing));
        assert!(s.end_stopped("U", now, 10).is_none(), "still being started");
        s.leases.insert("U".into(), lease(LeaseStatus::Ready));
        assert_eq!(s.end_stopped("U", now, 10).unwrap().owner, "agent");
        assert!(s.leases.is_empty());
        let message = s.stopped_lease("u").unwrap().message();
        assert!(message.contains("off for 10 minutes") && message.contains("fast-ios lease --udid U"), "{message}");
        // Leased again: the old reason no longer applies.
        s.leases.insert("U".into(), lease(LeaseStatus::Ready));
        assert!(s.stopped_lease("U").is_none());
        s.reap(now, |_| true);
        assert!(s.stopped_leases.is_empty());
    }

    #[test]
    fn reap_drops_dead_owners() {
        let p = ProcessRef { pid: 1, start_time: 0.0, name: "x".into() };
        let now = date::now();
        let mut s = LeaseState::default();
        s.leases.insert(
            "U".into(),
            Lease {
                udid: "U".into(),
                owner: "agent".into(),
                owner_process: Some(p.clone()),
                preparer: p.clone(),
                device_set: "".into(),
                leased_at: now,
                expires_at: now + chrono::Duration::hours(1),
                profile_name: "full".into(),
                status: LeaseStatus::Ready,
            },
        );
        assert!(s.reap(now, |_| true).is_empty());
        assert_eq!(s.reap(now, |_| false).len(), 1);
        assert!(s.leases.is_empty());
    }
}
