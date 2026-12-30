//! Typed arguments of the 23 tools. Each struct is the tool's input schema:
//! field docs are the property descriptions, `Option` and `#[serde(default)]`
//! fields are optional, the rest are required. [`crate::schema::input_schema`]
//! turns them into what `tools/list` shows.
//!
//! Arguments are validated against that schema before they are decoded here
//! (see [`crate::tools::decode`]), so a wrong type gets Swift's message and
//! code, not a serde error.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `simulator` in slim, off, measure and heal.
pub const SIMULATOR_ARG: &str =
    "A simulator UDID, a unique simulator name, or \"booted\" (exactly one booted simulator).";

/// `deviceSet` in every tool that touches simulators.
pub const DEVICE_SET_ARG: &str = "Path of a custom CoreSimulator device set (simctl --set). Omit for the default set.";

/// `keep` in profile, slim, lease and run.
pub const KEEP_ARG: &str = "Services to keep on: a category id such as \"widgets\", a category name such as \"Widgets & Wallpaper\", or a launchd label such as com.apple.chronod. Unknown names are refused. See the catalog tool.";

/// `grant` in run and shot: the sentence plus the list of grantable
/// permissions (`simctl privacy` services on Xcode 27.2).
pub const GRANT_ARG: &str = "Permissions to grant before launch with simctl privacy, so no prompt appears. Grantable: calendar, contacts, contacts-limited, location, location-always, media-library, microphone, motion, photos, photos-add, reminders, siri, or all. Not grantable (the app still asks): notifications, camera, speech, tracking. Bluetooth needs no grant on the simulator.";

const WAIT_FOR_MEMORY_ARG: &str = "How long to wait for a simulator when the Mac is short of memory, such as \"10m\". Meanwhile fast-ios shuts down idle simulators, stops Metro and xcodebuild processes left by agents that exited, and hands over the first simulator released, first come first served. Default 5m; \"0\" answers at once with the reason and the choices.";

const ENVIRONMENT_ARG: &str = "App environment the simulator should already be signed in to, such as \"staging\". fast-ios prefers a simulator recorded as signed in to it and records the one it hands out, so the next request for the same environment reuses the sign-in. environmentMatched in the result says whether you still need to sign in.";

/// The app-cache arguments `run` and `shot` share.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CacheArgs {
    /// Shell command that builds the simulator app, run in the project folder when no stored app matches. The result is stored, and agents that miss on the same fingerprint at the same time wait for this one build.
    pub build: Option<String>,
    /// Where the build writes the .app, relative to the project folder. Default: the newest simulator build in the project.
    pub built_app: Option<String>,
    /// Build configuration of the app, part of the fingerprint. Default Debug.
    pub configuration: Option<String>,
    /// Free text added to the fingerprint, for builds that differ in a way the files do not show (a scheme, a setting on the build command line).
    pub variant: Option<String>,
    /// How long to wait for another agent's build of the same app, such as "20m" (the default).
    pub build_timeout: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StatusArgs {
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileArgs {
    /// Path to the .app or a folder that contains a simulator build.
    pub app: String,
    #[schemars(description = KEEP_ARG)]
    #[serde(default)]
    pub keep: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SlimArgs {
    #[schemars(description = SIMULATOR_ARG)]
    pub simulator: String,
    /// Built app or folder to derive the profile from. Remembered for later calls.
    pub app: Option<String>,
    #[schemars(description = KEEP_ARG)]
    #[serde(default)]
    pub keep: Vec<String>,
    /// Turn off every catalog service when no app is given.
    #[serde(default)]
    pub full: bool,
    /// Keep only what the app declares (Info.plist, entitlements, extensions), not what its libraries link. Pair with heal, which turns a needed service back on.
    #[serde(default)]
    pub strict: bool,
    /// Start the simulator afterwards if it is stopped.
    #[serde(default)]
    pub boot: bool,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OffArgs {
    #[schemars(description = SIMULATOR_ARG)]
    pub simulator: String,
    /// Boot the simulator afterwards if it is shut down.
    #[serde(default)]
    pub boot: bool,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MeasureArgs {
    #[schemars(description = SIMULATOR_ARG)]
    pub simulator: String,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CatalogArgs {}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeaseArgs {
    /// Built app or folder: the simulator is made light for it.
    pub app: Option<String>,
    #[schemars(description = KEEP_ARG)]
    #[serde(default)]
    pub keep: Vec<String>,
    /// Turn off every catalog service when no app is given.
    #[serde(default)]
    pub full: bool,
    /// Runtime identifier, "iOS 27.0" or "27.0". Default: newest iOS.
    pub runtime: Option<String>,
    /// Device type identifier or name. Default: newest iPhone Pro.
    pub device_type: Option<String>,
    /// Lease length: 90s, 30m (default), 2h.
    pub ttl: Option<String>,
    /// Free-text owner id shown by leases.
    pub owner: Option<String>,
    /// Process whose exit ends the lease.
    pub pid: Option<i64>,
    #[schemars(description = WAIT_FOR_MEMORY_ARG)]
    pub wait_for_memory: Option<String>,
    /// Old name for waitForMemory.
    pub timeout: Option<String>,
    /// Memory one more simulator needs (default 1500).
    pub need_mb: Option<i64>,
    /// Memory that must stay free (default 2048).
    pub reserve_mb: Option<i64>,
    /// Highest kernel pressure that admits a boot: normal (default) or warning.
    pub max_pressure: Option<String>,
    /// Also lease shut-down simulators fast-ios did not create.
    #[serde(default)]
    pub allow_existing: bool,
    /// Lease this simulator (UDID or name) and no other. While another agent holds it, wait in line for it (up to waitForMemory, at least 5 min).
    pub udid: Option<String>,
    #[schemars(description = ENVIRONMENT_ARG)]
    pub environment: Option<String>,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseArgs {
    /// The leased simulator.
    pub udid: String,
    /// Shut the simulator down now.
    #[serde(default)]
    pub shutdown: bool,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LeasesArgs {
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FoldArgs {
    #[schemars(description = SIMULATOR_ARG)]
    pub simulator: String,
    /// closed, half-open or open. Leave out position and angle to keep the fold as it is.
    pub position: Option<String>,
    /// The hinge in degrees instead of a position: 0 (closed) to 180 (open).
    pub angle: Option<f64>,
    /// How the device is held: portrait, landscape-left, landscape-right or upside-down.
    pub orientation: Option<String>,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealArgs {
    #[schemars(description = SIMULATOR_ARG)]
    pub simulator: String,
    /// The app: its bundle id (installed on the simulator) or a .app path.
    pub app: String,
    /// How long to watch, 1 to 1800.
    pub seconds: i64,
    /// Seconds before the same service is tried again (default 30).
    pub cooldown: Option<i64>,
    /// Most services to turn on in this call (default 10).
    pub max_repairs: Option<i64>,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepairsArgs {
    /// Only this simulator.
    pub udid: Option<String>,
    /// Only this app.
    pub bundle_id: Option<String>,
    /// Most events to return (default 100).
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShotArgs {
    /// Built simulator .app, or a folder to find the newest one in (DerivedData, Build/Products, project).
    pub app: String,
    /// Simulator to use: a UDID, a unique name, or "booted". Booted if shut down. Omit to pick one.
    pub udid: Option<String>,
    /// Deep link to open after launch, such as myapp://settings.
    pub url: Option<String>,
    /// Seconds to wait for the screen to settle (default 6), or a text to wait for in a label or identifier (default 20 s).
    pub wait: Option<String>,
    /// Overrides the wait timeout, in seconds.
    pub timeout: Option<i64>,
    /// Folder for the PNG. Default: $TMPDIR/fast-ios-shots.
    pub out: Option<String>,
    /// Skip the accessibility tree.
    #[serde(default)]
    pub no_tree: bool,
    /// Do not keep the tree runner alive after this shot (each tree then costs 10 to 25 s).
    #[serde(default)]
    pub no_session: bool,
    /// Shrink the PNG to at most this many pixels wide, such as 400.
    pub max_width: Option<i64>,
    /// Shrink the PNG by this factor, between 0 and 1, such as 0.33.
    pub scale: Option<f64>,
    #[schemars(description = GRANT_ARG)]
    #[serde(default)]
    pub grant: Vec<String>,
    /// Leave a running app as it is instead of restarting it, so the shot shows the state it is in. An app that is not running is launched. A new build is still installed, which ends the old one.
    #[serde(default)]
    pub no_relaunch: bool,
    /// Labels or identifiers to tap, in order, before the wait and the screenshot, such as ["Continue"]. Buttons of system alerts work too, such as "Allow". Each is waited for up to the wait timeout.
    #[serde(default)]
    pub tap: Vec<String>,
    /// Taps, swipes and holds, in order, before the wait and the screenshot (after tap): "tap Continue", "swipe up", "swipe left on Photos", "swipe 200,700 to 200,200", "hold Brake for 2", "hold 200,700". Names are labels or identifiers; points are x,y in points, like the tree's frames. A hold lasts 1 s unless it says for how many seconds, and its result has a screenshot taken while the finger was down.
    #[serde(default)]
    pub steps: Vec<String>,
    /// Remove the installed app and its data first, for a first-run screen. Keychain items stay on the simulator.
    #[serde(default)]
    pub fresh: bool,
    /// Show 9:41, full battery and full signal in the status bar for this shot, then clear every status bar override.
    #[serde(default)]
    pub clean_status_bar: bool,
    /// Save a JPEG instead of a PNG.
    #[serde(default)]
    pub jpeg: bool,
    /// Put the picture of the screen inside the device's frame, with rounded corners, on a transparent background (white with jpeg). For a store page or a README; taps and checks read better without it.
    #[serde(default)]
    pub frame: bool,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
    #[serde(flatten)]
    pub cache: CacheArgs,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunArgs {
    /// Built .app, or a folder that contains a simulator build. Omit to find the build automatically.
    pub app: Option<String>,
    /// Project folder to search when app is omitted. Default: the current folder.
    pub folder: Option<String>,
    /// URL to open after launch (deep link or universal link).
    pub url: Option<String>,
    #[schemars(description = KEEP_ARG)]
    #[serde(default)]
    pub keep: Vec<String>,
    #[schemars(description = GRANT_ARG)]
    #[serde(default)]
    pub grant: Vec<String>,
    /// Runtime identifier or name such as "iOS 27.0". Default: newest iOS.
    pub runtime: Option<String>,
    /// Device type identifier or name. Default: newest iPhone Pro.
    pub device_type: Option<String>,
    /// Lease length such as "30m", "2h" or "90s". Default 30m.
    pub ttl: Option<String>,
    /// Use this simulator instead of leasing one. Only one you created.
    pub simulator: Option<String>,
    /// Install only; do not launch.
    #[serde(default)]
    pub no_launch: bool,
    /// Highest memory pressure at which a new boot may start: normal (default) or warning.
    pub max_pressure: Option<String>,
    #[schemars(description = WAIT_FOR_MEMORY_ARG)]
    pub wait_for_memory: Option<String>,
    /// Old name for waitForMemory.
    pub timeout: Option<String>,
    #[schemars(description = ENVIRONMENT_ARG)]
    pub environment: Option<String>,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
    #[serde(flatten)]
    pub cache: CacheArgs,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppsArgs {
    /// list, why, add or clear. Default list.
    pub action: Option<String>,
    /// why: the project folder (default: the current folder). add: the built .app. clear: a fingerprint or its first characters; omit to clear all.
    pub target: Option<String>,
    /// add: the project folder the app was built from (default: the current folder).
    pub project: Option<String>,
    /// why and add: build configuration. Default: from the app's folder name (Debug-iphonesimulator), else Debug for why.
    pub configuration: Option<String>,
    /// why and add: the same variant text as run --variant.
    pub variant: Option<String>,
    /// add: how long the build took, so a later hit can say how much it saved.
    pub build_seconds: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PoolArgs {
    /// Free booted simulators to keep. 0 shuts the idle ones down.
    pub size: i64,
    /// Make the warm simulators light for this app (a .app or folder). Default: the last derived profile.
    pub app: Option<String>,
    /// Turn off the whole catalog instead.
    #[serde(default)]
    pub full: bool,
    /// Runtime such as "iOS 27.0". Default: newest with an iPhone Pro.
    pub runtime: Option<String>,
    /// Device type. Default: newest iPhone Pro.
    pub device_type: Option<String>,
    /// Highest memory pressure at which a boot may start: normal (default) or warning.
    pub max_pressure: Option<String>,
    /// How long to wait for memory per boot, such as "60s". Default 60s.
    pub timeout: Option<String>,
    /// How long a free, running pool simulator is kept before it is shut down, such as "30m" (the default). Persists.
    pub idle: Option<String>,
    #[schemars(description = DEVICE_SET_ARG)]
    pub device_set: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DoctorArgs {}

/// `lane` in the lane tools.
const LANE_ARG: &str =
    "The lane id from lane_start or lane_list, such as \"l-1a2b3c4d\". Default: the only lane running.";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaneStartArgs {
    /// A built simulator .app folder (installed first) or the bundle id of an installed app.
    pub app: String,
    /// The booted simulator to start the copies on: a UDID, a unique name, or "booted". Default: the simulator fast-ios leases for lanes, leased on first use and shared by every later lane_start.
    pub simulator: Option<String>,
    /// How many copies to start at once, 1 to 32. Default 1.
    pub count: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaneListArgs {}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaneShotArgs {
    #[schemars(description = LANE_ARG)]
    pub lane: Option<String>,
    /// Where to write the PNG. Default: screen.png in the lane's folder.
    pub out: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaneTreeArgs {
    #[schemars(description = LANE_ARG)]
    pub lane: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaneTapArgs {
    #[schemars(description = LANE_ARG)]
    pub lane: Option<String>,
    /// Accessibility identifier of the element to tap.
    pub id: Option<String>,
    /// Accessibility label of the element to tap, when it has no identifier.
    pub label: Option<String>,
    /// x of the point to tap, in points. Give x and y instead of id or label.
    pub x: Option<f64>,
    /// y of the point to tap, in points.
    pub y: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaneTypeArgs {
    #[schemars(description = LANE_ARG)]
    pub lane: Option<String>,
    /// The text to type into the focused text field (tap the field first).
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LaneStopArgs {
    #[schemars(description = LANE_ARG)]
    pub lane: Option<String>,
    /// Stop every lane.
    #[serde(default)]
    pub all: bool,
}

/// One call of a lane tool.
#[derive(Debug, Clone, PartialEq)]
pub enum LaneCall {
    Start(LaneStartArgs),
    List(LaneListArgs),
    Shot(LaneShotArgs),
    Tree(LaneTreeArgs),
    Tap(LaneTapArgs),
    Type(LaneTypeArgs),
    Stop(LaneStopArgs),
}

/// The `deviceSet` argument of any tool's arguments, when it has one.
pub trait DeviceSetArg {
    fn device_set(&self) -> Option<&str> {
        None
    }
}

macro_rules! device_set_arg {
    ($($t:ty),* $(,)?) => {
        $(impl DeviceSetArg for $t {
            fn device_set(&self) -> Option<&str> {
                self.device_set.as_deref()
            }
        })*
    };
}

device_set_arg!(
    StatusArgs,
    SlimArgs,
    OffArgs,
    MeasureArgs,
    LeaseArgs,
    ReleaseArgs,
    LeasesArgs,
    FoldArgs,
    HealArgs,
    ShotArgs,
    RunArgs,
    PoolArgs
);
impl DeviceSetArg for ProfileArgs {}
impl DeviceSetArg for CatalogArgs {}
impl DeviceSetArg for RepairsArgs {}
impl DeviceSetArg for AppsArgs {}
impl DeviceSetArg for DoctorArgs {}
