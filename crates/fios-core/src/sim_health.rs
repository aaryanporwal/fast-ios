//! The pool's rules for slow and broken simulators, as pure data and
//! functions. The retry loop and the error types that carry a simulator are
//! in `fios_sim::sim_health`.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::model::MemoryStatus;

/// A pool simulator that failed to become usable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BootFailure {
    /// `bootstatus` did not finish within the timeout.
    TimedOut { seconds: u64 },
    /// `simctl boot`/`bootstatus` exited with an error.
    BootFailed(String),
    /// Booted, but launchd inside it did not answer.
    NotResponding(String),
}

impl BootFailure {
    /// Short machine-readable reason for JSON.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::TimedOut { .. } => "boot-timeout",
            Self::BootFailed(_) => "boot-failed",
            Self::NotResponding(_) => "not-responding",
        }
    }
}

impl fmt::Display for BootFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut { seconds } => write!(f, "did not finish booting within {seconds} s"),
            Self::BootFailed(m) => write!(f, "failed to boot: {m}"),
            Self::NotResponding(m) => write!(f, "booted but launchd did not answer: {m}"),
        }
    }
}

impl std::error::Error for BootFailure {}

/// One simulator a lease gave up on and what was done with it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Replacement {
    pub udid: String,
    /// "boot-timeout", "boot-failed" or "not-responding".
    pub reason: String,
    pub detail: String,
    /// Deleted because fast-ios created it; else only dropped from the pool.
    pub deleted: bool,
}

/// `FASTIOS_BOOT_TIMEOUT` (seconds), else 180.
pub fn default_base() -> f64 {
    std::env::var("FASTIOS_BOOT_TIMEOUT").ok().and_then(|v| v.parse().ok()).unwrap_or(180.0)
}

/// Boot timeout for one simulator, in seconds: `base` when memory is fine,
/// longer when the Mac is paging, since a fixed deadline fails on busy Macs.
/// Capped at 15 minutes.
pub fn boot_timeout(memory: &MemoryStatus, base: f64) -> f64 {
    let mut t = base;
    match memory.pressure.as_str() {
        "critical" => t *= 3.0,
        "warning" => t *= 2.0,
        _ => {}
    }
    // Less than 2 GB available: boots page; allow another half.
    if memory.available_mb < 2048 {
        t *= 1.5;
    }
    t.min(900.0)
}

/// Whether to delete a failed simulator. Only simulators fast-ios created
/// are deleted; one that existed before (`adopted`) is shut down and dropped
/// from the pool, never deleted.
pub fn should_delete(adopted: bool) -> bool {
    !adopted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(pressure: &str, available_mb: i64) -> MemoryStatus {
        MemoryStatus { available_mb, total_mb: 24576, pressure: pressure.into() }
    }

    /// Boot timeout grows with memory pressure and low memory, capped at 15 min.
    #[test]
    fn boot_timeout_rules() {
        assert_eq!(boot_timeout(&memory("normal", 8000), 120.0), 120.0);
        assert_eq!(boot_timeout(&memory("warning", 8000), 120.0), 240.0);
        assert_eq!(boot_timeout(&memory("critical", 8000), 120.0), 360.0);
        assert_eq!(boot_timeout(&memory("normal", 1500), 120.0), 180.0);
        assert_eq!(boot_timeout(&memory("critical", 500), 300.0), 900.0);
    }

    /// Only simulators fast-ios created are deleted.
    #[test]
    fn delete_rule() {
        assert!(should_delete(false));
        assert!(!should_delete(true));
    }

    /// A boot failure maps to a stable JSON reason.
    #[test]
    fn reasons() {
        assert_eq!(BootFailure::TimedOut { seconds: 1 }.reason(), "boot-timeout");
        assert_eq!(BootFailure::BootFailed("x".into()).reason(), "boot-failed");
        assert_eq!(BootFailure::NotResponding("x".into()).reason(), "not-responding");
        assert_eq!(BootFailure::TimedOut { seconds: 180 }.to_string(), "did not finish booting within 180 s");
    }
}
