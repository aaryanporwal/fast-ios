//! Which free pool simulators to shut down, and why (Swift's `PoolTrim`).
//! A warm simulator is only worth its memory while the Mac has memory to
//! spare and someone may lease it soon. Pure, so the rule is tested
//! without simulators.
//!
//! Only simulators fast-ios created are touched: never an adopted one
//! (`--allow-existing`), never a leased one, never one already stopping.

use std::collections::{BTreeMap, BTreeSet};

use fios_core::Date;
use fios_core::model::{AdmissionPolicy, MemoryStatus, PoolDevice};
use serde::{Deserialize, Serialize};

/// Why a free pool simulator is shut down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub enum Reason {
    /// Memory pressure is not normal, or free memory is below what a new
    /// simulator needs: free ones go, oldest first.
    #[serde(rename = "memory")]
    Memory,
    /// Free for longer than the idle limit.
    #[serde(rename = "idle")]
    Idle,
    /// More free ones than the warm size (`fast-ios pool --size`).
    #[serde(rename = "over-size")]
    OverSize,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Idle => "idle",
            Self::OverSize => "over-size",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "memory" => Some(Self::Memory),
            "idle" => Some(Self::Idle),
            "over-size" => Some(Self::OverSize),
            _ => None,
        }
    }
}

/// One simulator to shut down. In `leases --json` as `shutDown`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Decision {
    pub udid: String,
    pub reason: Reason,
}

impl Decision {
    pub fn new(udid: impl Into<String>, reason: Reason) -> Self {
        Self { udid: udid.into(), reason }
    }
}

/// When a free simulator last became free: the release time, else when it
/// was created.
pub fn free_since(d: &PoolDevice) -> Date {
    d.idle_since.unwrap_or(d.created_at)
}

fn seconds_between(later: Date, earlier: Date) -> f64 {
    (later - earlier).num_milliseconds() as f64 / 1000.0
}

/// Free pool simulators of `set` that may be shut down: created by
/// fast-ios, running, not leased, not already stopping. Oldest free first.
pub fn candidates(
    pool: &[PoolDevice],
    leased: &BTreeSet<String>,
    booted: &BTreeSet<String>,
    set: &str,
) -> Vec<PoolDevice> {
    let mut free: Vec<PoolDevice> = pool
        .iter()
        .filter(|d| {
            d.device_set == set && !d.adopted && !d.draining && !leased.contains(&d.udid) && booted.contains(&d.udid)
        })
        .cloned()
        .collect();
    free.sort_by_key(free_since);
    free
}

/// What to shut down: every free one while memory is short; otherwise any
/// free longer than `idle_limit` seconds, and the oldest beyond
/// `warm_size`.
#[allow(clippy::too_many_arguments)]
pub fn decide(
    pool: &[PoolDevice],
    leased: &BTreeSet<String>,
    booted: &BTreeSet<String>,
    set: &str,
    memory: &MemoryStatus,
    policy: &AdmissionPolicy,
    warm_size: i64,
    idle_limit: f64,
    now: Date,
) -> Vec<Decision> {
    let free = candidates(pool, leased, booted, set);
    // Short of memory: no warm simulator is worth keeping.
    if !policy.admits(memory, 0) {
        return free.into_iter().map(|d| Decision::new(d.udid, Reason::Memory)).collect();
    }
    let mut out = Vec::new();
    let mut kept = Vec::new();
    for d in free {
        if seconds_between(now, free_since(&d)) >= idle_limit {
            out.push(Decision::new(d.udid, Reason::Idle));
        } else {
            kept.push(d);
        }
    }
    // Keep the newest `warm_size`; the oldest beyond that go.
    let extra = kept.len().saturating_sub(warm_size.max(0) as usize);
    out.extend(kept.into_iter().take(extra).map(|d| Decision::new(d.udid, Reason::OverSize)));
    out
}

/// The idle limit in seconds: `FASTIOS_POOL_IDLE` (such as "30m"), else
/// `fast-ios pool --idle`, else 30 minutes.
pub fn idle_limit() -> f64 {
    if let Ok(s) = std::env::var("FASTIOS_POOL_IDLE")
        && let Some(t) = fios_core::units::parse_duration(&s)
    {
        return t;
    }
    crate::pool::PoolConfig::load().idle_minutes.map(|m| m as f64 * 60.0).unwrap_or(30.0 * 60.0)
}

/// One line per pool simulator of this set, for `fast-ios` and `leases`:
/// what it is doing and what happens to it next.
#[allow(clippy::too_many_arguments)]
pub fn describe(
    pool: &[PoolDevice],
    leased: &BTreeSet<String>,
    booted: &BTreeSet<String>,
    set: &str,
    memory: &MemoryStatus,
    policy: &AdmissionPolicy,
    warm_size: i64,
    idle_limit: f64,
    now: Date,
) -> Vec<String> {
    let mut mine: Vec<&PoolDevice> = pool.iter().filter(|d| d.device_set == set).collect();
    if mine.is_empty() {
        return Vec::new();
    }
    mine.sort_by_key(|d| d.created_at);
    let mut decisions: BTreeMap<String, Reason> = BTreeMap::new();
    for d in decide(pool, leased, booted, set, memory, policy, warm_size, idle_limit, now) {
        decisions.entry(d.udid).or_insert(d.reason);
    }
    mine.into_iter()
        .map(|d| {
            let name = &d.name;
            if leased.contains(&d.udid) {
                return format!("{name}: leased.");
            }
            if !booted.contains(&d.udid) {
                return format!("{name}: stopped, free (uses no memory).");
            }
            if d.adopted {
                return format!("{name}: running, free; fast-ios did not create it, so it never stops it.");
            }
            if d.draining {
                return format!("{name}: stopping.");
            }
            let free_for = seconds_between(now, free_since(d));
            let idle = (free_for / 60.0) as i64;
            match decisions.get(&d.udid) {
                Some(Reason::Memory) => format!(
                    "{name}: running, free {idle} min; stops now: memory is short ({}, {} MB free).",
                    memory.pressure, memory.available_mb
                ),
                Some(Reason::Idle) => format!(
                    "{name}: running, free {idle} min; stops now: free longer than {} min.",
                    (idle_limit / 60.0) as i64
                ),
                Some(Reason::OverSize) => {
                    format!("{name}: running, free {idle} min; stops now: more than {warm_size} kept warm.")
                }
                None => {
                    let left = (((idle_limit - free_for) / 60.0) as i64).max(0);
                    format!(
                        "{name}: running, free {idle} min, kept warm for the next run; stops in {left} min, or at once if memory gets short."
                    )
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};
    use fios_core::model::{Lease, LeaseState, LeaseStatus, ProcessRef};

    fn now() -> Date {
        Utc.timestamp_opt(1_800_000_000, 0).unwrap()
    }
    fn mem(available: i64, pressure: &str) -> MemoryStatus {
        MemoryStatus { available_mb: available, total_mb: 24_576, pressure: pressure.into() }
    }
    fn normal() -> MemoryStatus {
        mem(12_000, "normal")
    }
    fn warning() -> MemoryStatus {
        mem(4_700, "warning")
    }
    fn low_free() -> MemoryStatus {
        mem(3_000, "normal")
    }
    fn policy() -> AdmissionPolicy {
        AdmissionPolicy { need_mb: 1500, reserve_mb: 2048, max_pressure: "normal".into() }
    }

    fn dev(udid: &str, free_minutes: f64, set: &str, adopted: bool, draining: bool, released: bool) -> PoolDevice {
        let t = now() - Duration::milliseconds((free_minutes * 60_000.0) as i64);
        PoolDevice {
            udid: udid.into(),
            name: format!("pool-{udid}"),
            device_set: set.into(),
            runtime: "r".into(),
            device_type: "d".into(),
            created_at: if released { now() - Duration::seconds(86_400) } else { t },
            adopted,
            draining,
            idle_since: if released { Some(t) } else { None },
            environment: None,
        }
    }
    fn free(udid: &str, minutes: f64) -> PoolDevice {
        dev(udid, minutes, "S", false, false, true)
    }
    fn set_of(xs: &[&str]) -> BTreeSet<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    fn decide_with(
        pool: &[PoolDevice],
        leased: &[&str],
        booted: Option<&[&str]>,
        memory: MemoryStatus,
        warm: i64,
        idle: f64,
    ) -> Vec<Decision> {
        let booted = match booted {
            Some(b) => set_of(b),
            None => pool.iter().map(|d| d.udid.clone()).collect(),
        };
        decide(pool, &set_of(leased), &booted, "S", &memory, &policy(), warm, idle, now())
    }

    #[test]
    fn memory_pressure_stops_every_free_one_oldest_first() {
        let pool = [free("new", 1.0), free("old", 20.0)];
        assert_eq!(
            decide_with(&pool, &[], None, warning(), 1, 1800.0),
            vec![Decision::new("old", Reason::Memory), Decision::new("new", Reason::Memory)]
        );
        // Normal pressure but less free memory than a new simulator needs counts too.
        let reasons: Vec<Reason> =
            decide_with(&pool, &[], None, low_free(), 1, 1800.0).into_iter().map(|d| d.reason).collect();
        assert_eq!(reasons, vec![Reason::Memory, Reason::Memory]);
    }

    #[test]
    fn never_leased_adopted_stopping_stopped_or_other_set() {
        let pool = [
            free("leased", 99.0),
            dev("adopted", 99.0, "S", true, false, true),
            dev("draining", 99.0, "S", false, true, true),
            free("stopped", 99.0),
            dev("other", 99.0, "T", false, false, true),
        ];
        let booted = ["leased", "adopted", "draining", "other"];
        assert!(decide_with(&pool, &["leased"], Some(&booted), warning(), 1, 1800.0).is_empty());
        assert!(decide_with(&pool, &["leased"], Some(&booted), normal(), 0, 60.0).is_empty());
    }

    #[test]
    fn idle_past_the_limit_goes_and_the_newest_within_the_warm_size_stays() {
        let pool = [free("a", 45.0), free("b", 10.0), free("c", 2.0)];
        assert_eq!(
            decide_with(&pool, &[], None, normal(), 1, 1800.0),
            vec![Decision::new("a", Reason::Idle), Decision::new("b", Reason::OverSize)]
        );
        assert_eq!(decide_with(&pool, &[], None, normal(), 2, 1800.0), vec![Decision::new("a", Reason::Idle)]);
        let all: Vec<String> = decide_with(&pool, &[], None, normal(), 0, 1800.0).into_iter().map(|d| d.udid).collect();
        assert_eq!(all, vec!["a", "b", "c"]);
        assert!(decide_with(&[free("c", 2.0)], &[], None, normal(), 1, 1800.0).is_empty());
    }

    #[test]
    fn never_leased_counts_as_free_since_created() {
        let d = dev("fresh", 40.0, "S", false, false, false);
        assert!(d.idle_since.is_none());
        assert_eq!(decide_with(&[d], &[], None, normal(), 1, 1800.0), vec![Decision::new("fresh", Reason::Idle)]);
    }

    #[test]
    fn reaping_a_lease_marks_when_the_simulator_became_free() {
        let me = ProcessRef { pid: 1, start_time: 0.0, name: "t".into() };
        let mut state = LeaseState::default();
        state.pool.insert("P".into(), dev("P", 0.0, "S", false, false, false));
        state.leases.insert(
            "P".into(),
            Lease {
                udid: "P".into(),
                owner: "t".into(),
                owner_process: None,
                preparer: me,
                device_set: "S".into(),
                leased_at: now(),
                expires_at: now() - Duration::seconds(1),
                profile_name: "x".into(),
                status: LeaseStatus::Ready,
            },
        );
        let later = now() + Duration::seconds(60);
        assert_eq!(state.reap(later, |_| true).len(), 1);
        assert_eq!(state.pool["P"].idle_since, Some(later));
    }

    #[test]
    fn an_older_leases_file_without_the_new_fields_loads() {
        let json = r#"{"udid":"P","name":"n","deviceSet":"","runtime":"r","deviceType":"d","createdAt":"2026-11-17T00:00:00Z","adopted":false}"#;
        let p: PoolDevice = serde_json::from_str(json).unwrap();
        assert!(!p.draining && p.idle_since.is_none());
    }

    #[test]
    fn the_description_says_what_each_does_and_what_happens_next() {
        let pool = [free("warm", 5.0), free("leased", 5.0), free("off", 5.0)];
        let leased = set_of(&["leased"]);
        let booted = set_of(&["warm", "leased"]);
        let lines = describe(&pool, &leased, &booted, "S", &normal(), &policy(), 1, 1800.0, now());
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("pool-warm: running, free 5 min, kept warm") && l.contains("stops in 25 min")),
            "{lines:?}"
        );
        assert!(lines.contains(&"pool-leased: leased.".to_string()));
        assert!(lines.iter().any(|l| l.starts_with("pool-off: stopped")));
        let short = describe(&pool, &leased, &booted, "S", &warning(), &policy(), 1, 1800.0, now());
        assert!(short.iter().any(|l| l.starts_with("pool-warm") && l.contains("stops now: memory is short (warning")));
        assert!(describe(&pool, &leased, &booted, "T", &normal(), &policy(), 1, 1800.0, now()).is_empty());
    }

    #[test]
    fn decisions_encode_their_reason_like_swift() {
        let text = fios_core::json::to_string(&Decision::new("U", Reason::OverSize)).unwrap();
        assert_eq!(text, r#"{"reason":"over-size","udid":"U"}"#);
    }
}
