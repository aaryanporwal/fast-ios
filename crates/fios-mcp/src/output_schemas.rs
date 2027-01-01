//! Output schemas: the shape of each tool's `structuredContent`, which is the
//! same object `fast-ios <command> --json` prints. Written by hand, as in
//! Swift; the golden `tools/list` test keeps them identical.

use serde_json::{Value, json};

use crate::schema::*;

fn simulator_ref() -> Value {
    object(
        &[
            ("udid", string()),
            ("name", string()),
            ("runtime", string_d("Such as \"iOS 27.0\".")),
            ("runtimeIdentifier", string()),
            ("deviceType", nullable("string")),
            ("state", string_d("simctl state before the command ran: Booted, Shutdown, …")),
        ],
        &["udid", "name", "runtime", "runtimeIdentifier", "deviceType", "state"],
    )
}

fn profile_summary() -> Value {
    object(
        &[
            ("name", string_d("\"auto: MyApp.app\", \"full\", or a saved profile name.")),
            ("appPath", nullable("string")),
            ("keepCount", integer()),
            ("disableCount", integer()),
        ],
        &["name", "appPath", "keepCount", "disableCount"],
    )
}

fn replaced() -> Value {
    array_d(
        object(
            &[
                ("udid", string()),
                ("reason", string_d("boot-timeout, boot-failed or not-responding")),
                ("detail", string()),
                ("deleted", boolean_d("Deleted because fast-ios created it; else only dropped from the pool.")),
            ],
            &["udid", "reason", "detail", "deleted"],
        ),
        "Simulators that failed to boot or answer and were retired before this one.",
    )
}

fn memory() -> Value {
    object(
        &[
            ("availableMB", integer_d("Free + inactive + speculative + purgeable memory.")),
            ("totalMB", integer()),
            ("pressure", string_d("Kernel memory pressure: normal, warning or critical.")),
        ],
        &["availableMB", "totalMB", "pressure"],
    )
}

fn policy() -> Value {
    object(
        &[("needMB", integer()), ("reserveMB", integer()), ("maxPressure", string())],
        &["needMB", "reserveMB", "maxPressure"],
    )
}

fn running_simulator() -> Value {
    object(
        &[
            ("udid", string()),
            ("name", string()),
            ("memoryMB", integer()),
            ("leasedBy", nullable_d("string", "Lease owner when an agent holds it.")),
            ("fromPool", boolean_d("fast-ios created it for run and lease.")),
            ("appsRunning", array_d(string(), "Non-Apple apps running on it (not necessarily in front).")),
        ],
        &["udid", "name", "memoryMB", "fromPool", "appsRunning"],
    )
}

fn app_memory() -> Value {
    object(&[("name", string()), ("memoryMB", integer())], &["name", "memoryMB"])
}

/// What the simulators use now and what fast-ios saves
/// (`fios_core::savings::SummaryReport`).
fn savings() -> Value {
    object(
        &[
            ("usingBytes", integer_d("Every running simulator's memory now, lanes included.")),
            (
                "savedBytes",
                integer_d(
                    "What fast-ios saves now: light simulators against full ones, plus the simulators lanes spare.",
                ),
            ),
            (
                "withoutFastIosBytes",
                integer_d("usingBytes + savedBytes: the same simulators and app copies without fast-ios."),
            ),
            ("running", integer_d("Running simulators.")),
            ("measured", integer_d("Running simulators whose memory was read; usingBytes adds up only these.")),
            (
                "light",
                nullable_object(object(
                    &[
                        ("savedBytes", integer()),
                        ("count", integer_d("Running light simulators.")),
                        ("currentBytes", integer()),
                        ("fullBytes", integer_d("What they would use full.")),
                        ("settling", boolean()),
                    ],
                    &["savedBytes", "count", "currentBytes", "fullBytes", "settling"],
                )),
            ),
            (
                "lanes",
                object(
                    &[
                        ("count", integer_d("Lanes running.")),
                        (
                            "simulatorsAvoided",
                            integer_d(
                                "Simulators not booted because lanes share one: every lane but the first in each simulator.",
                            ),
                        ),
                        (
                            "savedBytes",
                            integer_d("Those simulators at the size the shared one uses now without its lanes."),
                        ),
                    ],
                    &["count", "simulatorsAvoided", "savedBytes"],
                ),
            ),
            (
                "basis",
                string_d(
                    "How the full size of a light simulator is known: measured, measured on the same model, or estimated.",
                ),
            ),
            ("estimate", nullable_d("string", "The published figure used when nothing was measured on this Mac.")),
            ("settling", boolean_d("A simulator started under 3 minutes ago; its memory is still climbing.")),
            ("summary", string_d("The same figures in one sentence, for people.")),
        ],
        &[
            "usingBytes",
            "savedBytes",
            "withoutFastIosBytes",
            "running",
            "measured",
            "light",
            "lanes",
            "basis",
            "estimate",
            "settling",
            "summary",
        ],
    )
}

/// `schema` with an optional `savings` field.
fn plus_savings(mut schema: Value) -> Value {
    if let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        props.insert(
            "savings".into(),
            json!({"type": ["object", "null"], "properties": savings()["properties"], "required": savings()["required"],
                   "additionalProperties": false,
                   "description": "What the simulators use now and what fast-ios saves (light simulators and lanes). Absent when it could not be read."}),
        );
    }
    schema
}

/// `{"type": ["object", "null"], "properties": <the object's properties>}`.
fn nullable_object(of: Value) -> Value {
    json!({"type": ["object", "null"], "properties": of["properties"].clone()})
}

fn app_cache() -> Value {
    nullable_d(
        "object",
        "Whether the app came from the app cache: status hit, built, waited or miss; fingerprint; kind (expo or files); builtAt; savedSeconds; message. null when the cache was not used.",
    )
}

fn granted() -> Value {
    array_d(string(), "Permissions granted before launch with simctl privacy.")
}

fn heal_event() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("event", string_d("healing, repaired, repair-failed, ignored, cap-reached or stopped")),
            ("time", string()),
            ("udid", string()),
            ("bundleIdentifier", string()),
            ("label", string()),
            ("machService", string()),
            ("process", string()),
            ("why", string()),
            ("evidence", string()),
            ("repairMs", integer()),
            ("savedToProfile", boolean()),
        ],
        &["schemaVersion", "event", "time", "udid", "bundleIdentifier"],
    )
}

fn cached_app() -> Value {
    object(
        &[
            ("fingerprint", string()),
            ("kind", string_d("expo (native inputs only) or files (every file).")),
            ("projectID", string()),
            ("projectName", string()),
            ("configuration", string()),
            ("variant", nullable("string")),
            ("bundleIdentifier", string()),
            ("appName", string()),
            ("app", string_d("Path of the stored .app.")),
            ("architectures", strings()),
            ("xcodeVersion", string()),
            ("builtAt", string()),
            ("storedAt", string()),
            ("lastUsedAt", string()),
            ("sizeBytes", integer()),
            ("buildSeconds", nullable("number")),
        ],
        &["fingerprint", "kind", "projectID", "configuration", "bundleIdentifier", "app", "builtAt", "sizeBytes"],
    )
}

pub fn status() -> Value {
    plus_savings(status_without_savings())
}

fn status_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("deviceSet", nullable("string")),
            (
                "simulators",
                array(object(
                    &[
                        ("udid", string()),
                        ("name", string()),
                        ("runtime", string()),
                        ("runtimeIdentifier", string()),
                        ("deviceType", nullable("string")),
                        ("state", string()),
                        ("slim", boolean()),
                        ("disabledCount", integer()),
                        ("profileName", nullable("string")),
                        ("processes", nullable("integer")),
                        ("memoryBytes", nullable("integer")),
                        ("lease", nullable_object(status_lease())),
                        ("environment", nullable_d("string", "App environment it is recorded as signed in to.")),
                        (
                            "idleSeconds",
                            nullable_d("integer", "Pool simulators nobody holds: seconds since the last lease ended."),
                        ),
                    ],
                    &[
                        "udid",
                        "name",
                        "runtime",
                        "runtimeIdentifier",
                        "deviceType",
                        "state",
                        "slim",
                        "disabledCount",
                        "profileName",
                        "processes",
                        "memoryBytes",
                    ],
                )),
            ),
            ("memory", nullable_object(memory())),
            ("queue", array_d(queued_request(), "Requests waiting for a simulator, first in line first.")),
            (
                "notice",
                nullable_object(object(
                    &[("title", string()), ("detail", string_d("What fast-ios is doing about it."))],
                    &["title", "detail"],
                )),
            ),
        ],
        &["schemaVersion", "deviceSet", "simulators"],
    )
}

fn status_lease() -> Value {
    object(
        &[
            ("owner", string_d("The session or process that holds it.")),
            ("ownerPid", nullable("integer")),
            ("status", string_d("preparing or ready")),
            ("leasedAt", string()),
            ("heldSeconds", integer()),
            ("expiresAt", string()),
            ("remainingSeconds", integer()),
        ],
        &["owner", "ownerPid", "status", "leasedAt", "heldSeconds", "expiresAt", "remainingSeconds"],
    )
}

fn queued_request() -> Value {
    object(
        &[
            ("position", integer_d("1 for the first in line.")),
            ("owner", string()),
            ("waitingSeconds", integer()),
            ("waitingFor", nullable_d("string", "memory, queue or held")),
            ("detail", nullable("string")),
            ("udid", nullable_d("string", "A specific simulator asked for.")),
            ("environment", nullable("string")),
        ],
        &["position", "owner", "waitingSeconds", "waitingFor", "detail", "udid", "environment"],
    )
}

fn reclaimed() -> Value {
    array_d(string(), "What fast-ios did to free memory while this request waited.")
}

pub fn profile() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("app", string()),
            ("bundleIdentifier", nullable("string")),
            (
                "profile",
                object(
                    &[("name", string()), ("appPath", string()), ("keep", map(strings())), ("disable", strings())],
                    &["name", "keep", "disable"],
                ),
            ),
            (
                "matchedRules",
                array(object(
                    &[("trigger", string()), ("reason", string()), ("keep", strings())],
                    &["trigger", "reason", "keep"],
                )),
            ),
            ("catalogCount", integer()),
            ("neverDisabled", strings()),
        ],
        &["schemaVersion", "app", "bundleIdentifier", "profile", "matchedRules", "catalogCount", "neverDisabled"],
    )
}

pub fn slim() -> Value {
    plus_savings(slim_without_savings())
}

fn slim_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("simulator", simulator_ref()),
            ("profile", profile_summary()),
            ("disabled", strings()),
            ("reenabled", strings()),
            ("booted", boolean()),
            ("verified", boolean_d("Booted and launchd reports every override.")),
            ("notHonoured", strings()),
            ("log", strings()),
        ],
        &["schemaVersion", "simulator", "profile", "disabled", "reenabled", "booted", "verified", "notHonoured", "log"],
    )
}

pub fn off() -> Value {
    plus_savings(off_without_savings())
}

fn off_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("simulator", simulator_ref()),
            ("reenabled", strings()),
            ("alreadyStock", boolean()),
            ("booted", boolean()),
            ("log", strings()),
        ],
        &["schemaVersion", "simulator", "reenabled", "alreadyStock", "booted", "log"],
    )
}

pub fn measure() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("simulator", simulator_ref()),
            ("processCount", integer()),
            ("totalBytes", integer()),
            (
                "processes",
                array(object(
                    &[("pid", integer()), ("name", string()), ("bytes", integer())],
                    &["pid", "name", "bytes"],
                )),
            ),
        ],
        &["schemaVersion", "simulator", "processCount", "totalBytes", "processes"],
    )
}

pub fn catalog() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("slimmableCount", integer()),
            (
                "categories",
                array(object(
                    &[
                        ("id", string()),
                        ("name", string()),
                        ("description", string()),
                        ("downside", string()),
                        ("approxMemoryMB", integer()),
                        (
                            "services",
                            array(object(&[("label", string()), ("description", string())], &["label", "description"])),
                        ),
                    ],
                    &["id", "name", "description", "downside", "approxMemoryMB", "services"],
                )),
            ),
            ("neverDisabled", array(object(&[("label", string()), ("reason", string())], &["label", "reason"]))),
        ],
        &["schemaVersion", "slimmableCount", "categories", "neverDisabled"],
    )
}

pub fn lease() -> Value {
    plus_savings(lease_without_savings())
}

fn lease_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("status", string_d("leased or refused")),
            ("udid", nullable("string")),
            ("name", nullable("string")),
            ("deviceSet", nullable("string")),
            ("runtime", nullable("string")),
            ("deviceType", nullable("string")),
            (
                "profile",
                nullable_d(
                    "string",
                    "Name of the light set: \"full\" is every optional service off, not a full simulator (see light).",
                ),
            ),
            ("light", nullable_d("boolean", "The simulator runs light.")),
            ("source", nullable_d("string", "reused-booted, booted-shut-down or created")),
            ("owner", nullable("string")),
            ("ownerPid", nullable("integer")),
            ("expiresAt", nullable("string")),
            ("waitedSeconds", number()),
            ("prepareSeconds", nullable("number")),
            ("cloned", boolean_d("Copied from a light template (skips first-start setup).")),
            ("replaced", replaced()),
            ("message", nullable_d("string", "Refused: the outcome and why, in one sentence.")),
            ("reason", nullable_d("string", "memory, queue, or held (the simulator asked for stayed held)")),
            ("detail", nullable("string")),
            ("queuePosition", nullable("integer")),
            ("environment", nullable_d("string", "App environment the simulator is recorded as signed in to.")),
            (
                "environmentMatched",
                boolean_d(
                    "Already signed in to the requested environment; false: sign in, and later requests reuse it.",
                ),
            ),
            ("reclaimed", reclaimed()),
            ("memory", nullable_object(memory())),
            ("policy", nullable_object(policy())),
            (
                "usage",
                json!({"type": ["array", "null"], "items": string(), "description": "Refused: what uses the memory, in plain words."}),
            ),
            ("nextStep", nullable_d("string", "Refused: what to do now, with the exact flag or command.")),
            (
                "simulators",
                json!({"type": ["array", "null"], "items": running_simulator(),
                       "description": "Refused for memory: the running simulators of this device set, largest first."}),
            ),
            (
                "largestApps",
                json!({"type": ["array", "null"], "items": app_memory(),
                       "description": "Refused for memory: the largest apps outside the simulators."}),
            ),
        ],
        &["schemaVersion", "status", "udid", "waitedSeconds"],
    )
}

pub fn release() -> Value {
    plus_savings(release_without_savings())
}

fn release_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("udid", string()),
            ("status", string_d("released or not-leased")),
            ("detail", string_d("Why the lease had already ended, when its simulator stayed off.")),
        ],
        &["schemaVersion", "udid", "status"],
    )
}

pub fn leases() -> Value {
    plus_savings(leases_without_savings())
}

fn leases_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("deviceSet", nullable("string")),
            (
                "leases",
                array(object(
                    &[
                        ("udid", string()),
                        ("name", nullable("string")),
                        ("owner", string()),
                        ("ownerPid", nullable("integer")),
                        ("ownerAlive", nullable("boolean")),
                        ("status", string_d("preparing or ready")),
                        ("profile", string()),
                        ("leasedAt", string()),
                        ("expiresAt", string()),
                        ("remainingSeconds", integer()),
                    ],
                    &[
                        "udid",
                        "name",
                        "owner",
                        "ownerPid",
                        "ownerAlive",
                        "status",
                        "profile",
                        "leasedAt",
                        "expiresAt",
                        "remainingSeconds",
                    ],
                )),
            ),
            (
                "pool",
                array(object(
                    &[
                        ("udid", string()),
                        ("name", string()),
                        ("deviceSet", nullable("string")),
                        ("runtime", string()),
                        ("deviceType", string()),
                        ("createdAt", string()),
                        ("adopted", boolean()),
                        ("draining", boolean()),
                    ],
                    &["udid", "name", "deviceSet", "runtime", "deviceType", "createdAt", "adopted", "draining"],
                )),
            ),
            (
                "queue",
                array(object(
                    &[("owner", string()), ("pid", integer()), ("enqueuedAt", string())],
                    &["owner", "pid", "enqueuedAt"],
                )),
            ),
            ("released", strings()),
            (
                "endedWhileOff",
                array_d(string(), "Leases ended in the last day because the simulator stayed off, and what to do."),
            ),
            ("memory", memory()),
            (
                "shutDown",
                array_d(
                    object(
                        &[("udid", string()), ("reason", string_d("memory, idle or over-size"))],
                        &["udid", "reason"],
                    ),
                    "Free pool simulators this call shut down, and why.",
                ),
            ),
            ("poolStatus", array_d(string(), "One line per pool simulator: what it does and what happens next.")),
        ],
        &["schemaVersion", "deviceSet", "leases", "pool", "queue", "released", "memory"],
    )
}

pub fn fold() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("udid", string()),
            ("name", string()),
            ("position", string_d("closed, half-open or open.")),
            ("angle", number_d("The hinge, from 0 (closed) to 180 (open).")),
            (
                "orientation",
                string_d("How the device is held: portrait, landscape-left, landscape-right or upside-down."),
            ),
            ("screen", string_d("The screen that shows the app: outer or inner.")),
            (
                "screenWidth",
                integer_d(
                    "That screen's own size in pixels. A screenshot can be turned: open and held portrait, it is wide.",
                ),
            ),
            ("screenHeight", integer()),
        ],
        &["schemaVersion", "udid", "name", "position", "angle", "orientation", "screen", "screenWidth", "screenHeight"],
    )
}

pub fn heal() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("udid", string()),
            ("bundleIdentifier", string()),
            ("events", array(heal_event())),
            ("repaired", integer()),
        ],
        &["schemaVersion", "udid", "bundleIdentifier", "events", "repaired"],
    )
}

pub fn repairs() -> Value {
    object(
        &[("schemaVersion", integer()), ("repairs", array(heal_event())), ("learned", map(strings()))],
        &["schemaVersion", "repairs", "learned"],
    )
}

pub fn shot() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("simulator", simulator_ref()),
            ("simulatorSource", string_d("given, booted-slim or booted-now.")),
            ("bundleId", string()),
            ("appPath", string()),
            ("installed", boolean_d("False when the same build was already installed.")),
            ("url", nullable("string")),
            ("openPromptAccepted", nullable_d("boolean", "Whether an \"Open in …?\" prompt appeared and was tapped.")),
            ("urlNote", nullable("string")),
            (
                "taps",
                array(object(
                    &[
                        ("target", string()),
                        ("tapped", boolean()),
                        ("place", nullable_d("string", "app, or system for a system alert's button.")),
                        ("note", nullable_d("string", "Why it was not tapped.")),
                    ],
                    &["target", "tapped"],
                )),
            ),
            (
                "screen",
                string_d(
                    "Only on a simulator that folds (iPhone Duo): the screen photographed, outer (closed) or inner (open).",
                ),
            ),
            (
                "steps",
                array(object(
                    &[
                        ("step", string()),
                        ("done", boolean()),
                        ("place", nullable_d("string", "app, or system for a system alert's button.")),
                        ("note", nullable_d("string", "Why it was not done, or has no picture.")),
                        ("screenshot", string_d("For a hold: the picture taken while the finger was down.")),
                    ],
                    &["step", "done"],
                )),
            ),
            ("screenshot", string_d("Path of the PNG, or of the JPEG with jpeg.")),
            ("screenshotBytes", integer()),
            ("screenshotWidth", integer()),
            ("screenshotHeight", integer()),
            (
                "screenRect",
                array_d(
                    integer(),
                    "Only with frame: where the screen is in the picture, in pixels: x, y, width, height.",
                ),
            ),
            (
                "pixelsPerPoint",
                nullable_d(
                    "number",
                    "Multiply a tree frame by this to find it in the PNG; with frame, then add the x and y of screenRect.",
                ),
            ),
            (
                "treeSession",
                nullable_d(
                    "string",
                    "started (this shot paid for the runner start), reused (fast), off, or null without a tree.",
                ),
            ),
            ("granted", granted()),
            ("screenStable", boolean_d("The screen settled before the timeout (see screenStability).")),
            (
                "screenStability",
                string_d(
                    "identical, small-animation (under 1% of the screen kept moving, ignored) or still-changing (timeout).",
                ),
            ),
            (
                "changedPercent",
                nullable_d("number", "Largest share of the screen that changed between the last screenshots."),
            ),
            ("waitText", nullable("string")),
            ("waitTextFound", nullable("boolean")),
            ("treeStatus", string_d("ok, skipped, unavailable or failed.")),
            ("treeNote", nullable_d("string", "Why the tree is missing, or how it was read.")),
            ("tree", nullable_d("string", "One element per line: Type \"label\" id=… value=\"…\" [x,y,w,h].")),
            ("treeElements", nullable("integer")),
            ("appCache", app_cache()),
            ("timings", array(object(&[("step", string()), ("ms", integer())], &["step", "ms"]))),
            ("totalMs", integer()),
            ("log", strings()),
        ],
        &[
            "schemaVersion",
            "simulator",
            "simulatorSource",
            "bundleId",
            "appPath",
            "installed",
            "url",
            "openPromptAccepted",
            "urlNote",
            "screenshot",
            "screenshotBytes",
            "screenshotWidth",
            "screenshotHeight",
            "pixelsPerPoint",
            "treeSession",
            "granted",
            "screenStable",
            "screenStability",
            "changedPercent",
            "waitText",
            "waitTextFound",
            "treeStatus",
            "treeNote",
            "tree",
            "treeElements",
            "timings",
            "totalMs",
            "log",
        ],
    )
}

pub fn run() -> Value {
    plus_savings(run_without_savings())
}

fn run_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("udid", string()),
            ("name", string()),
            ("app", string()),
            ("appSource", string()),
            ("bundleIdentifier", nullable("string")),
            ("profile", profile_summary()),
            ("simulatorSource", string_d("leased or given")),
            ("leaseExpiresAt", nullable("string")),
            ("launched", boolean()),
            ("pid", nullable("integer")),
            ("url", nullable("string")),
            ("granted", granted()),
            ("cloned", boolean_d("The leased simulator was copied from a light template.")),
            ("replaced", replaced()),
            ("appCache", app_cache()),
            ("environment", nullable_d("string", "App environment the simulator is recorded as signed in to.")),
            ("environmentMatched", boolean_d("Already signed in to the requested environment.")),
            (
                "seconds",
                object(
                    &[
                        ("waited", number()),
                        ("simulator", number()),
                        ("install", number()),
                        ("launch", number()),
                        ("total", number()),
                    ],
                    &["waited", "simulator", "install", "launch", "total"],
                ),
            ),
            ("log", strings()),
        ],
        &[
            "schemaVersion",
            "udid",
            "name",
            "app",
            "appSource",
            "bundleIdentifier",
            "profile",
            "simulatorSource",
            "leaseExpiresAt",
            "launched",
            "pid",
            "url",
            "granted",
            "seconds",
            "log",
        ],
    )
}

pub fn apps() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("action", string()),
            ("folder", string_d("The cache folder.")),
            (
                "apps",
                array_d(
                    cached_app(),
                    "list: stored apps, most recently used first. add: the stored app. clear: what was removed.",
                ),
            ),
            ("totalBytes", integer()),
            ("maxBytes", integer()),
            (
                "why",
                nullable_d(
                    "object",
                    "why: fingerprint, kind, hit (bool), comparedWith (fingerprint or null), changed/added/removed input names, message.",
                ),
            ),
            ("message", string()),
        ],
        &["schemaVersion", "action", "folder", "apps", "totalBytes", "maxBytes", "why", "message"],
    )
}

pub fn pool() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("size", integer()),
            ("free", strings()),
            ("booted", strings()),
            ("shortBecause", nullable("string")),
            (
                "memory",
                object(
                    &[("availableMB", integer()), ("totalMB", integer()), ("pressure", string())],
                    &["availableMB", "totalMB", "pressure"],
                ),
            ),
            ("log", strings()),
        ],
        &["schemaVersion", "size", "free", "booted", "shortBecause", "memory", "log"],
    )
}

pub fn doctor() -> Value {
    plus_savings(doctor_without_savings())
}

fn doctor_without_savings() -> Value {
    object(
        &[
            ("schemaVersion", integer()),
            ("ok", boolean()),
            (
                "checks",
                array(object(
                    &[
                        ("id", string()),
                        ("status", string_d("ok, warn or fail")),
                        ("summary", string()),
                        ("fix", nullable("string")),
                    ],
                    &["id", "status", "summary", "fix"],
                )),
            ),
            ("canStartSimulator", boolean_d("A new simulator could start now: the rule lease and run use.")),
        ],
        &["schemaVersion", "ok", "checks"],
    )
}

/// One lane, as lane_start and lane_list return it.
fn lane() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": string_d("The lane id, such as \"l-1a2b3c4d\": pass it as lane."),
            "udid": string_d("The simulator the lane runs in."),
            "bundleId": string(),
            "executable": string(),
            "pid": integer_d("The app's process id."),
            "dir": string_d("The lane's folder: socket, log, HOME."),
            "startedAt": string(),
            "startSeconds": number(),
            "alive": boolean_d("The pid still runs this lane's executable."),
        },
        "required": ["id", "udid", "bundleId", "pid", "dir", "startSeconds", "alive"],
    })
}

/// An object whose listed fields are required and whose other fields are allowed.
fn open_object(properties: &[(&str, Value)], required: &[&str]) -> Value {
    let mut o = object(properties, required);
    if let Some(m) = o.as_object_mut() {
        m.remove("additionalProperties");
    }
    o
}

pub fn lane_start() -> Value {
    plus_savings(lane_start_without_savings())
}

fn lane_start_without_savings() -> Value {
    open_object(
        &[
            ("schemaVersion", integer()),
            ("simulator", string_d("The simulator the lanes run in.")),
            (
                "simulatorSource",
                string_d(
                    "\"given\" (simulator argument), \"shared\" (the lanes simulator, reused) or \"leased\" (leased now for lanes).",
                ),
            ),
            ("lanes", array(lane())),
            (
                "warning",
                nullable_d(
                    "string",
                    "Set when the app is of a kind not tested in a lane; says what to use if it fails.",
                ),
            ),
            ("failed", nullable_d("string", "Why some copies did not start, when others did.")),
        ],
        &["schemaVersion", "simulator", "simulatorSource", "lanes"],
    )
}

pub fn lane_list() -> Value {
    plus_savings(lane_list_without_savings())
}

fn lane_list_without_savings() -> Value {
    open_object(
        &[
            ("schemaVersion", integer()),
            ("lanes", array(lane())),
            ("sharedSimulator", nullable_d("string", "The simulator fast-ios leased for lanes, if any.")),
        ],
        &["schemaVersion", "lanes", "sharedSimulator"],
    )
}

pub fn lane_shot() -> Value {
    open_object(
        &[
            ("schemaVersion", integer()),
            ("lane", string()),
            ("path", string_d("The PNG.")),
            ("bytes", integer()),
            ("width", number()),
            ("height", number()),
            ("scale", number()),
        ],
        &["schemaVersion", "lane", "path"],
    )
}

pub fn lane_tree() -> Value {
    open_object(
        &[
            ("schemaVersion", integer()),
            ("lane", string()),
            (
                "elements",
                array_d(
                    json!({"type": "object"}),
                    "label, identifier, value, traits, frame [x, y, width, height] in points.",
                ),
            ),
        ],
        &["schemaVersion", "lane", "elements"],
    )
}

pub fn lane_tap() -> Value {
    open_object(
        &[
            ("schemaVersion", integer()),
            ("lane", string()),
            ("via", string_d("focus (text field), control (touch-up action) or accessibility (activation).")),
            ("x", number()),
            ("y", number()),
        ],
        &["schemaVersion", "lane", "via"],
    )
}

pub fn lane_type() -> Value {
    open_object(
        &[("schemaVersion", integer()), ("lane", string()), ("target", string_d("The class that took the text."))],
        &["schemaVersion", "lane"],
    )
}

pub fn lane_stop() -> Value {
    plus_savings(lane_stop_without_savings())
}

fn lane_stop_without_savings() -> Value {
    open_object(
        &[
            ("schemaVersion", integer()),
            ("stopped", array(string())),
            ("released", nullable_d("string", "The lanes simulator, released because no lane runs on it any more.")),
        ],
        &["schemaVersion", "stopped", "released"],
    )
}
