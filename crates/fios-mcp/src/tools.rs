//! The 23 tools: names, titles, descriptions, schemas and annotations, in
//! `tools/list` order, and [`dispatch`], which validates, decodes and runs a
//! call on a [`ToolBackend`].
//!
//! The same table gives the CLI its `--json` commands: `fast-ios <name>
//! <positional…> --flag value --json` becomes the tool's arguments through
//! [`cli_arguments`] and runs through [`dispatch`].

use std::sync::OnceLock;

use fios_core::FiosError;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::args::*;
use crate::backend::{ToolBackend, ToolContext};
use crate::output_schemas as out;
use crate::schema::{input_schema, validate};

/// MCP tool annotations (all four hints are always sent).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hints {
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
}

const READ_ONLY: Hints = Hints { read_only: true, destructive: false, idempotent: true, open_world: false };
const REBOOTING: Hints = Hints { read_only: false, destructive: true, idempotent: true, open_world: false };
const CHANGES: Hints = Hints { read_only: false, destructive: false, idempotent: false, open_world: false };
const CHANGES_IDEMPOTENT: Hints = Hints { read_only: false, destructive: false, idempotent: true, open_world: false };

/// One fast-ios command as an MCP tool.
pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// The input schema, derived from the argument struct.
    pub input_schema: fn() -> Value,
    /// The schema of `structuredContent`, the object `--json` prints.
    pub output_schema: fn() -> Value,
    pub hints: Hints,
    /// CLI positional arguments, in order, mapped to these argument names.
    pub positional: &'static [&'static str],
}

impl ToolSpec {
    /// The `tools/list` entry.
    pub fn listing(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": (self.input_schema)(),
            "outputSchema": (self.output_schema)(),
            "annotations": {
                "readOnlyHint": self.hints.read_only,
                "destructiveHint": self.hints.destructive,
                "idempotentHint": self.hints.idempotent,
                "openWorldHint": self.hints.open_world,
            },
        })
    }
}

/// Every tool, in `tools/list` order.
pub fn all() -> &'static [ToolSpec] {
    TOOLS
}

pub fn named(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|t| t.name == name)
}

/// The input schema of `name`, computed once.
pub fn input_schema_of(name: &str) -> Option<&'static Value> {
    static SCHEMAS: OnceLock<Vec<(&'static str, Value)>> = OnceLock::new();
    let schemas = SCHEMAS.get_or_init(|| TOOLS.iter().map(|t| (t.name, (t.input_schema)())).collect());
    schemas.iter().find(|(n, _)| *n == name).map(|(_, s)| s)
}

/// Every `tools/list` entry, computed once.
pub fn listings() -> &'static [Value] {
    static LIST: OnceLock<Vec<Value>> = OnceLock::new();
    LIST.get_or_init(|| TOOLS.iter().map(ToolSpec::listing).collect())
}

/// What every lane tool description ends with.
macro_rules! lane_limits {
    () => {
        " A lane is one copy of the app, started inside a simulator that is already running; it uses about 37 MB (28 MB in the simulator, 9 MB for its simctl process on the Mac) instead of a whole simulator (0.7 to 3 GB). Lease a whole simulator instead (the lease tool, then shot) for system alerts and permission prompts, push, URL opens, extensions and widgets, the software keyboard, Metal or video content, gestures beyond tap, a separate Keychain or data container, and app kinds not tested in a lane (Flutter, React Native, Unity, games)."
    };
}

static TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "lane_start",
        title: "Start the app in a lane (try this first)",
        description: concat!(
            "The first choice for checking an app: start one or more copies of a built app (.app folder or installed bundle id), each with its own screen, state, HOME and input, in one shared simulator. Without simulator, fast-ios leases one simulator for lanes on first use and every later lane_start reuses it; pass simulator to use a booted one of your own. Returns each lane's id, pid and seconds to first window (2 to 6 s once the simulator runs). Then use lane_shot, lane_tree, lane_tap and lane_type with the lane id, and lane_stop when done. If the app does not draw in a lane, the error's nextStep gives the lease command to use instead.",
            lane_limits!()
        ),
        input_schema: input_schema::<LaneStartArgs>,
        output_schema: out::lane_start,
        hints: CHANGES,
        positional: &["app"],
    },
    ToolSpec {
        name: "lane_shot",
        title: "Screenshot a lane",
        description: "Draw the lane's window into a PNG (about 0.1 s) and return its path, size and scale. No status bar and no software keyboard are drawn; Metal and video layers are not captured.",
        input_schema: input_schema::<LaneShotArgs>,
        output_schema: out::lane_shot,
        hints: CHANGES_IDEMPOTENT,
        positional: &[],
    },
    ToolSpec {
        name: "lane_tree",
        title: "Read a lane's accessibility tree",
        description: "The accessibility elements in the lane's window: label, identifier, value, traits and frame [x, y, width, height] in points. Read-only; answers in well under a second.",
        input_schema: input_schema::<LaneTreeArgs>,
        output_schema: out::lane_tree,
        hints: READ_ONLY,
        positional: &[],
    },
    ToolSpec {
        name: "lane_tap",
        title: "Tap in a lane",
        description: "Tap the element with this accessibility id or label, or the point x, y (in points). A text field gets focus; a control gets its touch-up action; other elements get their accessibility activation. Only taps: no swipes, long presses or other gestures.",
        input_schema: input_schema::<LaneTapArgs>,
        output_schema: out::lane_tap,
        hints: CHANGES,
        positional: &[],
    },
    ToolSpec {
        name: "lane_type",
        title: "Type into a lane",
        description: "Insert text into the focused text field of the lane (tap the field with lane_tap first). No software keyboard is involved.",
        input_schema: input_schema::<LaneTypeArgs>,
        output_schema: out::lane_type,
        hints: CHANGES,
        positional: &["text"],
    },
    ToolSpec {
        name: "lane_list",
        title: "List lanes",
        description: "Every lane: id, app, pid, simulator, whether it is still running, and seconds to its first window; plus the simulator fast-ios leased for lanes (sharedSimulator).",
        input_schema: input_schema::<LaneListArgs>,
        output_schema: out::lane_list,
        hints: READ_ONLY,
        positional: &[],
    },
    ToolSpec {
        name: "lane_stop",
        title: "Stop lanes",
        description: "Stop one lane (lane) or every lane (all) and delete its folder and HOME. When the last lane stops, the simulator fast-ios leased for lanes is released (it stays booted for the next lease) and the simulator's accessibility setting is put back.",
        input_schema: input_schema::<LaneStopArgs>,
        output_schema: out::lane_stop,
        hints: Hints { read_only: false, destructive: true, idempotent: true, open_world: false },
        positional: &[],
    },
    ToolSpec {
        name: "status",
        title: "List simulators",
        description: "List every available simulator: UDID, name, runtime, state, whether it is light (field slim: true; and how many services are off), its light set (profileName), and process count and memory of booted ones; for each pool simulator who holds it (lease: owner, heldSeconds, remainingSeconds), its signed-in environment and idle time; the Mac's memory, the requests waiting for a simulator (queue) and, while they wait, a notice saying what fast-ios is doing about low memory. Read-only. Call this first to pick a simulator, and when a lease or run is slow.",
        input_schema: input_schema::<StatusArgs>,
        output_schema: out::status,
        hints: READ_ONLY,
        positional: &[],
    },
    ToolSpec {
        name: "profile",
        title: "Show an app's light set",
        description: "Read a built simulator app (Info.plist, entitlements, linked frameworks) and return which simulator services it needs and why, and which would be turned off. Changes nothing. `app` may be a .app, a DerivedData folder, Build/Products, or a project folder (newest simulator .app wins).",
        input_schema: input_schema::<ProfileArgs>,
        output_schema: out::profile,
        hints: READ_ONLY,
        positional: &["app"],
    },
    ToolSpec {
        name: "slim",
        title: "Make a simulator light",
        description: "Turn off the simulator services the app does not need (about 2.8 GB to 0.8 GB). A booted simulator is shut down and rebooted (takes 30 s to 3 min); a stopped one starts light next time, or now with boot=true. Without app: uses the last derived profile, or full=true turns off the whole catalog. Only use on a simulator you created.",
        input_schema: input_schema::<SlimArgs>,
        output_schema: out::slim,
        hints: REBOOTING,
        positional: &["simulator"],
    },
    ToolSpec {
        name: "off",
        title: "Make a simulator full again",
        description: "Remove every service override fast-ios manages, so the simulator runs full again (field alreadyStock: it was full already). A booted simulator is rebooted if anything changes. Use when a feature the app needs stops working on a light simulator and keep is not enough.",
        input_schema: input_schema::<OffArgs>,
        output_schema: out::off,
        hints: REBOOTING,
        positional: &["simulator"],
    },
    ToolSpec {
        name: "measure",
        title: "Measure a booted simulator",
        description: "Count the processes of a booted simulator and sum their memory (the footprint tool's numbers), with every process largest first. Read-only; takes a few seconds.",
        input_schema: input_schema::<MeasureArgs>,
        output_schema: out::measure,
        hints: READ_ONLY,
        positional: &["simulator"],
    },
    ToolSpec {
        name: "catalog",
        title: "List the services fast-ios may turn off",
        description: "Every simulator service fast-ios may turn off, by category, with what stops working while it is off, plus the services it never turns off. Use it to find the label to pass as keep.",
        input_schema: input_schema::<CatalogArgs>,
        output_schema: out::catalog,
        hints: READ_ONLY,
        positional: &[],
    },
    ToolSpec {
        name: "lease",
        title: "Lease a light simulator",
        description: "A whole simulator, for what a lane cannot do: try lane_start first to see, tap and type in an app (about 37 MB per copy instead of 0.7 to 3 GB). Lease when you need system alerts or permission prompts, push, URL opens, extensions or widgets, the software keyboard, Metal or video content, gestures beyond tap, a separate Keychain or data container, an app kind not tested in a lane (Flutter, React Native, Unity), or your own tools (xcodebuild test, simctl). Get a light, running simulator for this agent instead of booting your own. Reuses a free booted pool simulator (seconds), boots a shut-down one, or creates one (about 1 to 2 min). The lease ends at release, after ttl, when the owner process exits (pid, else the caller), or once the simulator has been off for 10 minutes. When no simulator is free and the Mac is short of memory, it frees what it can (idle pool simulators, Metro and xcodebuild left by agents that exited) and waits in a first-come line for memory or a released simulator, up to waitForMemory (default 5m; progress notifications say why and your place in line). If that runs out the result has status \"refused\", reason \"memory\", what uses the memory (simulators, largestApps), reclaimed and nextStep. udid leases one specific simulator, waiting while another agent holds it (reason \"held\"). environment (such as \"staging\") prefers a simulator already signed in to it; environmentMatched says whether you still need to sign in. Only simulators fast-ios created are leased, unless udid or allowExisting names others.",
        input_schema: input_schema::<LeaseArgs>,
        output_schema: out::lease,
        hints: CHANGES,
        positional: &[],
    },
    ToolSpec {
        name: "release",
        title: "Release a leased simulator",
        description: "End a lease. The simulator stays booted for the next lease unless shutdown is true; idle pool simulators beyond one are shut down.",
        input_schema: input_schema::<ReleaseArgs>,
        output_schema: out::release,
        hints: CHANGES_IDEMPOTENT,
        positional: &["udid"],
    },
    ToolSpec {
        name: "leases",
        title: "List leases",
        description: "Who holds which simulator, the pool fast-ios created, the queue, and the Mac's memory. Also frees leases whose TTL passed or whose owner exited, and shuts down free pool simulators fast-ios created while memory is short, after the idle limit (30 min) or beyond the warm size.",
        input_schema: input_schema::<LeasesArgs>,
        output_schema: out::leases,
        // Not read-only: listing frees leases whose owner exited.
        hints: CHANGES_IDEMPOTENT,
        positional: &[],
    },
    ToolSpec {
        name: "fold",
        title: "Fold an iPhone Duo simulator",
        description: "Fold, unfold or turn a booted iPhone Duo simulator, with no window: position closed, half-open or open (or angle in degrees), and orientation for a device held sideways. Returns once the right screen is lit, with position, angle, orientation and screen (outer while closed, inner while open); with only simulator it changes nothing and returns the same. An app can lay itself out differently in each, so check it closed, half-open, open, and open with orientation landscape-left; shot photographs the lit screen. Lease one with deviceType \"iPhone Duo\": a leased Duo starts closed and upright. Fold only a simulator you hold.",
        input_schema: input_schema::<FoldArgs>,
        output_schema: out::fold,
        hints: CHANGES_IDEMPOTENT,
        positional: &["simulator", "position"],
    },
    ToolSpec {
        name: "heal",
        title: "Turn on services the app turns out to need",
        description: "For `seconds`, follow a booted simulator's log. When the app fails to reach a service fast-ios turned off, turn that service on without a reboot (1 to 3 s) and save it to the app's profile, so later slims keep it. Run it while the app or its tests run, then retry the failed step. Guards: one attempt per service per cool-down, at most maxRepairs services, never touches services fast-ios never turns off. Proved for photos and contacts. Push is not detected (SpringBoard makes that call); an app with aps-environment keeps push anyway. Other services may fail without a log line it recognises.",
        input_schema: input_schema::<HealArgs>,
        output_schema: out::heal,
        hints: CHANGES,
        positional: &["simulator"],
    },
    ToolSpec {
        name: "repairs",
        title: "List services heal turned on",
        description: "Every service heal turned on (or failed to), newest last: which service, the app, why (the log line), and how long the repair took; plus, per app, the services heal learned and every later profile keeps. Read-only.",
        input_schema: input_schema::<RepairsArgs>,
        output_schema: out::repairs,
        hints: READ_ONLY,
        positional: &[],
    },
    ToolSpec {
        name: "shot",
        title: "Screenshot an app screen with its accessibility tree",
        description: "For a screenshot of an app in a lane, use lane_shot (about 0.1 s) and lane_tree; use shot on a whole simulator from run or lease. Read first: the accessibility tree works only for simulators in the default device set (xcodebuild cannot see a custom set, so with deviceSet the result has a screenshot and treeStatus \"unavailable\"). Visual proof of a UI change in one call: uses the given simulator, else a running light one, else starts a stopped iPhone light; installs the app only if the build changed; relaunches it (noRelaunch=true keeps a running app as it is); opens url (and taps Open on iOS's \"Open in …?\" prompt); taps each label or identifier in tap, system alerts included (check taps in the result); swipes and holds a finger down as steps says (check steps); waits for the screen to settle (default at most 6 s; a spinner or other animation in under 1% of the screen is ignored, see screenStability) or for wait text; returns the PNG path, the accessibility tree as text (type, label, id, value, frame in points) and step timings. The tree takes 10 to 25 s (XCTest via xcodebuild); noTree=true skips it.",
        input_schema: input_schema::<ShotArgs>,
        output_schema: out::shot,
        hints: CHANGES,
        positional: &[],
    },
    ToolSpec {
        name: "run",
        title: "Run an app on a light simulator",
        description: "To try an app on a whole simulator: lane_start is lighter and faster for seeing, tapping and typing (one copy in a shared simulator); use run when a lane cannot do it (system alerts, push, URL opens, extensions, keyboard, Metal, gestures beyond tap). Leases a simulator from the fast-ios pool (reuses a free booted one, else boots or creates one), make it light for the app, install, launch, and return the UDID. When the Mac is short of memory it frees what it can and waits in a first-come line for memory or a released simulator, up to waitForMemory (default 5m, \"0\" answers at once); if memory stays short it fails with error code memory_pressure, what uses the memory and the choices (reuse a running simulator with simulator, start anyway with maxPressure warning, or shut one down). environment prefers a simulator already signed in to that app environment. Without app, finds the newest simulator build for the project in folder (Xcode DerivedData, ios/build, build/). For a project folder, the app cache reuses a stored build when the project's fingerprint matches (Expo: native inputs only, so JavaScript changes still hit); with build, a miss runs that command once, stores the app, and other agents missing on the same fingerprint wait for it (see appCache in the result and the apps tool). The lease ends after ttl or when your process exits; end it early with release.",
        input_schema: input_schema::<RunArgs>,
        output_schema: out::run,
        hints: CHANGES,
        positional: &[],
    },
    ToolSpec {
        name: "apps",
        title: "Stored simulator apps (app cache)",
        description: "The app cache: built simulator apps keyed by a fingerprint of the project's inputs, so an agent whose native code is unchanged skips the compile. action list (default): every stored app. why: compare the project's current fingerprint with its stored apps and name the inputs that differ. add: store a built .app (target) for a project folder (project). clear: remove one stored app (target = fingerprint) or all. Expo projects with @expo/fingerprint are keyed by native inputs only (a JavaScript change still hits, Debug builds); other projects by every file, so only identical sources hit.",
        input_schema: input_schema::<AppsArgs>,
        output_schema: out::apps,
        hints: Hints { read_only: false, destructive: true, idempotent: false, open_world: false },
        positional: &["action", "target"],
    },
    ToolSpec {
        name: "pool",
        title: "Keep light simulators warm",
        description: "Keep `size` light simulators booted and free in the fast-ios pool, so the next run or lease skips the boot and only installs and launches. Boots only while memory allows (the lease admission rules); free ones are shut down again while memory is short or after the idle limit (idle, default 30m); size 0 shuts down every idle pool simulator. The setting persists. Pass app so warm simulators already have that app's profile; a different profile means a reboot at lease time.",
        input_schema: input_schema::<PoolArgs>,
        output_schema: out::pool,
        hints: CHANGES_IDEMPOTENT,
        positional: &[],
    },
    ToolSpec {
        name: "doctor",
        title: "Check this Mac for fast-ios",
        description: "Check Xcode, iOS runtimes, a simslim watch agent that would fight fast-ios, memory pressure, disk space and the fast-ios state file. Each problem comes with a fix line. Read-only.",
        input_schema: input_schema::<DoctorArgs>,
        output_schema: out::doctor,
        hints: READ_ONLY,
        positional: &[],
    },
];

/// Validates `arguments` against the tool's input schema and decodes them.
pub fn decode<T: DeserializeOwned>(name: &str, arguments: &Map<String, Value>) -> Result<T, FiosError> {
    let value = Value::Object(arguments.clone());
    if let Some(schema) = input_schema_of(name) {
        validate(&value, schema, "arguments")?;
    }
    serde_json::from_value(value).map_err(|e| FiosError::invalid(format!("arguments: {e}")))
}

/// Runs one tool: validates and decodes the arguments, applies the call's
/// device set, calls the backend, and encodes the output as the JSON that
/// `--json` prints and MCP returns as `structuredContent`.
/// The tools whose result also says what the simulators use now and what
/// fast-ios saves (field `savings`).
pub const WITH_SAVINGS: [&str; 11] =
    ["status", "slim", "off", "lease", "release", "leases", "run", "doctor", "lane_start", "lane_list", "lane_stop"];

pub async fn dispatch<B: ToolBackend>(
    backend: &B,
    name: &str,
    arguments: &Map<String, Value>,
    cx: ToolContext,
) -> Result<Value, FiosError> {
    let after = cx.clone();
    let mut out = dispatch_tool(backend, name, arguments, cx).await?;
    if WITH_SAVINGS.contains(&name)
        && let Some(obj) = out.as_object_mut()
        && !obj.contains_key("savings")
    {
        let mut after = after;
        if let Some(set) = arguments.get("deviceSet").and_then(Value::as_str) {
            after.device_set = Some(set.to_string());
        }
        // A figure that cannot be read leaves the field out; it never fails
        // the tool. (The only field that may be missing: older releases and
        // backends without an engine never send it.)
        match backend.savings(after).await {
            Ok(v) if !v.is_null() => {
                obj.insert("savings".into(), v);
            }
            _ => {}
        }
    }
    Ok(out)
}

async fn dispatch_tool<B: ToolBackend>(
    backend: &B,
    name: &str,
    arguments: &Map<String, Value>,
    cx: ToolContext,
) -> Result<Value, FiosError> {
    macro_rules! call {
        ($method:ident, $Args:ty) => {{
            let args: $Args = decode(name, arguments)?;
            let mut cx = cx;
            if let Some(set) = args.device_set() {
                cx.device_set = Some(set.to_string());
            }
            let output = backend.$method(args, cx).await?;
            fios_core::json::to_value(&output).map_err(FiosError::from)
        }};
    }
    match name {
        "status" => call!(status, StatusArgs),
        "profile" => call!(profile, ProfileArgs),
        "slim" => call!(slim, SlimArgs),
        "off" => call!(off, OffArgs),
        "measure" => call!(measure, MeasureArgs),
        "catalog" => call!(catalog, CatalogArgs),
        "lease" => call!(lease, LeaseArgs),
        "release" => call!(release, ReleaseArgs),
        "leases" => call!(leases, LeasesArgs),
        "fold" => call!(fold, FoldArgs),
        "heal" => call!(heal, HealArgs),
        "repairs" => call!(repairs, RepairsArgs),
        "shot" => call!(shot, ShotArgs),
        "run" => call!(run, RunArgs),
        "apps" => call!(apps, AppsArgs),
        "pool" => call!(pool, PoolArgs),
        "doctor" => call!(doctor, DoctorArgs),
        "lane_start" => backend.lane(LaneCall::Start(decode(name, arguments)?), cx).await,
        "lane_list" => backend.lane(LaneCall::List(decode(name, arguments)?), cx).await,
        "lane_shot" => backend.lane(LaneCall::Shot(decode(name, arguments)?), cx).await,
        "lane_tree" => backend.lane(LaneCall::Tree(decode(name, arguments)?), cx).await,
        "lane_tap" => backend.lane(LaneCall::Tap(decode(name, arguments)?), cx).await,
        "lane_type" => backend.lane(LaneCall::Type(decode(name, arguments)?), cx).await,
        "lane_stop" => backend.lane(LaneCall::Stop(decode(name, arguments)?), cx).await,
        _ => Err(FiosError::usage(format!("Unknown tool: {name}."))),
    }
}

/// `--some-flag` -> `someFlag`.
pub fn camel_case(kebab: &str) -> String {
    let mut parts = kebab.split('-').filter(|p| !p.is_empty());
    let mut out = parts.next().unwrap_or("").to_string();
    for p in parts {
        let mut chars = p.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// `someFlag` -> `some-flag`.
pub fn kebab(camel: &str) -> String {
    let mut out = String::new();
    for c in camel.chars() {
        if c.is_uppercase() {
            out.push('-');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// CLI words (everything after the command name) to tool arguments:
/// `--app X --keep a --keep b --boot sim` -> `{"app": "X", "keep": ["a", "b"],
/// "boot": true, "simulator": "sim"}`. `--json` is ignored.
pub fn cli_arguments(spec: &ToolSpec, words: &[String]) -> Result<Map<String, Value>, FiosError> {
    let schema = input_schema_of(spec.name).cloned().unwrap_or_else(|| (spec.input_schema)());
    let empty = Map::new();
    let props = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
    let mut out = Map::new();
    let mut positionals: Vec<&String> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        i += 1;
        let Some(flag) = w.strip_prefix("--") else {
            positionals.push(w);
            continue;
        };
        if w == "--json" {
            continue;
        }
        let key = camel_case(flag);
        let Some(prop) = props.get(&key) else {
            return Err(FiosError::usage(format!("{} has no option {w}.", spec.name)));
        };
        let value = words.get(i);
        match prop.get("type").and_then(Value::as_str) {
            Some("boolean") => {
                out.insert(key, Value::Bool(true));
            }
            Some("array") => {
                let v = value.ok_or_else(|| FiosError::usage(format!("{w} needs a value.")))?;
                let entry = out.entry(key).or_insert_with(|| Value::Array(vec![]));
                if let Value::Array(a) = entry {
                    a.push(Value::String(v.clone()));
                }
                i += 1;
            }
            Some("integer") => {
                let n = value
                    .and_then(|v| v.parse::<i64>().ok())
                    .ok_or_else(|| FiosError::usage(format!("{w} needs a whole number.")))?;
                out.insert(key, Value::from(n));
                i += 1;
            }
            Some("number") => {
                let n = value
                    .and_then(|v| v.parse::<f64>().ok())
                    .and_then(serde_json::Number::from_f64)
                    .ok_or_else(|| FiosError::usage(format!("{w} needs a number.")))?;
                out.insert(key, Value::Number(n));
                i += 1;
            }
            _ => {
                let v = value.ok_or_else(|| FiosError::usage(format!("{w} needs a value.")))?;
                out.insert(key, Value::String(v.clone()));
                i += 1;
            }
        }
    }
    if positionals.len() > spec.positional.len() {
        let how_many =
            if spec.positional.is_empty() { "no".to_string() } else { format!("at most {}", spec.positional.len()) };
        let got: Vec<&str> = positionals.iter().map(|s| s.as_str()).collect();
        return Err(FiosError::usage(format!(
            "{} takes {how_many} positional argument(s); got {}.",
            spec.name,
            got.join(" ")
        )));
    }
    for (key, value) in spec.positional.iter().zip(positionals) {
        out.insert((*key).to_string(), Value::String(value.clone()));
    }
    Ok(out)
}

/// The first required argument the CLI words left out, said in CLI words
/// (`<udid>` or `--device-type <deviceType>`), not as `arguments.udid`.
pub fn missing_cli_argument(spec: &ToolSpec, args: &Map<String, Value>) -> Option<FiosError> {
    let schema = input_schema_of(spec.name)?;
    let required = schema.get("required")?.as_array()?;
    let key = required.iter().filter_map(Value::as_str).find(|k| !args.contains_key(*k))?;
    let what = if spec.positional.contains(&key) { format!("<{key}>") } else { format!("--{} <{key}>", kebab(key)) };
    Some(FiosError::invalid(format!(
        "`fast-ios {}` needs {what}. Nothing was changed. See `fast-ios {} --help`.",
        spec.name, spec.name
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn lane_tools_first_then_swift_order() {
        let names: Vec<&str> = all().iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "lane_start",
                "lane_shot",
                "lane_tree",
                "lane_tap",
                "lane_type",
                "lane_list",
                "lane_stop",
                "status",
                "profile",
                "slim",
                "off",
                "measure",
                "catalog",
                "lease",
                "release",
                "leases",
                "fold",
                "heal",
                "repairs",
                "shot",
                "run",
                "apps",
                "pool",
                "doctor"
            ]
        );
    }

    #[test]
    fn cli_words_become_arguments() {
        let slim = named("slim").unwrap();
        let args = cli_arguments(slim, &words("sim --app X --keep a --keep b --boot --device-set /s --json")).unwrap();
        assert_eq!(
            Value::Object(args),
            json!({"simulator": "sim", "app": "X", "keep": ["a", "b"], "boot": true, "deviceSet": "/s"})
        );
        let shot = named("shot").unwrap();
        let args = cli_arguments(shot, &words("--app A --max-width 400 --scale 0.5")).unwrap();
        assert_eq!(Value::Object(args), json!({"app": "A", "maxWidth": 400, "scale": 0.5}));
    }

    #[test]
    fn cli_mistakes_are_usage_errors() {
        let slim = named("slim").unwrap();
        let e = cli_arguments(slim, &words("--nope")).unwrap_err();
        assert_eq!((e.code(), e.to_string().as_str()), ("usage", "slim has no option --nope."));
        let e = cli_arguments(slim, &words("a b")).unwrap_err();
        assert_eq!(e.to_string(), "slim takes at most 1 positional argument(s); got a b.");
        let e = cli_arguments(named("doctor").unwrap(), &words("x")).unwrap_err();
        assert_eq!(e.to_string(), "doctor takes no positional argument(s); got x.");
        let e = cli_arguments(named("shot").unwrap(), &words("--max-width wide")).unwrap_err();
        assert_eq!(e.to_string(), "--max-width needs a whole number.");
    }

    #[test]
    fn missing_required_is_said_in_cli_words() {
        let release = named("release").unwrap();
        let e = missing_cli_argument(release, &Map::new()).unwrap();
        assert_eq!(
            e.to_string(),
            "`fast-ios release` needs <udid>. Nothing was changed. See `fast-ios release --help`."
        );
        let heal = named("heal").unwrap();
        let args = cli_arguments(heal, &words("sim --app com.x")).unwrap();
        let e = missing_cli_argument(heal, &args).unwrap();
        assert_eq!(
            e.to_string(),
            "`fast-ios heal` needs --seconds <seconds>. Nothing was changed. See `fast-ios heal --help`."
        );
    }

    #[test]
    fn decode_checks_the_schema_first() {
        let mut m = Map::new();
        m.insert("boot".into(), json!("yes"));
        let e = decode::<SlimArgs>("slim", &m).unwrap_err();
        assert_eq!((e.code(), e.to_string().as_str()), ("invalid_arguments", "arguments.simulator is required."));
        m.insert("simulator".into(), json!("booted"));
        m.insert("boot".into(), json!(true));
        let a = decode::<SlimArgs>("slim", &m).unwrap();
        assert!(a.boot && a.simulator == "booted" && a.keep.is_empty());
    }
}
