//! The event stream: what happened, pushed to subscribers as it happens.
//! `fast-ios events --json` prints one [`EventEnvelope`] per line.
//!
//! ```json
//! {"at":"2026-12-03T05:08:05.120Z","event":{"name":"iPhone 18 Pro","type":"simulator_booted","udid":"…"},"seq":12}
//! ```

use fios_core::Date;
use fios_core::model::MemoryStatus;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::view::{BoundTo, PoolConfig, SimulatorView};

/// One event, numbered. `seq` grows by one per event within a daemon
/// instance (`Welcome::instance`); a gap means the subscriber lagged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventEnvelope {
    pub seq: u64,
    #[serde(with = "fios_core::json::date::iso_millis")]
    #[schemars(with = "String")]
    pub at: Date,
    pub event: Event,
}

/// Why a simulator was made light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SlimReason {
    /// A new simulator, before its first start (the device-set watcher).
    NewDevice,
    /// Its overrides were gone (macOS empties /private/var/tmp at restart).
    RestoreLost,
    /// It was running full; made light in place.
    Live,
    /// It was running when auto mode turned on, and has stopped since.
    Pending,
    /// A client asked (`slim`, `lease`, `run`).
    Requested,
    #[serde(other)]
    Other,
}

/// What a repair attempt came to (Healer's event names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RepairOutcome {
    Repaired,
    RepairFailed,
    CapReached,
    Ignored,
    #[serde(other)]
    Other,
}

/// Why a lease ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LeaseEndReason {
    Released,
    Expired,
    OwnerExited,
    /// The connection it was bound to closed (a crashed agent).
    ConnectionClosed,
    /// The fast-ios process preparing it died mid-boot.
    PreparerDied,
    /// The simulator was deleted.
    SimulatorGone,
    /// The simulator had been off for too long.
    SimulatorOff,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// Memory of one booted simulator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorMemory {
    pub udid: String,
    pub processes: u32,
    pub bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Event {
    DaemonStarted {
        version: String,
        pid: i32,
        instance: String,
    },
    DaemonStopping {
        reason: String,
    },
    /// A simulator showed up (created, cloned, or first seen).
    SimulatorAppeared {
        simulator: SimulatorView,
    },
    /// A simulator was deleted.
    SimulatorRemoved {
        udid: String,
        name: String,
    },
    SimulatorBooted {
        udid: String,
        name: String,
    },
    SimulatorShutDown {
        udid: String,
        name: String,
        /// fast-ios or a client asked for it.
        expected: bool,
    },
    /// It stopped without anyone asking.
    SimulatorCrashed {
        udid: String,
        name: String,
        detail: String,
    },
    /// Any other change to what the daemon knows about a simulator (light
    /// or full, its lease, its name).
    SimulatorChanged {
        simulator: SimulatorView,
    },
    SimulatorSlimmed {
        udid: String,
        profile: String,
        /// Services turned off.
        disabled: usize,
        /// It was running and was made light in place.
        live: bool,
        reason: SlimReason,
    },
    SimulatorMadeFull {
        udid: String,
        /// Running: services back on now, fully normal after its next start.
        running: bool,
    },
    /// Self-repair turned a service back on (or decided not to).
    Repair {
        udid: String,
        bundle_identifier: String,
        outcome: RepairOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mach_service: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        process: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repair_ms: Option<u64>,
    },
    AppCrashed {
        udid: String,
        bundle_identifier: String,
        process: String,
        detail: String,
    },
    LeaseAcquired {
        udid: String,
        owner: String,
        bound_to: BoundTo,
        #[serde(with = "fios_core::json::date::iso")]
        #[schemars(with = "String")]
        expires_at: Date,
    },
    LeaseReleased {
        udid: String,
        owner: String,
        reason: LeaseEndReason,
    },
    LeaseRenewed {
        udid: String,
        #[serde(with = "fios_core::json::date::iso")]
        #[schemars(with = "String")]
        expires_at: Date,
    },
    /// A lease call is waiting for memory or a queue slot.
    LeaseQueued {
        owner: String,
        position: u32,
    },
    PoolChanged {
        config: PoolConfig,
        free: Vec<String>,
    },
    MemorySample {
        memory: MemoryStatus,
        #[serde(default)]
        simulators: Vec<SimulatorMemory>,
    },
    /// A line from the daemon's background work (what the helper logged).
    Log {
        level: LogLevel,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        udid: Option<String>,
    },
    /// This subscriber fell behind and `missed` events were dropped for it.
    /// Resynchronise from a snapshot or `status`.
    Lagged {
        missed: u64,
    },
    /// An event this build does not know (a newer daemon).
    #[serde(other)]
    Unknown,
}

/// The kinds of [`Event`], for subscription filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    DaemonStarted,
    DaemonStopping,
    SimulatorAppeared,
    SimulatorRemoved,
    SimulatorBooted,
    SimulatorShutDown,
    SimulatorCrashed,
    SimulatorChanged,
    SimulatorSlimmed,
    SimulatorMadeFull,
    Repair,
    AppCrashed,
    LeaseAcquired,
    LeaseReleased,
    LeaseRenewed,
    LeaseQueued,
    PoolChanged,
    MemorySample,
    Log,
    Lagged,
    #[serde(other)]
    Unknown,
}

impl Event {
    pub fn kind(&self) -> EventKind {
        match self {
            Self::DaemonStarted { .. } => EventKind::DaemonStarted,
            Self::DaemonStopping { .. } => EventKind::DaemonStopping,
            Self::SimulatorAppeared { .. } => EventKind::SimulatorAppeared,
            Self::SimulatorRemoved { .. } => EventKind::SimulatorRemoved,
            Self::SimulatorBooted { .. } => EventKind::SimulatorBooted,
            Self::SimulatorShutDown { .. } => EventKind::SimulatorShutDown,
            Self::SimulatorCrashed { .. } => EventKind::SimulatorCrashed,
            Self::SimulatorChanged { .. } => EventKind::SimulatorChanged,
            Self::SimulatorSlimmed { .. } => EventKind::SimulatorSlimmed,
            Self::SimulatorMadeFull { .. } => EventKind::SimulatorMadeFull,
            Self::Repair { .. } => EventKind::Repair,
            Self::AppCrashed { .. } => EventKind::AppCrashed,
            Self::LeaseAcquired { .. } => EventKind::LeaseAcquired,
            Self::LeaseReleased { .. } => EventKind::LeaseReleased,
            Self::LeaseRenewed { .. } => EventKind::LeaseRenewed,
            Self::LeaseQueued { .. } => EventKind::LeaseQueued,
            Self::PoolChanged { .. } => EventKind::PoolChanged,
            Self::MemorySample { .. } => EventKind::MemorySample,
            Self::Log { .. } => EventKind::Log,
            Self::Lagged { .. } => EventKind::Lagged,
            Self::Unknown => EventKind::Unknown,
        }
    }

    /// The simulator the event is about, if any.
    pub fn udid(&self) -> Option<&str> {
        match self {
            Self::SimulatorAppeared { simulator } | Self::SimulatorChanged { simulator } => Some(&simulator.udid),
            Self::SimulatorRemoved { udid, .. }
            | Self::SimulatorBooted { udid, .. }
            | Self::SimulatorShutDown { udid, .. }
            | Self::SimulatorCrashed { udid, .. }
            | Self::SimulatorSlimmed { udid, .. }
            | Self::SimulatorMadeFull { udid, .. }
            | Self::Repair { udid, .. }
            | Self::AppCrashed { udid, .. }
            | Self::LeaseAcquired { udid, .. }
            | Self::LeaseReleased { udid, .. }
            | Self::LeaseRenewed { udid, .. } => Some(udid),
            Self::Log { udid, .. } => udid.as_deref(),
            _ => None,
        }
    }
}

/// Which events a subscription wants.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventFilter {
    /// Empty: every kind.
    pub kinds: Vec<EventKind>,
    /// Events about this simulator, plus events about no simulator.
    pub udid: Option<String>,
}

impl EventFilter {
    pub fn from_params(p: &crate::request::SubscribeParams) -> Self {
        Self { kinds: p.kinds.clone(), udid: p.udid.clone() }
    }

    pub fn matches(&self, e: &Event) -> bool {
        // A subscriber always hears that it lagged and that the daemon stops.
        if matches!(e, Event::Lagged { .. } | Event::DaemonStopping { .. }) {
            return true;
        }
        if !self.kinds.is_empty() && !self.kinds.contains(&e.kind()) {
            return false;
        }
        match (&self.udid, e.udid()) {
            (Some(want), Some(got)) => want.eq_ignore_ascii_case(got),
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_names_match_event_tags() {
        let e = Event::SimulatorBooted { udid: "U".into(), name: "n".into() };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["type"], serde_json::to_value(e.kind()).unwrap());
    }

    #[test]
    fn unknown_event_type_decodes() {
        let e: Event = serde_json::from_str(r#"{"type":"simulator_teleported","udid":"U","to":"mars"}"#).unwrap();
        assert_eq!(e, Event::Unknown);
        let k: EventKind = serde_json::from_str("\"simulator_teleported\"").unwrap();
        assert_eq!(k, EventKind::Unknown);
        let r: RepairOutcome = serde_json::from_str("\"repair-postponed\"").unwrap();
        assert_eq!(r, RepairOutcome::Other);
    }

    #[test]
    fn filter_by_kind_and_udid() {
        let f = EventFilter { kinds: vec![EventKind::SimulatorBooted], udid: Some("abc".into()) };
        assert!(f.matches(&Event::SimulatorBooted { udid: "ABC".into(), name: "x".into() }));
        assert!(!f.matches(&Event::SimulatorBooted { udid: "other".into(), name: "x".into() }));
        assert!(!f.matches(&Event::SimulatorRemoved { udid: "ABC".into(), name: "x".into() }));
        assert!(f.matches(&Event::Lagged { missed: 3 }));
        let all = EventFilter::default();
        assert!(all.matches(&Event::Log { level: LogLevel::Info, message: "m".into(), udid: None }));
    }
}
