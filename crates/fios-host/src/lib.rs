//! Host access for fast-ios: running tools (with real cancellation), the
//! process table, memory, paths, atomic files and locks, and the clock.
//!
//! Engine code never calls `std::process::Command` or `tokio::process`
//! directly: it goes through [`shell::run`], so tests can swap in a fake Mac
//! (fios-fake) with [`shell::with_spawner`].

pub mod clock;
pub mod fsx;
pub mod memory;
pub mod paths;
pub mod process;
pub mod shell;
pub mod sys;

pub use shell::{Cmd, ShellResult, run, xcrun};
