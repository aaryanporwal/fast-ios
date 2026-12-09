//! JSON Schemas for fios_core::model types that do not derive `JsonSchema`
//! themselves (`SimDevice`, `PoolDevice`, `Lease`, `LeaseTicket`).
//!
//! The protocol carries the real types; these structs exist only so
//! `schemars` can describe them (`#[schemars(with = "LeaseSchema")]`). The
//! tests serialize real values and check every key against these schemas,
//! so a field added to fios_core shows up here as a failing test rather
//! than as a silently wrong schema.

#![allow(dead_code)]

use fios_core::model::ProcessRef;
use schemars::JsonSchema;

/// `fios_core::model::SimDevice`: a simulator, as `simctl list devices -j` describes it.
#[derive(JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "SimDevice")]
pub struct SimDeviceSchema {
    pub udid: String,
    pub name: String,
    /// "Booted", "Shutdown", "Booting", "Shutting Down", …
    pub state: String,
    pub is_available: bool,
    /// "com.apple.CoreSimulator.SimRuntime.iOS-27-0"
    pub runtime_identifier: String,
    #[serde(default)]
    pub device_type_identifier: Option<String>,
}

/// `fios_core::model::PoolDevice`: a simulator fast-ios created for leasing.
#[derive(JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "PoolDevice")]
pub struct PoolDeviceSchema {
    pub udid: String,
    pub name: String,
    pub device_set: String,
    pub runtime: String,
    pub device_type: String,
    /// ISO 8601.
    pub created_at: String,
    /// True when the simulator existed before fast-ios leased it.
    pub adopted: bool,
    #[serde(default)]
    pub draining: bool,
    /// ISO 8601; absent until its first lease ends.
    #[serde(default)]
    pub idle_since: Option<String>,
    /// The app environment a holder signed in to on it ("staging").
    #[serde(default)]
    pub environment: Option<String>,
}

/// "preparing" or "ready".
#[derive(JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(rename = "LeaseStatus")]
pub enum LeaseStatusSchema {
    Preparing,
    Ready,
}

/// `fios_core::model::Lease`.
#[derive(JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "Lease")]
pub struct LeaseSchema {
    /// The simulator, or "pending-<uuid>" while fast-ios creates it.
    pub udid: String,
    pub owner: String,
    /// The process whose exit ends the lease.
    #[serde(default)]
    pub owner_process: Option<ProcessRef>,
    pub preparer: ProcessRef,
    pub device_set: String,
    /// ISO 8601.
    pub leased_at: String,
    /// ISO 8601.
    pub expires_at: String,
    pub profile_name: String,
    pub status: LeaseStatusSchema,
}

/// `fios_core::model::LeaseTicket`: one waiting lease call.
#[derive(JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "LeaseTicket")]
pub struct LeaseTicketSchema {
    pub id: String,
    pub process: ProcessRef,
    pub owner: String,
    /// ISO 8601.
    pub enqueued_at: String,
    #[serde(default)]
    pub device_set: Option<String>,
    /// Runtime asked for.
    #[serde(default)]
    pub runtime: Option<String>,
    /// Device type asked for.
    #[serde(default)]
    pub device_type: Option<String>,
    /// A specific simulator asked for (`lease --udid`).
    #[serde(default)]
    pub udid: Option<String>,
    /// The signed-in environment asked for (`--env`).
    #[serde(default)]
    pub environment: Option<String>,
    /// While waiting: "memory", "queue" or "held".
    #[serde(default)]
    pub waiting_for: Option<String>,
    /// Why it waits, in words.
    #[serde(default)]
    pub detail: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use fios_core::model::*;
    use serde_json::Value;

    fn keys_match<S: JsonSchema>(value: &Value) {
        let schema = schemars::schema_for!(S);
        let schema = schema.as_value();
        let props = schema["properties"].as_object().expect("object schema");
        let obj = value.as_object().expect("object value");
        for k in obj.keys() {
            assert!(props.contains_key(k), "{k} is missing from the {} schema", std::any::type_name::<S>());
        }
        if let Some(required) = schema["required"].as_array() {
            for r in required {
                assert!(obj.contains_key(r.as_str().unwrap()), "required {r} not serialized");
            }
        }
    }

    fn process() -> ProcessRef {
        ProcessRef { pid: 7, start_time: 1.5, name: "zsh".into() }
    }

    #[test]
    fn mirrors_cover_every_field() {
        let now = fios_core::json::date::parse("2026-12-03T05:00:00Z").unwrap();
        let sim = SimDevice {
            udid: "U".into(),
            name: "iPhone".into(),
            state: "Booted".into(),
            is_available: true,
            runtime_identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
            device_type_identifier: Some("com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro".into()),
        };
        keys_match::<SimDeviceSchema>(&serde_json::to_value(&sim).unwrap());
        let pool = PoolDevice {
            udid: "U".into(),
            name: "fast-ios-lease-1".into(),
            device_set: String::new(),
            runtime: "r".into(),
            device_type: "d".into(),
            created_at: now,
            adopted: false,
            draining: true,
            idle_since: Some(now),
            environment: Some("staging".into()),
        };
        keys_match::<PoolDeviceSchema>(&serde_json::to_value(&pool).unwrap());
        let lease = Lease {
            udid: "U".into(),
            owner: "agent".into(),
            owner_process: Some(process()),
            preparer: process(),
            device_set: String::new(),
            leased_at: now,
            expires_at: now,
            profile_name: "general".into(),
            status: LeaseStatus::Ready,
        };
        keys_match::<LeaseSchema>(&serde_json::to_value(&lease).unwrap());
        let mut ticket = LeaseTicket::new("ID".into(), process(), "o".into(), now, Some(String::new()));
        ticket.runtime = Some("r".into());
        ticket.device_type = Some("d".into());
        ticket.udid = Some("U".into());
        ticket.environment = Some("staging".into());
        ticket.waiting_for = Some("memory".into());
        ticket.detail = Some("short".into());
        keys_match::<LeaseTicketSchema>(&serde_json::to_value(&ticket).unwrap());
    }
}
