//! How long the fake's tools take. Every wait is a tokio sleep, so under
//! `start_paused = true` they cost no real time but keep their order.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timings {
    /// From `simctl boot` until `bootstatus` reports the boot finished.
    pub boot: Duration,
    /// Any simctl call.
    pub simctl: Duration,
    /// `xcodebuild build-for-testing`.
    pub build_for_testing: Duration,
    /// `xcodebuild test-without-building`.
    pub test_without_building: Duration,
    /// `xcodebuild build`.
    pub build: Duration,
    /// `simctl io screenshot`.
    pub screenshot: Duration,
}

impl Default for Timings {
    /// Roughly what an M-series Mac shows.
    fn default() -> Self {
        Self {
            boot: Duration::from_secs(8),
            simctl: Duration::from_millis(40),
            build_for_testing: Duration::from_secs(25),
            test_without_building: Duration::from_secs(6),
            build: Duration::from_secs(30),
            screenshot: Duration::from_millis(300),
        }
    }
}

impl Timings {
    /// Every tool answers at once: for tests that only care about state.
    pub fn instant() -> Self {
        Self {
            boot: Duration::ZERO,
            simctl: Duration::ZERO,
            build_for_testing: Duration::ZERO,
            test_without_building: Duration::ZERO,
            build: Duration::ZERO,
            screenshot: Duration::ZERO,
        }
    }
}
