//! What a client asks the daemon. One variant per operation the CLI, the
//! MCP tools and the menu bar need.
//!
//! On the wire: `{"method": "lease_acquire", "params": {...}}`. Every params
//! struct has defaults for every field, so `{"method": "status", "params": {}}`
//! works, and fields are camelCase like the MCP tool arguments. Durations
//! are whole seconds (`ttlSeconds`), never "30m" strings: the CLI and MCP
//! parse those before asking.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::event::EventKind;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Request {
    /// Is the daemon there? Answered by the daemon itself, never queued
    /// behind engine work.
    Ping,
    /// Simulators, light or full, leases, memory: `fast-ios status`.
    /// Answered from the daemon's memory.
    Status(StatusParams),
    /// Leases, the pool and the queue: `fast-ios leases`.
    Leases(DeviceSetParams),
    /// A light, running simulator for the caller: `fast-ios lease`.
    LeaseAcquire(LeaseAcquireParams),
    /// Give a leased simulator back: `fast-ios release`.
    LeaseRelease(LeaseReleaseParams),
    /// Extend a lease's time to live.
    LeaseRenew(LeaseRenewParams),
    /// The warm pool's settings and its free simulators: `fast-ios pool`.
    PoolGet(DeviceSetParams),
    /// Change the warm pool: `fast-ios pool --size N`.
    PoolSet(PoolSetParams),
    /// Make a simulator light: `fast-ios slim`.
    Slim(SlimParams),
    /// Make a simulator full again: `fast-ios off <simulator>`.
    Off(OffParams),
    /// Shut a simulator down.
    Shutdown(ShutdownParams),
    /// Start a simulator and wait until it is up (the menu bar's Start).
    Boot(BootParams),
    /// Build if needed, lease, install, launch: `fast-ios run`.
    Run(RunParams),
    /// Screenshot and screen tree: `fast-ios shot`.
    Shot(ShotParams),
    /// Follow a simulator's log and turn on what the app calls:
    /// `fast-ios heal`. Each repair arrives as progress; the reply is the
    /// summary.
    Heal(HealParams),
    /// What self-repair turned on, and why: `fast-ios repairs`.
    Repairs(RepairsParams),
    /// Memory saved by light simulators: `fast-ios savings`.
    Savings(SavingsParams),
    /// Memory and processes of simulators: `fast-ios measure`.
    Measure(MeasureParams),
    /// Start receiving events on this connection: `fast-ios events`.
    Subscribe(SubscribeParams),
    /// Stop a subscription.
    Unsubscribe(UnsubscribeParams),
    /// Stop the daemon (launchd starts it again when `restart` is true, or
    /// at the next login).
    ShutdownDaemon(ShutdownDaemonParams),
}

impl Request {
    /// The wire name: "status", "lease_acquire", ….
    pub fn method(&self) -> &'static str {
        match self {
            Self::Ping => "ping",
            Self::Status(_) => "status",
            Self::Leases(_) => "leases",
            Self::LeaseAcquire(_) => "lease_acquire",
            Self::LeaseRelease(_) => "lease_release",
            Self::LeaseRenew(_) => "lease_renew",
            Self::PoolGet(_) => "pool_get",
            Self::PoolSet(_) => "pool_set",
            Self::Slim(_) => "slim",
            Self::Off(_) => "off",
            Self::Shutdown(_) => "shutdown",
            Self::Boot(_) => "boot",
            Self::Run(_) => "run",
            Self::Shot(_) => "shot",
            Self::Heal(_) => "heal",
            Self::Repairs(_) => "repairs",
            Self::Savings(_) => "savings",
            Self::Measure(_) => "measure",
            Self::Subscribe(_) => "subscribe",
            Self::Unsubscribe(_) => "unsubscribe",
            Self::ShutdownDaemon(_) => "shutdown_daemon",
        }
    }

    /// True for requests that change simulators. The daemon refreshes its
    /// world model right after these.
    pub fn mutates(&self) -> bool {
        matches!(
            self,
            Self::LeaseAcquire(_)
                | Self::LeaseRelease(_)
                | Self::PoolSet(_)
                | Self::Slim(_)
                | Self::Off(_)
                | Self::Shutdown(_)
                | Self::Boot(_)
                | Self::Run(_)
                | Self::Shot(_)
                | Self::Heal(_)
        )
    }
}

/// A custom CoreSimulator device set (`--set`); None is the default set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct DeviceSetParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct StatusParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    /// Re-read simctl before answering instead of answering from memory.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub refresh: bool,
}

/// How a lease ends besides `lease_release` and its time to live.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum LeaseBind {
    /// When this connection closes. For long-lived clients: the MCP bridge
    /// holds one connection per agent session, so a crashed agent's lease
    /// is freed the moment its socket closes.
    Connection,
    /// When this process exits. For one-shot clients: `fast-ios lease`
    /// exits right away, so it binds the lease to the agent process that
    /// called it (`--pid`, or the first ancestor that is not a shell).
    Process {
        pid: i32,
        /// Seconds since 1970, so a reused pid is not mistaken for the owner.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_time: Option<f64>,
    },
    /// Only `lease_release` and the time to live end it.
    #[default]
    Ttl,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct LeaseAcquireParams {
    /// Built app or folder: the simulator is made light for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Turn off every catalog service when no app is given.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
    /// Category or label kept on (`--keep`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    /// Runtime identifier, "iOS 27.0" or "27.0". Default: newest iOS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    /// Device type identifier or name. Default: newest iPhone Pro.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    /// Lease length in seconds. Default 1800.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    /// Free-text owner shown by `leases`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub bind: LeaseBind,
    /// How long to wait for memory or a queue slot. Default 0: answer at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_seconds: Option<u64>,
    #[serde(rename = "needMB", skip_serializing_if = "Option::is_none")]
    pub need_mb: Option<i64>,
    #[serde(rename = "reserveMB", skip_serializing_if = "Option::is_none")]
    pub reserve_mb: Option<i64>,
    /// "normal" (default) or "warning".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pressure: Option<String>,
    /// Also lease shut-down simulators fast-ios did not create.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_existing: bool,
    /// Lease this simulator (UDID or name); wait while someone holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udid: Option<String>,
    /// Prefer one signed in to this app environment ("staging").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct LeaseReleaseParams {
    pub udid: String,
    /// Shut the simulator down now instead of keeping it warm.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shutdown: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct LeaseRenewParams {
    pub udid: String,
    /// New time to live from now, in seconds. Default: the lease's original length.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct PoolSetParams {
    /// Free booted simulators to keep. 0 shuts the idle ones down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
    /// Minutes a free, running pool simulator is kept. Persists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pressure: Option<String>,
    /// How long to wait for memory per boot. Default 60.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct SlimParams {
    /// UDID, "booted" or a unique name.
    pub simulator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Turn off every catalog service when no app is given, instead of the
    /// last derived profile (`slim --full`, the menu bar's "Everything Off").
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
    /// Keep only what the app declares; self-repair adds the rest.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub strict: bool,
    /// Boot the simulator after slimming it and verify the overrides
    /// (`slim --boot`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub boot: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    /// Restart a running simulator if a service must come back on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restart: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct OffParams {
    pub simulator: String,
    /// Boot the simulator after restoring it (`off <simulator> --boot`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub boot: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ShutdownParams {
    pub simulator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct BootParams {
    /// UDID or a unique name.
    pub simulator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RunParams {
    /// Built .app, or a folder that contains a simulator build.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Project folder to search when app is omitted. The client's current
    /// folder when it sends nothing: the daemon does not share it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Use this simulator instead of leasing one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simulator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// How the lease `run` takes ends.
    pub bind: LeaseBind,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_launch: bool,
    /// Permissions granted before launch (`simctl privacy grant`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub grant: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_pressure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_seconds: Option<u64>,
    /// Prefer a simulator signed in to this app environment ("staging").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    /// The app cache: what to build on a miss, and the fingerprint.
    #[serde(skip_serializing_if = "AppCacheParams::is_empty")]
    pub cache: AppCacheParams,
}

/// The app-cache arguments `run` and `shot` share (the MCP tools'
/// `build`, `builtApp`, `configuration`, `variant`, `buildTimeout`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct AppCacheParams {
    /// Shell command that builds the simulator app when no stored app
    /// matches, run in the project folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Where the build writes the .app, relative to the project folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub built_app: Option<String>,
    /// Build configuration, part of the fingerprint. Default Debug.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configuration: Option<String>,
    /// Free text added to the fingerprint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// How long to wait for another agent's build of the same app, in
    /// seconds. Default 1200.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_timeout_seconds: Option<u64>,
}

impl AppCacheParams {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ShotParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The simulator `run` or `lease` gave.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Where to save the PNG. Default: a temporary file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out: Option<String>,
    /// Skip the accessibility tree: screenshot only.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_tree: bool,
    /// Longest wait for the screen to settle, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settle_seconds: Option<f64>,
    /// Text to wait for in a label or identifier instead of a settled
    /// screen (default timeout 20 s).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_for: Option<String>,
    /// Overrides the wait timeout, in whole seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<i64>,
    /// Do not keep the tree runner alive after this shot.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_session: bool,
    /// Shrink the PNG to at most this many pixels wide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<i64>,
    /// Shrink the PNG by this factor, more than 0 and at most 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Permissions granted before launch (`simctl privacy grant`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub grant: Vec<String>,
    /// Leave a running app as it is instead of restarting it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_relaunch: bool,
    /// Labels or identifiers to tap, in order, before the screenshot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tap: Vec<String>,
    /// Taps, swipes and holds after `tap`, in order, such as "swipe up".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    /// Remove the installed app and its data first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fresh: bool,
    /// 9:41, full battery and signal in the status bar for this shot.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub clean_status_bar: bool,
    /// Save a JPEG instead of a PNG.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub jpeg: bool,
    /// Put the screen inside the device's frame.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub frame: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    /// The app cache: what to build on a miss, and the fingerprint.
    #[serde(skip_serializing_if = "AppCacheParams::is_empty")]
    pub cache: AppCacheParams,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct HealParams {
    pub simulator: String,
    /// Bundle id or .app. None: every installed user app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Stop after this long. None: until cancelled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_repairs: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct RepairsParams {
    /// Only this simulator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udid: Option<String>,
    /// Only this bundle id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Most recent entries to return.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct SavingsParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
    /// Read light state from disk only, without asking each simulator's
    /// launchd: for the `savings` field added to other tools' results.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quick: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct MeasureParams {
    /// One simulator; None measures every booted one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simulator: Option<String>,
    /// Per-process numbers from `footprint` (slower).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub detailed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct SubscribeParams {
    /// Only these kinds. Empty: every kind.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<EventKind>,
    /// Only events about this simulator (and events about no simulator).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udid: Option<String>,
    /// Resume: replay the buffered events after this sequence number, if
    /// the daemon instance is the same (`instance`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_seq: Option<u64>,
    /// The instance `since_seq` belongs to; a different instance replays nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Include the current world (simulators, leases, memory) in the reply,
    /// so a menu bar can draw before the first event.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub snapshot: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct UnsubscribeParams {
    pub subscription: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ShutdownDaemonParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Exit non-zero so launchd's KeepAlive starts a fresh daemon (after an
    /// upgrade).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restart: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_params_decode() {
        let r: Request = serde_json::from_str(r#"{"method":"status","params":{}}"#).unwrap();
        assert_eq!(r, Request::Status(StatusParams::default()));
        let r: Request = serde_json::from_str(r#"{"method":"ping"}"#).unwrap();
        assert_eq!(r, Request::Ping);
        let r: Request = serde_json::from_str(r#"{"method":"lease_acquire","params":{}}"#).unwrap();
        assert_eq!(r, Request::LeaseAcquire(LeaseAcquireParams::default()));
    }

    #[test]
    fn method_matches_the_wire_tag() {
        let samples = vec![
            Request::Ping,
            Request::Status(Default::default()),
            Request::Leases(Default::default()),
            Request::LeaseAcquire(Default::default()),
            Request::LeaseRelease(Default::default()),
            Request::LeaseRenew(Default::default()),
            Request::PoolGet(Default::default()),
            Request::PoolSet(Default::default()),
            Request::Slim(Default::default()),
            Request::Off(Default::default()),
            Request::Shutdown(Default::default()),
            Request::Boot(Default::default()),
            Request::Run(Default::default()),
            Request::Shot(Default::default()),
            Request::Heal(Default::default()),
            Request::Repairs(Default::default()),
            Request::Savings(Default::default()),
            Request::Measure(Default::default()),
            Request::Subscribe(Default::default()),
            Request::Unsubscribe(Default::default()),
            Request::ShutdownDaemon(Default::default()),
        ];
        for r in samples {
            let v = serde_json::to_value(&r).unwrap();
            assert_eq!(v["method"], r.method());
            let back: Request = serde_json::from_value(v).unwrap();
            assert_eq!(back, r);
        }
    }

    #[test]
    fn bind_wire_shape() {
        let p = LeaseAcquireParams { bind: LeaseBind::Process { pid: 42, start_time: None }, ..Default::default() };
        let s = fios_core::json::to_string(&p).unwrap();
        assert_eq!(s, r#"{"bind":{"kind":"process","pid":42}}"#);
    }
}
