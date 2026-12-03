//! A deterministic fake Mac: scripted simctl, launchctl, clock and files for tests.
//!
//! - [`sim`]: [`sim::FakeSim`], a device set in memory behind
//!   `fios_host::shell::with_spawner` that answers simctl as the real tool
//!   does (list, create, clone, boot, shutdown, delete, launchctl).
#![forbid(unsafe_code)]

pub mod sim;

pub use sim::FakeSim;
