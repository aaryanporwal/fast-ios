//! `leases.json` beside state.json, guarded by flock(2) on `leases.lock` so
//! several agents can call fast-ios at once (Swift's `LeaseStore`). The
//! lock is held only while reading, deciding and writing, never across a
//! boot. The format is [`fios_core::model::LeaseState`], unchanged from the
//! Swift releases.

use std::collections::BTreeSet;
use std::path::PathBuf;

use fios_core::FiosError;
use fios_core::model::{AdmissionPolicy, Lease, LeaseState};
use fios_host::{clock, fsx, paths, process};

use crate::trim;

/// `<state folder>/leases.json`
pub fn path() -> PathBuf {
    paths::state_file("leases.json")
}

/// `<state folder>/leases.lock`
pub fn lock_path() -> PathBuf {
    paths::state_file("leases.lock")
}

/// The lease table; empty when the file is missing or unreadable.
pub fn load() -> LeaseState {
    fsx::read_json(&path()).unwrap_or_default()
}

/// Writes the table atomically (sorted, pretty, ISO 8601 dates).
pub fn save(state: &LeaseState) -> Result<(), FiosError> {
    fsx::write_json_pretty(&path(), state)
}

/// Runs `body` on the table under the lock and writes the result back.
pub fn with_lock<T>(body: impl FnOnce(&mut LeaseState) -> T) -> Result<T, FiosError> {
    try_with_lock(|state| Ok(body(state)))
}

/// [`with_lock`] for a body that can fail: on an error nothing is written.
pub fn try_with_lock<T>(body: impl FnOnce(&mut LeaseState) -> Result<T, FiosError>) -> Result<T, FiosError> {
    fsx::with_lock(&lock_path(), || {
        let mut state = load();
        let out = body(&mut state)?;
        save(&state)?;
        Ok(out)
    })
}

/// [`LeaseState::reap`] with the real clock and process table.
pub fn reap(state: &mut LeaseState) -> Vec<Lease> {
    state.reap(clock::now(), process::is_alive)
}

/// The current leases, read without taking the lock, for display only.
/// Leases whose holder has exited are left out, as a reap would drop them.
pub fn read_only() -> std::collections::BTreeMap<String, Lease> {
    let mut state = load();
    reap(&mut state);
    state.leases
}

/// Why the last lease on `udid` ended, when its simulator had stayed off and
/// nobody has leased it since.
pub fn stopped_lease(udid: &str) -> Option<String> {
    let mut state = load();
    reap(&mut state);
    state.stopped_lease(udid).map(fios_core::model::StoppedLease::message)
}

/// Tells an agent that still works on `udid` that its lease has ended.
pub fn note_stopped_lease(udid: Option<&str>, log: fios_sim::Log<'_>) {
    if let Some(message) = udid.and_then(stopped_lease) {
        log(&format!("Note: {message}"));
    }
}

/// One line per pool simulator of the current set, for display only:
/// changes nothing (the trim itself runs in `leases`, `release` and the
/// helper). `booted`: the UDIDs simctl reports booted.
pub fn pool_status(booted: &BTreeSet<String>) -> Vec<String> {
    let mut state = load();
    reap(&mut state);
    let pool: Vec<_> = state.pool.values().cloned().collect();
    let leased: BTreeSet<String> = state.leases.keys().cloned().collect();
    trim::describe(
        &pool,
        &leased,
        booted,
        &crate::current_set(),
        &crate::memory(),
        &AdmissionPolicy::default(),
        crate::manager::warm_size(),
        trim::idle_limit(),
        clock::now(),
    )
}
