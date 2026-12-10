//! What `status` adds from the lease table: who holds each simulator and
//! for how long, its signed-in environment, how long a free pool simulator
//! has been idle, the Mac's memory, the queue, and the low-memory notice.

use fios_core::Date;
use fios_core::json::date;
use fios_core::model::{LeaseState, LeaseStatus, MemoryNotice, MemoryStatus};
use fios_core::output::{QueuedRequest, SimulatorLease, StatusNotice, StatusOutput};
use fios_host::clock;

use crate::{notice, store, trim};

/// Fills in the lease fields of `out` from `state`. Pure.
pub fn annotate_with(
    out: &mut StatusOutput,
    state: &LeaseState,
    set: &str,
    memory: MemoryStatus,
    notice: Option<MemoryNotice>,
    now: Date,
) {
    let secs = |later: Date, earlier: Date| (later - earlier).num_seconds().max(0);
    for row in &mut out.simulators {
        if let Some(l) = state.leases.get(&row.udid) {
            row.lease = Some(SimulatorLease {
                owner: l.owner.clone(),
                owner_pid: l.owner_process.as_ref().map(|p| i64::from(p.pid)),
                status: match l.status {
                    LeaseStatus::Preparing => "preparing".into(),
                    LeaseStatus::Ready => "ready".into(),
                },
                leased_at: date::format(&l.leased_at),
                held_seconds: secs(now, l.leased_at),
                expires_at: date::format(&l.expires_at),
                remaining_seconds: secs(l.expires_at, now),
            });
        }
        if let Some(d) = state.pool.get(&row.udid).filter(|d| d.device_set == set) {
            row.environment = d.environment.clone();
            if row.lease.is_none() {
                row.idle_seconds = Some(secs(now, trim::free_since(d)));
            }
        }
    }
    out.queue = state
        .queue
        .iter()
        .filter(|t| t.device_set.as_deref().unwrap_or("") == set)
        .enumerate()
        .map(|(i, t)| QueuedRequest {
            position: i as i64 + 1,
            owner: t.owner.clone(),
            waiting_seconds: secs(now, t.enqueued_at),
            waiting_for: t.waiting_for.clone(),
            detail: t.detail.clone(),
            udid: t.udid.clone(),
            environment: t.environment.clone(),
        })
        .collect();
    out.memory = Some(memory);
    out.notice = notice.map(|n| StatusNotice { title: n.title, detail: n.detail });
}

/// [`annotate_with`] on the lease table, memory and notice now.
pub fn annotate(out: &mut StatusOutput) {
    let mut state = store::load();
    store::reap(&mut state);
    annotate_with(out, &state, &crate::current_set(), crate::memory(), notice::current(), clock::now());
}

/// For the text `status`: the holder cell of every leased or pool
/// simulator by UDID, and the annotated output (queue, memory, notice).
pub fn snapshot() -> (std::collections::BTreeMap<String, String>, StatusOutput) {
    let state = {
        let mut s = store::load();
        store::reap(&mut s);
        s
    };
    let udids: std::collections::BTreeSet<String> = state.leases.keys().chain(state.pool.keys()).cloned().collect();
    let rows = udids
        .into_iter()
        .map(|udid| fios_core::output::SimulatorStatus {
            udid: udid.clone(),
            name: udid,
            runtime: String::new(),
            runtime_identifier: String::new(),
            device_type: None,
            state: String::new(),
            slim: false,
            disabled_count: 0,
            profile_name: None,
            processes: None,
            memory_bytes: None,
            lease: None,
            environment: None,
            idle_seconds: None,
        })
        .collect();
    let mut out = StatusOutput::new(None, rows);
    annotate_with(&mut out, &state, &crate::current_set(), crate::memory(), notice::current(), clock::now());
    let cells =
        out.simulators.iter().map(|r| (r.udid.clone(), holder_cell(r))).filter(|(_, c)| !c.is_empty()).collect();
    (cells, out)
}

/// The lines `status` prints under the table: the queue and the notice.
pub fn queue_lines(out: &StatusOutput) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(n) = &out.notice {
        lines.push(n.title.clone());
        if !n.detail.is_empty() {
            lines.push(format!("  {}", n.detail));
        }
    }
    if out.queue.is_empty() {
        return lines;
    }
    lines.push(format!("Waiting for a simulator ({}):", out.queue.len()));
    for q in &out.queue {
        let why = match (&q.waiting_for, &q.detail) {
            (Some(_), Some(d)) => format!(": {d}"),
            _ => String::new(),
        };
        let env = q.environment.as_deref().map(|e| format!(", signed in to {e}")).unwrap_or_default();
        lines.push(format!("  {}. {}{env}, {} s{why}", q.position, q.owner, q.waiting_seconds));
    }
    lines
}

/// "Claude · Fix login, 12 min" for a held simulator, "idle 3 min" for a
/// free pool one, "" otherwise.
pub fn holder_cell(row: &fios_core::output::SimulatorStatus) -> String {
    let env = row.environment.as_deref().map(|e| format!(" [{e}]")).unwrap_or_default();
    if let Some(l) = &row.lease {
        return format!("{}, {}{env}", l.owner, fios_core::units::duration(l.held_seconds as f64));
    }
    match row.idle_seconds {
        Some(s) => format!("free, idle {}{env}", fios_core::units::duration(s as f64)),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fios_core::model::{Lease, LeaseTicket, PoolDevice, ProcessRef};
    use fios_core::output::SimulatorStatus;

    fn row(udid: &str) -> SimulatorStatus {
        SimulatorStatus {
            udid: udid.into(),
            name: udid.into(),
            runtime: "iOS 27.0".into(),
            runtime_identifier: "r".into(),
            device_type: None,
            state: "Booted".into(),
            slim: true,
            disabled_count: 5,
            profile_name: None,
            processes: Some(40),
            memory_bytes: Some(700 << 20),
            lease: None,
            environment: None,
            idle_seconds: None,
        }
    }

    #[test]
    fn status_shows_holder_age_environment_idle_time_and_the_queue() {
        let now = clock::now();
        let p = ProcessRef { pid: 42, start_time: 1.0, name: "claude".into() };
        let mut state = LeaseState::default();
        let pool = |udid: &str, env: Option<&str>| PoolDevice {
            udid: udid.into(),
            name: udid.into(),
            device_set: String::new(),
            runtime: "r".into(),
            device_type: "d".into(),
            created_at: now - chrono::Duration::minutes(30),
            adopted: false,
            draining: false,
            idle_since: Some(now - chrono::Duration::minutes(3)),
            environment: env.map(str::to_string),
        };
        state.pool.insert("A".into(), pool("A", Some("staging")));
        state.pool.insert("B".into(), pool("B", None));
        state.leases.insert(
            "A".into(),
            Lease {
                udid: "A".into(),
                owner: "Claude · Fix login".into(),
                owner_process: Some(p.clone()),
                preparer: p.clone(),
                device_set: String::new(),
                leased_at: now - chrono::Duration::minutes(12),
                expires_at: now + chrono::Duration::minutes(18),
                profile_name: "auto".into(),
                status: LeaseStatus::Ready,
            },
        );
        let mut t = LeaseTicket::new(
            "T".into(),
            p,
            "claude[7]".into(),
            now - chrono::Duration::seconds(40),
            Some(String::new()),
        );
        t.waiting_for = Some("memory".into());
        t.detail = Some("memory pressure is warning".into());
        t.environment = Some("staging".into());
        state.queue.push(t);
        let mut out = StatusOutput::new(None, vec![row("A"), row("B"), row("C")]);
        let mem = MemoryStatus { available_mb: 900, total_mb: 24_576, pressure: "warning".into() };
        annotate_with(&mut out, &state, "", mem, None, now);

        let a = &out.simulators[0];
        let l = a.lease.as_ref().unwrap();
        assert_eq!((l.owner.as_str(), l.held_seconds, l.owner_pid), ("Claude · Fix login", 720, Some(42)));
        assert_eq!(a.environment.as_deref(), Some("staging"));
        assert_eq!(a.idle_seconds, None);
        assert_eq!(holder_cell(a), "Claude · Fix login, 12 min [staging]");
        assert_eq!(out.simulators[1].idle_seconds, Some(180));
        assert_eq!(holder_cell(&out.simulators[1]), "free, idle 3 min");
        assert_eq!(holder_cell(&out.simulators[2]), "", "not a pool simulator");
        assert_eq!(out.queue.len(), 1);
        assert_eq!(out.queue[0].waiting_seconds, 40);
        assert_eq!(
            queue_lines(&out),
            vec![
                "Waiting for a simulator (1):".to_string(),
                "  1. claude[7], signed in to staging, 40 s: memory pressure is warning".to_string()
            ]
        );
        let v = fios_core::json::to_value(&out).unwrap();
        assert_eq!(v["memory"]["pressure"], "warning");
        assert_eq!(v["simulators"][0]["lease"]["owner"], "Claude · Fix login");
        assert!(v["simulators"][2]["lease"].is_null());
    }
}
