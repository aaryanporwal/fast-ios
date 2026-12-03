//! A deterministic fake Mac for tests.
//!
//! [`FakeMac`] implements `fios_host::shell::Spawner`: install it with
//! [`FakeMac::scope`] (or `fios_host::shell::with_spawner(mac.spawner(), …)`)
//! and every `fios_host::shell::run` inside answers from the fake instead of
//! spawning a process. It models:
//!
//! - **simctl**: `list devices|runtimes|devicetypes -j`, `create`, `clone`,
//!   `boot`, `bootstatus`, `shutdown`, `delete`, `erase`, `spawn … launchctl
//!   print|print-disabled|list|disable|enable|bootout|bootstrap`, `spawn …
//!   log stream`, `privacy`, `io … screenshot`, `install`, `uninstall`,
//!   `launch`, `terminate`, `listapps`, `get_app_container`, `openurl`, with
//!   `--set <path>`. Output shapes, messages and exit statuses follow what
//!   the Swift fast-ios parsed from the real tool.
//! - **launchd inside each simulator**: jobs from the runtime's plists,
//!   loaded at boot unless `disabled.plist` turns them off; launchd_sim
//!   keeps its own copy of the overrides and writes it back on every
//!   enable/disable.
//! - **the host's launchctl** (`gui/<uid>`): bootstrap, bootout, print,
//!   list, kickstart of LaunchAgents read from their plist files.
//! - **xcodebuild**: build, build-for-testing, test-without-building, with
//!   delays and destination checks.
//! - **ps, pgrep, top, footprint**: the process tree of booted simulators.
//!
//! Files are real, under a temporary root (see [`world`]), so code reading
//! device folders, `disabled.plist` or runtime job plists sees a Mac.
//!
//! Time: every delay is a tokio sleep. Under
//! `#[tokio::test(start_paused = true)]` a 25 s build costs nothing and
//! timeouts fire in order. [`clock::ManualClock`] and [`clock::TokioClock`]
//! implement `fios_host::clock::Clock`.
//!
//! Faults: scripted with [`FakeMac::on`] / [`faults::Trigger`] (fail, hang,
//! delay, delete the simulator before or during the run, wipe
//! /private/var/tmp, restart the Mac), counted ([`FakeMac::fail_boots`],
//! [`FakeMac::hang_boots`]), or random from the seed
//! ([`faults::RandomFaults`]). [`scenario`] generates whole reproducible
//! sequences from a seed.
#![forbid(unsafe_code)]

pub mod catalog;
pub mod clock;
pub mod faults;
mod host;
pub mod scenario;
pub mod sim;
mod simctl;
pub mod spawner;
pub mod timings;
pub mod world;
mod xcodebuild;

pub use clock::{ManualClock, TokioClock};
pub use faults::{Action, Matcher, RandomFaults, Target, Trigger};
pub use host::FAKE_UID;
pub use scenario::{Scenario, ScenarioConfig, Step, Trace};
pub use sim::FakeSim;
pub use simctl::{PRIVACY_SERVICES, TINY_PNG};
pub use spawner::{Call, FakeMac, FakeMacBuilder};
pub use timings::Timings;
pub use world::{DeviceInfo, ToolError, WorldSnapshot};
