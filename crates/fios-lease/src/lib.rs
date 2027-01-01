//! Simulator pool and leases: admission by memory, the first-come queue,
//! idle trimming, slim templates and the warm pool. State lives in
//! `leases.json` (and `templates.json`, `pool.json`) under flock, so direct
//! mode (several CLI and MCP processes at once) keeps working exactly as
//! with the Swift releases.
//!
//! # Modules (Swift source in brackets)
//!
//! - [`store`] (LeaseState.swift, LeaseStore+Read.swift): `path`, `load`,
//!   `save`, `with_lock`, `try_with_lock`, `reap`, `read_only`,
//!   `pool_status`. The data types are `fios_core::model::{LeaseState,
//!   Lease, PoolDevice, LeaseTicket, ProcessRef}`; liveness is
//!   `fios_host::process::{is_alive, owner_ancestor}` (LeaseSystem.swift).
//! - [`manager`] (LeaseManager.swift): `lease(&LeaseRequest, log) ->
//!   Result<LeaseResult, LeaseError>`, `release(udid, shutdown, log) ->
//!   Result<bool>`, `list() -> Result<LeaseListing>`, `trim_idle(log) ->
//!   Vec<Decision>` (auto mode calls it), `trim_idle_with`, `retire`,
//!   `is_adopted`, `resolve_target(runtime, device_type)`, `pick_target`,
//!   `admission`, `wait_limit`, `refusal`, `warm_size`, `with_warm_size`,
//!   `with_wait_log`, `max_attempts`, `numeric_cmp`. A refusal is
//!   [`manager::LeaseRefusal`]; it converts into `FiosError::Coded` with
//!   code `memory_pressure` or `queue_timeout` and the fields Swift's
//!   `JSONOutput.error` added (`nextStep`, `reason`, `waitedSeconds`,
//!   `memory`, `simulators`, `largestApps`).
//! - [`trim`] (PoolTrim.swift): `Reason`, `Decision`, `free_since`,
//!   `candidates`, `decide`, `idle_limit`, `describe`.
//! - [`leftovers`]: `sweep`, `sweep_hourly` (the helper calls it),
//!   `decide`, `delete_after`, `is_pool_name`.
//! - [`pool`] (Pool.swift): `PoolConfig` (`pool.json`), `PoolOutput`,
//!   `set(size, profile, runtime, device_type, policy, timeout,
//!   idle_minutes, log)`.
//! - [`templates`] (Templates.swift): `TemplateRecord`, `TemplateState`,
//!   `TemplateOutput`, `TemplatesOutput`, `output()`, `key`, `name`,
//!   `with_lock`, `ready`, `make_device`, `build`, `remove`, `list`,
//!   `schedule_build`, `enabled`.
//! - [`output`] (MCPTools+Lease.swift): `LeaseToolOutput`,
//!   `ReleaseToolOutput`, `LeasesToolOutput` and their rows.
//! - [`commands`] (FastIOSCommands lease part, the pool tool):
//!   `LeaseInput`, `lease_request`, `lease`, `release`, `leases`,
//!   `PoolInput`, `pool`, `memory_wait`, `policy_for`.
//!
//! What the CLI, MCP and daemon wiring call:
//!
//! ```text
//! commands::lease(&LeaseInput, log)        -> Result<LeaseToolOutput>
//! commands::release(udid, shutdown, log)   -> Result<ReleaseToolOutput>
//! commands::leases()                       -> Result<LeasesToolOutput>
//! commands::pool(&PoolInput, log)          -> Result<PoolOutput>
//! templates::output()                      -> TemplatesOutput   (template --json)
//! templates::build(runtime, device_type, log) / templates::remove(...)
//! manager::resolve_target(runtime, device_type)
//! manager::trim_idle(log)                  (auto mode, the daemon's timer)
//! ```
//!
//! Each runs on the caller's device set (`fios_sim::simctl::with_device_set`).
//!
//! # Warm pool and templates
//!
//! Swift already cloned new pool simulators from a golden shut-down light
//! simulator (`simctl clone` of the template, see [`templates`]), falling
//! back to `simctl create` and building the template in the background
//! after the first cold lease. The port keeps that exactly, so output and
//! timings match. The background build is the one detached process
//! (`fast-ios template --build`, started with
//! `fios_host::shell::spawn_detached`) because it must outlive a CLI call.
//! Design note for the daemon wave: the daemon should own template builds
//! as one of its own tasks (cancellable with the daemon, one per key) and
//! clone ahead of demand so the warm pool refills from the template while
//! idle, instead of a detached CLI process; leases.json can then become the
//! daemon's in-memory table, written through for direct-mode readers.
//!
//! # Tests
//!
//! Memory readings go through [`memory`], which a test pins with
//! [`with_memory`]; simctl is faked with `fios_host::shell::with_spawner`;
//! the state folder is `fios_host::paths::override_state_dir`.
#![forbid(unsafe_code)]

pub mod commands;
pub mod leftovers;
pub mod manager;
pub mod notice;
pub mod output;
pub mod pool;
pub mod reclaim;
pub mod session;
pub mod status;
pub mod store;
pub mod templates;
pub mod trim;

#[cfg(test)]
mod tests;

use std::future::Future;

use fios_core::model::MemoryStatus;

pub use fios_sim::Log;
pub use manager::{LeaseError, LeaseRefusal, LeaseRequest, LeaseResult, Source};
pub use pool::{PoolConfig, PoolOutput};
pub use trim::{Decision, Reason};

tokio::task_local! {
    static MEMORY: MemoryStatus;
}

/// Runs `fut` with [`memory`] answering `status` (tests; a daemon that
/// samples memory itself).
pub async fn with_memory<F: Future>(status: MemoryStatus, fut: F) -> F::Output {
    MEMORY.scope(status, fut).await
}

/// The Mac's memory now: `fios_host::memory::status()`, unless pinned with
/// [`with_memory`].
pub fn memory() -> MemoryStatus {
    MEMORY.try_with(Clone::clone).unwrap_or_else(|_| fios_host::memory::status())
}

/// The device set leases are keyed by: the custom set, or "" for the
/// default set.
pub fn current_set() -> String {
    fios_sim::simctl::device_set().unwrap_or_default()
}
