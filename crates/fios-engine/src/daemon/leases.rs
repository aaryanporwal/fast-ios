//! Leases as the daemon sees them: how a request binds its lease, the
//! guard that cleans up claims a cancelled request left behind, the views
//! clients get, and the events for leases that changed on disk.
//!
//! The lease table stays `leases.json` under its lock (fios-lease), so
//! direct-mode CLI and MCP processes keep working beside the daemon. The
//! daemon adds what only it knows: which connection a lease is bound to.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use fios_core::model::{Lease, LeaseStatus, ProcessRef};
use fios_core::{Date, FiosError, Result};
use fios_daemon::Cx;
use fios_host::{clock, process};
use fios_lease::store;
use fios_proto::event::LeaseEndReason;
use fios_proto::request::LeaseBind;
use fios_proto::view::{BoundTo, LeaseView};

use super::Inner;

/// How one request's lease ends besides release and its time to live.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Bind {
    pub bound_to: BoundTo,
    /// The process written into leases.json as the lease's owner: its exit
    /// ends the lease, and it keeps a connection-bound lease alive across a
    /// daemon restart.
    pub owner_process: Option<ProcessRef>,
    /// The connection whose close ends the lease.
    pub connection: Option<u64>,
    /// The owner shown when the request names none and no owner process
    /// names it either.
    pub fallback_owner: Option<String>,
}

impl Bind {
    /// The binding a request asked for, checked against the connection.
    pub fn resolve(cx: &Cx, bind: &LeaseBind) -> Result<Self> {
        let fallback_owner = cx.connection().map(|c| c.client.label.clone().unwrap_or_else(|| c.client.name.clone()));
        match bind {
            LeaseBind::Connection => {
                let c = cx.connection().ok_or_else(|| {
                    FiosError::invalid("A lease bound to a connection needs a connection; background work has none.")
                })?;
                Ok(Self {
                    bound_to: BoundTo::Connection {
                        connection: c.id,
                        client: c.client.kind,
                        process: c.client.process.clone(),
                    },
                    owner_process: c.client.process.clone(),
                    connection: Some(c.id),
                    fallback_owner,
                })
            }
            LeaseBind::Process { pid, start_time } => {
                let process = match (process::of(*pid), start_time) {
                    (Some(mut p), Some(t)) => {
                        p.start_time = *t;
                        p
                    }
                    (Some(p), None) => p,
                    (None, t) => ProcessRef { pid: *pid, start_time: t.unwrap_or(0.0), name: String::new() },
                };
                Ok(Self {
                    bound_to: BoundTo::Process { process: process.clone() },
                    owner_process: Some(process),
                    connection: None,
                    fallback_owner,
                })
            }
            LeaseBind::Ttl => {
                Ok(Self { bound_to: BoundTo::Ttl, owner_process: None, connection: None, fallback_owner })
            }
        }
    }

    /// The pid the lease manager names the owner after; None when the
    /// owner has no process (the manager would otherwise name the daemon's
    /// parent).
    pub fn owner_pid(&self) -> Option<i64> {
        self.owner_process.as_ref().map(|p| i64::from(p.pid))
    }

    /// The owner to ask for: the request's, else the client's name when no
    /// process names it.
    pub fn owner(&self, requested: Option<&str>) -> Option<String> {
        requested.map(str::to_string).or_else(|| match &self.owner_process {
            Some(_) => None,
            None => self.fallback_owner.clone(),
        })
    }
}

/// Writes the binding's owner process (and the owner, when given) into
/// the lease the manager just granted. Returns the lease as stored.
pub(crate) fn apply_bind(udid: &str, bind: &Bind, owner: Option<&str>) -> Result<Option<Lease>> {
    store::with_lock(|s| {
        s.leases.get_mut(udid).map(|l| {
            l.owner_process = bind.owner_process.clone();
            if let Some(o) = owner {
                l.owner = o.to_string();
            }
            l.clone()
        })
    })
}

/// How a binding shows in a lease view: the daemon's own record for
/// connection-bound leases, else the lease's owner process, else TTL only.
pub(crate) fn bound_to(inner: &Inner, lease: &Lease) -> BoundTo {
    if let Some(b) = inner.state().bindings.get(&lease.udid) {
        return b.bound_to.clone();
    }
    match &lease.owner_process {
        Some(p) => BoundTo::Process { process: p.clone() },
        None => BoundTo::Ttl,
    }
}

pub(crate) fn view(inner: &Inner, lease: &Lease, name: Option<String>, now: Date) -> LeaseView {
    LeaseView {
        lease: lease.clone(),
        bound_to: bound_to(inner, lease),
        remaining_seconds: (lease.expires_at - now).num_seconds().max(0),
        name,
    }
}

/// Why a lease that is gone from the table ended.
pub(crate) fn end_reason(lease: &Lease, now: Date) -> LeaseEndReason {
    if lease.owner_process.as_ref().is_some_and(|p| !process::is_alive(p)) {
        LeaseEndReason::OwnerExited
    } else if lease.status == LeaseStatus::Preparing && !process::is_alive(&lease.preparer) {
        LeaseEndReason::PreparerDied
    } else if lease.expires_at < now {
        LeaseEndReason::Expired
    } else {
        LeaseEndReason::Released
    }
}

/// A lease ends once its simulator has been off this long.
pub(crate) const OFF_LIMIT: Duration = Duration::from_secs(10 * 60);
/// Looks further apart than this (the daemon was held up) say nothing about
/// what happened in between, so the time starts again.
const OFF_GAP: Duration = Duration::from_secs(60);

/// Since when each leased simulator has been off, and when that was last
/// seen. `Instant` stands still while the Mac sleeps.
#[derive(Debug, Default)]
pub(crate) struct OffTimes(HashMap<String, (Instant, Instant)>);

impl OffTimes {
    /// Notes which simulators are off now; any other one starts from zero.
    /// Returns those off for at least `limit`.
    pub fn due(&mut self, off: &BTreeSet<String>, now: Instant, limit: Duration) -> Vec<String> {
        self.0.retain(|udid, (_, seen)| off.contains(udid) && now.duration_since(*seen) <= OFF_GAP);
        off.iter()
            .filter(|udid| {
                let (since, seen) = self.0.entry((*udid).clone()).or_insert((now, now));
                *seen = now;
                now.duration_since(*since) >= limit
            })
            .cloned()
            .collect()
    }

    pub fn forget(&mut self, udid: &str) {
        self.0.remove(udid);
    }
}

/// Finds the key a lease is stored under, ignoring case.
pub(crate) fn lease_key(leases: &BTreeMap<String, Lease>, udid: &str) -> Option<String> {
    if leases.contains_key(udid) {
        return Some(udid.to_string());
    }
    leases.keys().find(|k| k.eq_ignore_ascii_case(udid)).cloned()
}

/// Leases the daemon itself holds (`pool --size` holds its new simulators
/// until all are booted): never reported as agents' leases.
pub(crate) fn held_by_daemon(lease: &Lease) -> bool {
    lease.owner_process.as_ref().is_some_and(|p| p.pid == process::current().pid)
}

/// Removes what lease work of this daemon left behind when it was
/// cancelled: claims still preparing, queue tickets, and leases the pool
/// held for itself. Runs only when no lease work is in flight, so nothing
/// it removes belongs to a live request.
pub(crate) fn sweep_orphans() {
    let me = process::current();
    let result = store::with_lock(|s| {
        let before = (s.leases.len(), s.queue.len());
        s.leases.retain(|_, l| {
            let orphan_claim = l.status == LeaseStatus::Preparing && l.preparer.pid == me.pid;
            !(orphan_claim || held_by_daemon(l))
        });
        s.queue.retain(|t| t.process.pid != me.pid);
        (before.0 - s.leases.len(), before.1 - s.queue.len())
    });
    match result {
        Ok((0, 0)) => {}
        Ok((leases, tickets)) => {
            tracing::info!(leases, tickets, "removed lease claims a cancelled request left behind")
        }
        Err(e) => tracing::warn!("could not clean up after a cancelled lease request: {e}"),
    }
}

/// Counts lease work in flight (lease, run, pool). Dropped without
/// [`Work::finish`] (the request was cancelled), it has the last one out
/// sweep the claims left behind.
pub(crate) struct Work<'a> {
    inner: &'a Inner,
    done: bool,
}

impl<'a> Work<'a> {
    pub fn begin(inner: &'a Inner) -> Self {
        inner.state().in_flight += 1;
        Self { inner, done: false }
    }

    pub fn finish(mut self) {
        self.done = true;
    }
}

impl Drop for Work<'_> {
    fn drop(&mut self) {
        let sweep = {
            let mut st = self.inner.state();
            st.in_flight = st.in_flight.saturating_sub(1);
            if !self.done {
                st.orphaned = true;
            }
            let sweep = st.in_flight == 0 && st.orphaned;
            if sweep {
                st.orphaned = false;
            }
            sweep
        };
        if sweep {
            sweep_orphans();
        }
    }
}

/// The leases of one table as the engine last reported them, so leases
/// granted, released or reaped by anyone (a direct-mode CLI included) turn
/// into events.
#[derive(Debug, Default)]
pub(crate) struct Known {
    leases: BTreeMap<String, Lease>,
}

/// What changed in the table since the engine last looked.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct LeaseChanges {
    pub appeared: Vec<Lease>,
    pub ended: Vec<(Lease, LeaseEndReason)>,
}

impl Known {
    pub fn reset(&mut self, leases: &BTreeMap<String, Lease>) {
        self.leases = leases.iter().filter(|(_, l)| !held_by_daemon(l)).map(|(k, v)| (k.clone(), v.clone())).collect();
    }

    pub fn insert(&mut self, lease: Lease) {
        self.leases.insert(lease.udid.clone(), lease);
    }

    /// Forgets a lease the engine ends and reports itself.
    pub fn remove(&mut self, udid: &str) -> Option<Lease> {
        self.leases.remove(udid)
    }

    /// Compares with the table now. New leases count only when no lease
    /// work is in flight (`look_for_new`), so a lease being granted is
    /// reported once, by the request that grants it.
    pub fn update(&mut self, now_leases: &BTreeMap<String, Lease>, look_for_new: bool, now: Date) -> LeaseChanges {
        let mut changes = LeaseChanges::default();
        let gone: Vec<String> = self.leases.keys().filter(|k| !now_leases.contains_key(*k)).cloned().collect();
        for k in gone {
            if let Some(l) = self.leases.remove(&k) {
                let reason = end_reason(&l, now);
                changes.ended.push((l, reason));
            }
        }
        for (k, l) in now_leases {
            if held_by_daemon(l) {
                continue;
            }
            match self.leases.get_mut(k) {
                Some(known) => *known = l.clone(),
                None if look_for_new && l.status == LeaseStatus::Ready => {
                    self.leases.insert(k.clone(), l.clone());
                    changes.appeared.push(l.clone());
                }
                None => {}
            }
        }
        changes
    }
}

/// The lease table now, without reaping (display only).
pub(crate) fn table() -> BTreeMap<String, Lease> {
    store::load().leases
}

/// Now, from the (possibly fake) clock.
pub(crate) fn now() -> Date {
    clock::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unbroken_time_off_counts() {
        let (t0, limit) = (Instant::now(), Duration::from_secs(600));
        let at = |s: u64| t0 + Duration::from_secs(s);
        let off: BTreeSet<String> = ["U".to_string()].into();
        let mut times = OffTimes::default();
        for s in (0..600).step_by(5) {
            assert!(times.due(&off, at(s), limit).is_empty(), "{s} s");
        }
        assert_eq!(times.due(&off, at(600), limit), ["U"]);
        // It started in between: from zero again.
        times.due(&BTreeSet::new(), at(605), limit);
        assert!(times.due(&off, at(610), limit).is_empty());
        // Nobody looked for a long time: it may have run meanwhile.
        assert!(times.due(&off, at(5000), limit).is_empty());
    }
}
