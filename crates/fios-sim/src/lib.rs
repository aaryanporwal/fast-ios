//! simctl, launchctl, slimming, live slimming, process measurement.
#![forbid(unsafe_code)]

pub mod disabled_store;
pub mod learned;
pub mod light_state;
pub mod live_slimmer;
pub mod measure;
pub mod pending_light;
pub mod simctl;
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
        simctl::with_device_set(device_set, simctl::with_boot_timeout(boot_timeout, fut)),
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
