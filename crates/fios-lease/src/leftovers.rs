//! Deleting the pool's old leftovers: stopped simulators fast-ios made for
//! leases that ended, which nobody used for [`delete_after`]. They hold no
//! memory, but each keeps its apps and data on disk. The helper runs
//! [`sweep_hourly`]; a delete cannot be undone, so the rule is narrow.
//!
//! A simulator goes only when all of this holds:
//!
//! - its name now is one fast-ios gives (`fast-ios-lease-` and 8 hex
//!   digits), so renaming one keeps it;
//! - it is stopped, nobody leases it and no waiting request asks for it;
//! - its last lease, and its last use as simctl reports it, are both longer
//!   ago than the limit; one simctl gives no time for stays.
//!
//! Templates, adopted simulators and everything made by Xcode or a person
//! are never touched.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fios_core::Date;
use fios_core::model::{LeaseState, PoolDevice, SimDevice};
use fios_host::{clock, paths};
use fios_sim::{Log, disabled_store, simctl, state_store};

use crate::manager::POOL_PREFIX;
use crate::{current_set, store, trim};

/// Days a leftover is kept unless `fast-ios pool --delete-after` says
/// otherwise. Short, because disk is scarce and a new one is a copy of the
/// template away (about 3 s); a day still covers picking work up again the
/// next morning.
pub const DEFAULT_DELETE_AFTER_DAYS: i64 = 1;

/// How often the helper looks.
const SWEEP_EVERY: Duration = Duration::from_secs(3600);

/// How long an unused leftover is kept; None when they are never deleted.
pub fn delete_after() -> Option<chrono::Duration> {
    let days = crate::pool::PoolConfig::load().delete_after_days.unwrap_or(DEFAULT_DELETE_AFTER_DAYS);
    if days > 0 { chrono::Duration::try_days(days) } else { None }
}

/// "1 day", "7 days".
pub fn days(n: i64) -> String {
    if n == 1 { "1 day".into() } else { format!("{n} days") }
}

/// True for a name only fast-ios gives: the prefix and 8 hex digits.
pub fn is_pool_name(name: &str) -> bool {
    name.strip_prefix(POOL_PREFIX)
        .is_some_and(|id| id.len() == 8 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// The leftovers of `set` to delete now. `last_used`: when simctl says
/// each was last used. `unlisted`: also take simulators with a pool name
/// that the lease table does not know (left by a reinstall), by their last
/// use alone.
pub fn decide(
    state: &LeaseState,
    devices: &[SimDevice],
    last_used: &BTreeMap<String, Date>,
    set: &str,
    unlisted: bool,
    limit: chrono::Duration,
    now: Date,
) -> Vec<String> {
    let asked_for: BTreeSet<&str> = state.queue.iter().filter_map(|q| q.udid.as_deref()).collect();
    devices
        .iter()
        .filter(|d| {
            d.state == "Shutdown"
                && is_pool_name(&d.name)
                && !state.leases.contains_key(&d.udid)
                && !asked_for.contains(d.udid.as_str())
        })
        .filter(|d| {
            // Without simctl's word there is no telling, so it stays.
            let used = last_used.get(&d.udid).copied();
            let since = match state.pool.get(&d.udid) {
                Some(p) if p.adopted || p.device_set != set => return false,
                Some(p) => used.map(|t| t.max(trim::free_since(p))),
                None if unlisted => used,
                None => None,
            };
            since.is_some_and(|t| now - t >= limit)
        })
        .map(|d| d.udid.clone())
        .collect()
}

/// [`sweep`], at most once an hour in this process.
pub async fn sweep_hourly(log: Log<'_>) -> Vec<String> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < SWEEP_EVERY) {
            return Vec::new();
        }
        *last = Some(Instant::now());
    }
    sweep(log).await
}

/// Deletes the old leftovers of the current device set ([`decide`]).
/// Returns the UDIDs deleted.
pub async fn sweep(log: Log<'_>) -> Vec<String> {
    let Some(limit) = delete_after() else { return Vec::new() };
    let Ok(devices) = simctl::list_devices().await else { return Vec::new() };
    if !devices.iter().any(|d| is_pool_name(&d.name)) {
        return Vec::new();
    }
    // Without the last uses there is no telling what is old.
    let Ok(last_used) = simctl::last_used().await else { return Vec::new() };
    let set = current_set();
    // Another state folder (a test, a second setup) does not know this
    // Mac's leases, so it deletes only what is in its own table.
    let unlisted = !paths::state_dir_overridden() && std::env::var_os("FASTIOS_STATE_DIR").is_none();
    let claimed = store::with_lock(|state| {
        store::reap(state);
        let old = decide(state, &devices, &last_used, &set, unlisted, limit, clock::now());
        // Draining ones are not leased, so none is handed out from here on.
        for d in devices.iter().filter(|d| old.contains(&d.udid)) {
            let p = state.pool.entry(d.udid.clone()).or_insert_with(|| PoolDevice {
                udid: d.udid.clone(),
                name: d.name.clone(),
                device_set: set.clone(),
                runtime: d.runtime_identifier.clone(),
                device_type: d.device_type_identifier.clone().unwrap_or_default(),
                created_at: last_used.get(&d.udid).copied().unwrap_or_else(clock::now),
                adopted: false,
                draining: false,
                idle_since: None,
                environment: None,
            });
            p.draining = true;
        }
        old
    })
    .unwrap_or_default();

    let mut deleted = Vec::new();
    for udid in claimed {
        // Someone may have started or renamed it since the list was read.
        let gone = match simctl::device(&udid).await {
            Ok(d) if d.state == "Shutdown" && is_pool_name(&d.name) => {
                match simctl::simctl(["delete", udid.as_str()]).await {
                    Ok(_) => {
                        log(&format!(
                            "Deleted {}, a leftover simulator fast-ios made: nobody used it for {}.",
                            d.name,
                            days(limit.num_days())
                        ));
                        true
                    }
                    Err(e) => {
                        log(&format!("Could not delete the leftover simulator {}: {e}", d.name));
                        false
                    }
                }
            }
            _ => false,
        };
        if gone {
            disabled_store::remove(&udid);
            let _ = state_store::forget(&udid);
        }
        let _ = store::with_lock(|state| {
            if gone {
                state.pool.remove(&udid);
            } else if let Some(p) = state.pool.get_mut(&udid) {
                p.draining = false;
            }
        });
        if gone {
            deleted.push(udid);
        }
    }
    deleted
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use fios_core::model::{Lease, LeaseStatus, LeaseTicket, ProcessRef};

    fn now() -> Date {
        Utc.timestamp_opt(1_800_000_000, 0).unwrap()
    }
    fn days_ago(n: i64) -> Date {
        now() - chrono::Duration::days(n)
    }
    fn device(udid: &str, name: &str, state: &str) -> SimDevice {
        SimDevice {
            udid: udid.into(),
            name: name.into(),
            state: state.into(),
            is_available: true,
            runtime_identifier: "r".into(),
            device_type_identifier: Some("d".into()),
        }
    }
    fn pool(udid: &str, free_days: i64) -> PoolDevice {
        PoolDevice {
            udid: udid.into(),
            name: "fast-ios-lease-0123abcd".into(),
            device_set: "S".into(),
            runtime: "r".into(),
            device_type: "d".into(),
            created_at: days_ago(90),
            adopted: false,
            draining: false,
            idle_since: Some(days_ago(free_days)),
            environment: None,
        }
    }
    fn me() -> ProcessRef {
        ProcessRef { pid: 1, start_time: 0.0, name: "t".into() }
    }
    fn state_with(pools: Vec<PoolDevice>) -> LeaseState {
        let mut s = LeaseState::default();
        for p in pools {
            s.pool.insert(p.udid.clone(), p);
        }
        s
    }
    fn old(s: &LeaseState, devices: &[SimDevice], booted: &[(&str, i64)], unlisted: bool) -> Vec<String> {
        let booted = booted.iter().map(|(u, n)| (u.to_string(), days_ago(*n))).collect();
        decide(s, devices, &booted, "S", unlisted, chrono::Duration::days(7), now())
    }

    const NAME: &str = "fast-ios-lease-0123abcd";

    #[test]
    fn only_names_fast_ios_gives_count() {
        assert!(is_pool_name(NAME));
        for other in [
            "iPhone 18 Pro",
            "fast-ios-template-ios-27-0-iphone-18-pro",
            "fast-ios-lease-",
            "fast-ios-lease-0123abcd copy",
            "fast-ios-lease-mine1234",
            "my fast-ios-lease-0123abcd",
        ] {
            assert!(!is_pool_name(other), "{other}");
        }
    }

    #[test]
    fn a_leftover_goes_once_unused_for_the_limit() {
        let s = state_with(vec![pool("old", 8), pool("recent", 6), pool("reopened", 30), pool("no-time", 30)]);
        let devices = ["old", "recent", "reopened", "no-time"].map(|u| device(u, NAME, "Shutdown"));
        // "reopened" was started by hand two days ago, without a lease.
        assert_eq!(old(&s, &devices, &[("old", 8), ("recent", 9), ("reopened", 2)], true), vec!["old"]);
    }

    #[test]
    fn running_leased_awaited_renamed_adopted_and_other_sets_stay() {
        let mut adopted = pool("adopted", 99);
        adopted.adopted = true;
        let mut elsewhere = pool("elsewhere", 99);
        elsewhere.device_set = "T".into();
        let mut s = state_with(vec![
            pool("running", 99),
            pool("leased", 99),
            pool("awaited", 99),
            pool("renamed", 99),
            adopted,
            elsewhere,
        ]);
        s.leases.insert(
            "leased".into(),
            Lease {
                udid: "leased".into(),
                owner: "t".into(),
                owner_process: None,
                preparer: me(),
                device_set: "S".into(),
                leased_at: now(),
                expires_at: now() + chrono::Duration::minutes(5),
                profile_name: "full".into(),
                status: LeaseStatus::Preparing,
            },
        );
        let mut ticket = LeaseTicket::new("q".into(), me(), "t".into(), now(), Some("S".into()));
        ticket.udid = Some("awaited".into());
        s.queue.push(ticket);
        let devices = [
            device("running", NAME, "Booted"),
            device("leased", NAME, "Shutdown"),
            device("awaited", NAME, "Shutdown"),
            device("renamed", "Checkout demo", "Shutdown"),
            device("adopted", NAME, "Shutdown"),
            device("elsewhere", NAME, "Shutdown"),
            device("xcode", "iPad (A16)", "Shutdown"),
        ];
        let booted: Vec<(&str, i64)> = devices.iter().map(|d| (d.udid.as_str(), 99)).collect();
        assert!(old(&s, &devices, &booted, true).is_empty());
    }

    #[test]
    fn one_the_lease_table_lost_goes_by_its_last_use() {
        let s = LeaseState::default();
        let devices = ["old", "recent", "never-started"].map(|u| device(u, NAME, "Shutdown"));
        let booted = [("old", 8), ("recent", 1)];
        assert_eq!(old(&s, &devices, &booted, true), vec!["old"]);
        assert!(old(&s, &devices, &booted, false).is_empty(), "another state folder leaves them alone");
    }
}
