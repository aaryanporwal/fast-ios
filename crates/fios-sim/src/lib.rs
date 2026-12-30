//! simctl, launchctl, slimming, live slimming, process measurement.
//!
//! Every tool runs through `fios_host::shell` (so tests fake it with
//! `with_spawner`); the process table and memory come from
//! `fios_host::{process, memory}`, never `ps` or `top`.
//!
//! # Public API
//!
//! Simulators:
//! - [`simctl`] - the device set (`with_device_set`,
//!   `with_default_device_set`, `use_device_set`, `resolve_device_set`, `device_set`,
//!   `FASTIOS_DEVICE_SET`), `simctl`/`simctl_unchecked`/
//!   `command`, `list_devices`, `resolve`, `device`, `boot_and_wait`
//!   (`with_boot_timeout`; a failure is `FiosError::Boot`),
//!   `shutdown_and_wait`, `print_disabled`, `live_disabled`,
//!   `launchctl_disable`, `runtime_root`.
//! - [`measure`] - `many`, `detailed`, `boot_age`, `launchd_pid`, `tree`.
//! - [`sim_health`] - `with_replacement`, `AttemptError`,
//!   `BootFailureContext`, `PoolExhausted`, `ReplacementError`,
//!   `MemorySampler`, plus the core rules.
//! - [`simulator_window`] - `plan`, `show`, `simulator_app_installed`.
//! - [`privacy`] - `grant`, plus the core names and checks.
//!
//! Slimming:
//! - [`disabled_store`] - the overrides file of each simulator: `path`,
//!   `read`, `disabled_labels`, `apply`, `pending_change`, `write`, `remove`.
//! - [`slimmer`] - `slim`, `restore`, `apply_live`, `not_honoured`,
//!   `SlimResult`.
//! - [`live_slimmer`] - `turn_off`, `make_light`, `launchctl`, `CONCURRENCY`.
//! - [`light_state`] - `is_light`.
//! - [`pending_light`] - `load`, `add`, `clear`, `apply_stopped`.
//! - [`service_map`] - `load(runtime)`, `load_root`.
//!
//! State:
//! - [`state_store`] - state.json: `load`, `update`, `record`, `forget`.
//! - [`learned`] - learned.json, read-only: `all`, `for_bundle`, `for_app`.
//! - [`savings`] - stock-baselines.json `load`/`save`/`record`, `observe`.
//! - [`memory_advice`] - `current`, `running_apps`, `largest_apps`,
//!   `other_simulators`.
//! - [`agent_ids`] - the helper's label, plist and log (`AgentPaths`),
//!   `MENU_BAR_PROCESS`.
//! - [`leftovers`] - `find`, `find_in`, `remove_files`.
//!
//! Commands:
//! - [`commands`] - `resolve_profile`, `status`, `profile`, `slim`,
//!   `slim_with_log`, `off`, `off_with_log`,
//!   `measure`, `catalog`.
//!
//! Helpers: [`Log`], [`spawn_scoped`], [`joined`].
#![forbid(unsafe_code)]

pub mod agent_ids;
pub mod commands;
pub mod disabled_store;
pub mod displays;
pub mod fold;
pub mod helpers;
pub mod learned;
pub mod leftovers;
pub mod light_state;
pub mod live_slimmer;
pub mod measure;
pub mod memory_advice;
pub mod pending_light;
pub mod privacy;
pub mod savings;
pub mod service_map;
pub mod sim_health;
pub mod simctl;
pub mod simulator_window;
pub mod slimmer;
pub mod state_store;

#[cfg(test)]
mod testutil;

use std::future::Future;

use tokio::task::{JoinError, JoinSet};

/// A progress line sink: the user-facing lines a long operation reports.
pub type Log<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Spawns `fut` on `set` inside the caller's task scope: the shell spawner
/// ([`fios_host::shell::with_spawner`]), the device set
/// ([`simctl::with_device_set`]) and the boot timeout
/// ([`simctl::with_boot_timeout`]). Task-local values do not reach a
/// spawned task on their own.
pub fn spawn_scoped<T, F>(set: &mut JoinSet<T>, fut: F)
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let spawner = fios_host::shell::current();
    let device_set = simctl::device_set_override();
    let boot_timeout = simctl::boot_timeout();
    set.spawn(fios_host::shell::with_spawner(
        spawner,
        simctl::with_device_set_override(device_set, simctl::with_boot_timeout(boot_timeout, fut)),
    ));
}

/// The value of a finished [`JoinSet`] task; a panic in the task is resumed
/// here.
pub fn joined<T>(result: Result<T, JoinError>) -> T {
    match result {
        Ok(v) => v,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => panic!("task cancelled: {e}"),
    }
}
