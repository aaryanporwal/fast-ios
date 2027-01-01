//! The warm pool (Swift's `Pool` and `PoolConfig`): keeps `size` slim
//! simulators booted and free, so the next `run` or `lease` only installs
//! and launches. Every boot goes through [`crate::manager::lease`], so the
//! same memory admission applies: a boot that would overcommit memory is
//! not made.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;

use fios_core::FiosError;
use fios_core::model::{AdmissionPolicy, MemoryStatus, SlimProfile};
use fios_host::{fsx, paths, sys};
use fios_sim::{Log, simctl};
use serde::{Deserialize, Serialize};

use crate::manager::{self, LeaseError, LeaseRequest, Source};

/// `pool.json`: how many free, booted pool simulators to keep warm
/// (`fast-ios pool --size`), for how long (`--idle`), and when stopped ones
/// are deleted (`--delete-after`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolConfig {
    /// 1 when never set.
    #[serde(default = "one")]
    pub size: i64,
    /// Minutes a free, running pool simulator is kept before it is shut
    /// down; None means 30.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<i64>,
    /// Days a stopped pool simulator nobody uses is kept before the helper
    /// deletes it ([`crate::leftovers`]); 0 keeps them all, None means 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_after_days: Option<i64>,
}

fn one() -> i64 {
    1
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self { size: 1, idle_minutes: None, delete_after_days: None }
    }
}

impl PoolConfig {
    /// `<state folder>/pool.json`
    pub fn path() -> PathBuf {
        paths::state_file("pool.json")
    }

    /// The saved config, or the defaults.
    pub fn load() -> Self {
        fsx::read_json(&Self::path()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), FiosError> {
        fsx::write_atomic(&Self::path(), fios_core::json::to_string(self)?.as_bytes())
    }
}

/// `pool --json` and the MCP `pool` tool.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolOutput {
    pub schema_version: i64,
    /// The warm size now in force.
    pub size: i64,
    /// Free booted pool simulators of this device set after the call.
    pub free: Vec<String>,
    /// Simulators this call booted (created or started).
    pub booted: Vec<String>,
    /// Why the pool is short of `size`, or null when it is full.
    pub short_because: Option<String>,
    pub memory: MemoryStatus,
    pub log: Vec<String>,
}

/// Sets the warm size (and the idle limit when given), then boots up to
/// `size` simulators, holding leases on them until all are in hand (a free
/// booted simulator would otherwise be handed back by every lease call),
/// then releases them warm. `timeout`: seconds each boot may wait for
/// memory or the queue.
#[allow(clippy::too_many_arguments)]
pub async fn set(
    size: i64,
    profile: &SlimProfile,
    runtime: Option<&str>,
    device_type: Option<&str>,
    policy: &AdmissionPolicy,
    timeout: f64,
    idle_minutes: Option<i64>,
    log: Log<'_>,
) -> Result<PoolOutput, FiosError> {
    let collected = Mutex::new(Vec::<String>::new());
    let both = |line: &str| {
        collected.lock().unwrap_or_else(|e| e.into_inner()).push(line.to_string());
        log(line);
    };
    let mut config = PoolConfig::load();
    config.size = size;
    if let Some(m) = idle_minutes {
        config.idle_minutes = Some(m);
    }
    config.save()?;

    let mut held: Vec<String> = Vec::new();
    let mut booted: Vec<String> = Vec::new();
    let mut short: Option<String> = None;
    for _ in 0..size.max(0) {
        let mut req = LeaseRequest::new(profile.clone());
        req.runtime = runtime.map(str::to_string);
        req.device_type = device_type.map(str::to_string);
        req.policy = policy.clone();
        req.memory_wait = timeout;
        req.queue_wait = timeout;
        req.owner = Some("fast-ios pool".into());
        req.owner_pid = Some(sys::getpid());
        req.ttl = 600.0;
        match manager::lease(&req, &both).await {
            Ok(r) => {
                if r.source != Source::ReusedBooted {
                    booted.push(r.udid.clone());
                }
                held.push(r.udid);
            }
            Err(LeaseError::Refused(refusal)) => {
                both(&format!("stopping at {} of {size}: {}", held.len(), refusal.detail));
                short = Some(refusal.detail);
                break;
            }
            Err(LeaseError::Failed(e)) => {
                // Swift released nothing here; release what is held so the
                // pool is not left leased to this call.
                for udid in &held {
                    let _ = manager::release(udid, false, &both).await;
                }
                return Err(e);
            }
        }
    }
    for udid in &held {
        let _ = manager::release(udid, false, &both).await;
    }
    manager::trim_idle(&both).await;

    let listing = manager::list().await?;
    let devices = simctl::list_devices().await?;
    let booted_now: BTreeSet<&str> = devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.as_str()).collect();
    let set = crate::current_set();
    let leased: BTreeSet<&str> = listing.leases.iter().map(|l| l.udid.as_str()).collect();
    let free = listing
        .pool
        .iter()
        .filter(|d| d.device_set == set && booted_now.contains(d.udid.as_str()) && !leased.contains(d.udid.as_str()))
        .map(|d| d.udid.clone())
        .collect();
    let log_lines = collected.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Ok(PoolOutput {
        schema_version: fios_core::SCHEMA_VERSION,
        size,
        free,
        booted,
        short_because: short,
        memory: crate::memory(),
        log: log_lines,
    })
}
