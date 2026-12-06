//! What the daemon knows, as clients see it: simulators, leases, memory.
//! Shared by responses, the subscribe snapshot and events.

use fios_core::Date;
use fios_core::model::{Lease, MemoryStatus, PoolDevice, ProcessRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::handshake::ClientKind;
use crate::mirror::{LeaseSchema, PoolDeviceSchema};

/// One simulator in the daemon's world model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorView {
    pub udid: String,
    pub name: String,
    /// simctl's state: "Booted", "Shutdown", "Booting", "Shutting Down".
    pub state: String,
    #[serde(default = "yes")]
    pub is_available: bool,
    /// "com.apple.CoreSimulator.SimRuntime.iOS-27-0"
    pub runtime_identifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_type_identifier: Option<String>,
    /// The device set folder; None is the default set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    /// Light (services off), full, or None while not known yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<bool>,
    /// Services turned off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_count: Option<usize>,
    /// fast-ios created it for leasing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_pool: bool,
    /// Owner of the lease on it, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leased_by: Option<String>,
    /// Memory of its processes at the last sample, in MB.
    #[serde(rename = "memoryMB", default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processes: Option<u32>,
}

fn yes() -> bool {
    true
}

impl SimulatorView {
    pub fn is_booted(&self) -> bool {
        self.state == "Booted"
    }

    pub fn from_device(d: &fios_core::model::SimDevice, device_set: Option<String>) -> Self {
        Self {
            udid: d.udid.clone(),
            name: d.name.clone(),
            state: d.state.clone(),
            is_available: d.is_available,
            runtime_identifier: d.runtime_identifier.clone(),
            device_type_identifier: d.device_type_identifier.clone(),
            device_set,
            light: None,
            disabled_count: None,
            from_pool: false,
            leased_by: None,
            memory_mb: None,
            processes: None,
        }
    }
}

/// What ends a lease besides release and its time to live, as the daemon
/// recorded it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum BoundTo {
    /// Ends when this daemon connection closes.
    Connection {
        connection: u64,
        client: ClientKind,
        /// The client process, so the lease can fall back to its lifetime
        /// if the daemon restarts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        process: Option<ProcessRef>,
    },
    /// Ends when this process exits.
    Process { process: ProcessRef },
    /// Ends only by release or time to live.
    Ttl,
}

/// A lease with what the daemon knows about who holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseView {
    #[schemars(with = "LeaseSchema")]
    pub lease: Lease,
    pub bound_to: BoundTo,
    /// Seconds until the time to live passes (0 when it has).
    pub remaining_seconds: i64,
    /// The simulator's name, when it still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The warm pool's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolConfig {
    /// Free booted simulators to keep warm.
    pub size: u32,
    /// Minutes a free, running pool simulator is kept; None means 30.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self { size: 1, idle_minutes: None }
    }
}

/// Everything a client needs to draw the current state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorldSnapshot {
    pub simulators: Vec<SimulatorView>,
    pub leases: Vec<LeaseView>,
    #[schemars(with = "Vec<PoolDeviceSchema>")]
    pub pool: Vec<PoolDevice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryStatus>,
    /// When simctl was last read; None before the first scan.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "fios_core::json::date::iso_opt")]
    #[schemars(with = "Option<String>")]
    pub refreshed_at: Option<Date>,
}
