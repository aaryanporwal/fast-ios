//! Every tool through `fios_mcp::tools::dispatch` on [`DirectBackend`],
//! with a fake simctl: outputs match the tool's output schema and the keys
//! of the Swift binary's `--json` goldens, argument checks give Swift's
//! messages, and the device set, progress and cancellation reach the call.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use fios_core::model::MemoryStatus;
use fios_fake::FakeSim;
use fios_mcp::resources::{LOGS_URI, ResourceBody, SIMULATORS_URI};
use fios_mcp::{Phase, Progress, ProgressUpdate, ResourceBackend, ToolContext};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::*;

// MARK: - Harness

/// One temporary folder for the state, the disabled stores and the app
/// cache of this test binary.
fn root() -> &'static Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| tempfile::tempdir().unwrap()).path()
}

static STATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Tests that touch state run one at a time, each from empty lease tables.
async fn fresh() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = STATE_LOCK.lock().await;
    let state = root().join("state");
    fios_host::paths::override_state_dir(Some(state.clone()));
    fios_sim::disabled_store::override_root(Some(root().join("private-var-tmp")));
    fios_cache::override_cache_dir(Some(root().join("cache")));
    for f in ["leases.json", "templates.json", "pool.json", "state.json"] {
        let _ = std::fs::remove_file(state.join(f));
    }
    guard
}

/// A fake simctl whose runtime honours the disabled store.
fn fake() -> FakeSim {
    let sim = FakeSim::new();
    sim.honour_with(|udid| fios_sim::disabled_store::disabled_labels(udid).into_iter().collect());
    sim
}

fn roomy() -> MemoryStatus {
    MemoryStatus { available_mb: 16_000, total_mb: 24_576, pressure: "normal".into() }
}

fn critical() -> MemoryStatus {
    MemoryStatus { available_mb: 900, total_mb: 24_576, pressure: "critical".into() }
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

async fn call(name: &str, arguments: Value, cx: ToolContext) -> Result<Value, FiosError> {
    fios_mcp::tools::dispatch(&DirectBackend::new(), name, &args(arguments), cx).await
}

/// The output matches the tool's published output schema.
fn assert_schema(name: &str, out: &Value) {
    let spec = fios_mcp::tools::named(name).unwrap();
    if let Err(e) = fios_mcp::schema::validate(out, &(spec.output_schema)(), "structuredContent") {
        panic!("{name}: {e}\n{out:#}");
    }
}

fn golden(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/swift/json").join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Sorted, so the check holds whether or not serde_json keeps insertion
/// order (GPUI turns on `preserve_order` in a whole-workspace build).
fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
    k.sort();
    k
}

/// Same keys at the top and in the first row of each named list.
fn assert_keys_like_golden(name: &str, out: &Value, lists: &[&str]) {
    let g = golden(name);
    // `savings` is new since the Swift goldens: what the simulators use and save.
    let ours: Vec<String> = keys(out).into_iter().filter(|k| k != "savings").collect();
    let theirs: Vec<String> = keys(&g).into_iter().filter(|k| k != "savings").collect();
    assert_eq!(ours, theirs, "{name}: top-level keys");
    if fios_mcp::tools::WITH_SAVINGS.contains(&name) {
        assert!(out["savings"]["summary"].is_string(), "{name}: savings\n{out:#}");
    }
    for list in lists {
        let ours = out[list].get(0).unwrap_or_else(|| panic!("{name}: {list} is empty"));
        let theirs = g[list].get(0).unwrap_or_else(|| panic!("golden {name}: {list} is empty"));
        assert_eq!(keys(ours), keys(theirs), "{name}: keys of {list}[0]");
    }
}

fn sample_app() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/Sample.app")
}

fn recorder() -> (Arc<Mutex<Vec<ProgressUpdate>>>, Progress) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    (seen, Progress::new(move |u| s.lock().unwrap().push(u)))
}

fn messages(seen: &Mutex<Vec<ProgressUpdate>>) -> Vec<String> {
    seen.lock().unwrap().iter().filter_map(|u| u.message.clone()).collect()
}

fn set_folder(name: &str) -> String {
    let dir = root().join("sets").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(dir).unwrap().display().to_string()
}

// MARK: - Read-only tools

#[tokio::test]
async fn catalog_is_the_swift_catalog() {
    let out = call("catalog", json!({}), ToolContext::new()).await.unwrap();
    assert_schema("catalog", &out);
    assert_eq!(out, golden("catalog"));
}

#[tokio::test]
async fn status_lists_the_set_of_the_call() {
    let _g = fresh().await;
    let sim = fake();
    sim.add_device("iPhone 18 Pro", "Shutdown");
    let set = set_folder("status");
    let out = sim.run(call("status", json!({"deviceSet": set}), ToolContext::new())).await.unwrap();
    assert_schema("status", &out);
    assert_keys_like_golden("status", &out, &["simulators"]);
    assert_eq!(out["deviceSet"], json!(set));
    let row = &out["simulators"][0];
    assert_eq!(row["runtime"], "iOS 27.0");
    assert_eq!(row["slim"], false);
    assert_eq!(row["profileName"], Value::Null);

    // Without one, the default set (nothing in the environment here).
    let out = sim.run(call("status", json!({}), ToolContext::new())).await.unwrap();
    assert_eq!(out["deviceSet"], Value::Null);
    // The server's set applies when the call names none.
    let cx = ToolContext::new().with_device_set(Some(set.clone()));
    let out = sim.run(call("status", json!({}), cx)).await.unwrap();
    assert_eq!(out["deviceSet"], json!(set));
}

#[tokio::test]
async fn a_missing_device_set_folder_is_created_like_swift() {
    let _g = fresh().await;
    let sim = fake();
    let dir = root().join("sets").join("new-one").join("nested");
    let _ = std::fs::remove_dir_all(&dir);
    let out =
        sim.run(call("status", json!({"deviceSet": dir.display().to_string()}), ToolContext::new())).await.unwrap();
    assert!(dir.is_dir());
    assert!(out["deviceSet"].as_str().unwrap().ends_with("new-one/nested"));

    let file = root().join("sets").join("a-file");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "x").unwrap();
    let e = sim.run(call("status", json!({"deviceSet": file.display().to_string()}), ToolContext::new())).await;
    let e = e.unwrap_err();
    assert_eq!(e.code(), "simulator");
    assert!(e.to_string().ends_with(
        "is a file, not a folder. Pass a folder for --set, or leave --set out to use your normal simulators."
    ));
}

#[tokio::test]
async fn calls_at_the_same_time_keep_their_own_device_sets() {
    let _g = fresh().await;
    let sim = fake();
    let (a, b) = (set_folder("a"), set_folder("b"));
    let (x, y) = sim
        .run(async {
            tokio::join!(
                call("status", json!({"deviceSet": a}), ToolContext::new()),
                call("leases", json!({"deviceSet": b}), ToolContext::new()),
            )
        })
        .await;
    assert_eq!(x.unwrap()["deviceSet"], json!(a));
    assert_eq!(y.unwrap()["deviceSet"], json!(b));
    assert_eq!(fios_sim::simctl::device_set(), None, "nothing leaks out of a call");
}

#[tokio::test]
async fn profile_reads_the_app() {
    let _g = fresh().await;
    let app = sample_app().display().to_string();
    let out = call("profile", json!({"app": app, "keep": ["widgets"]}), ToolContext::new()).await.unwrap();
    assert_schema("profile", &out);
    assert_keys_like_golden("profile", &out, &["matchedRules"]);
    assert_eq!(out["bundleIdentifier"], "dev.fastios.sample");
    assert_eq!(out["profile"]["name"], "auto: Sample.app");

    let e = call("profile", json!({"app": app, "keep": ["not-a-service"]}), ToolContext::new()).await.unwrap_err();
    assert_eq!(e.code(), "usage");
}

#[tokio::test]
async fn repairs_and_doctor_have_the_swift_keys() {
    let _g = fresh().await;
    let out = call("repairs", json!({"limit": 5}), ToolContext::new()).await.unwrap();
    assert_schema("repairs", &out);
    assert_eq!(keys(&out), keys(&golden("repairs")));

    let sim = fake();
    let out = sim.run(call("doctor", json!({}), ToolContext::new())).await.unwrap();
    assert_schema("doctor", &out);
    assert_keys_like_golden("doctor", &out, &["checks"]);
}

#[tokio::test]
async fn apps_lists_the_cache_and_refuses_unknown_actions() {
    let _g = fresh().await;
    let out = call("apps", json!({}), ToolContext::new()).await.unwrap();
    assert_schema("apps", &out);
    assert_eq!(keys(&out), keys(&golden("apps")));
    assert_eq!(out["action"], "list");
    assert_eq!(
        out["message"],
        "No stored apps. Store one with `fast-ios apps add <app> --project <folder>`, or run with --build."
    );
    let e = call("apps", json!({"action": "nuke"}), ToolContext::new()).await.unwrap_err();
    assert_eq!(e.code(), "invalid_arguments");
    assert_eq!(
        e.to_string(),
        "apps takes list, why, add or clear; got nuke. Nothing was changed. See `fast-ios apps --help`."
    );
}

// MARK: - Slim and off

#[tokio::test]
async fn slim_and_off_report_progress_and_match_the_schema() {
    let _g = fresh().await;
    let sim = fake();
    let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
    let (seen, progress) = recorder();
    let cx = ToolContext::new().with_progress(progress);
    let out = sim.run(call("slim", json!({"simulator": udid, "full": true, "boot": true}), cx)).await.unwrap();
    assert_schema("slim", &out);
    assert_eq!(out["profile"]["name"], "full");
    assert_eq!(out["booted"], true);
    assert_eq!(out["verified"], true);
    let said = messages(&seen);
    assert!(said.iter().any(|m| m == Phase::Slimming.message()), "{said:?}");
    assert!(said.iter().any(|m| m == Phase::Booting.message()), "{said:?}");
    for line in out["log"].as_array().unwrap() {
        assert!(said.iter().any(|m| m == line.as_str().unwrap()), "{line} reached progress");
    }
    let updates = seen.lock().unwrap().clone();
    assert!(updates.windows(2).all(|w| w[1].progress > w[0].progress));

    let out = sim.run(call("off", json!({"simulator": udid}), ToolContext::new())).await.unwrap();
    assert_schema("off", &out);
    assert_eq!(out["alreadyStock"], false);
    let out = sim.run(call("off", json!({"simulator": udid}), ToolContext::new())).await.unwrap();
    assert_eq!(out["alreadyStock"], true);
    fios_sim::disabled_store::remove(&udid);
}

#[tokio::test]
async fn an_unknown_simulator_is_a_simulator_error() {
    let _g = fresh().await;
    let sim = fake();
    let e = sim.run(call("measure", json!({"simulator": "nope"}), ToolContext::new())).await.unwrap_err();
    assert_eq!(e.code(), "simulator");
}

// MARK: - Leases and the pool

#[tokio::test]
async fn lease_leases_then_leases_lists_it_like_swift() {
    let _g = fresh().await;
    let sim = fake();
    let set = set_folder("lease");
    let (seen, progress) = recorder();
    let cx = ToolContext::new().with_progress(progress);
    let out = fios_lease::with_memory(
        roomy(),
        sim.run(call("lease", json!({"full": true, "owner": "agent-1", "deviceSet": set}), cx)),
    )
    .await
    .unwrap();
    assert_schema("lease", &out);
    assert_eq!(out["status"], "leased");
    assert_eq!(out["source"], "created");
    assert_eq!(out["deviceSet"], json!(set));
    assert_eq!(out["profile"], "full");
    assert_eq!(out["light"], true, "\"full\" names the light set, not a full simulator");
    let said = messages(&seen);
    assert!(said.iter().any(|m| m == Phase::Booting.message()), "{said:?}");
    let udid = out["udid"].as_str().unwrap().to_string();

    let listed =
        fios_lease::with_memory(roomy(), sim.run(call("leases", json!({"deviceSet": set}), ToolContext::new())))
            .await
            .unwrap();
    assert_schema("leases", &listed);
    assert_keys_like_golden("leases", &listed, &["leases", "pool"]);
    assert_eq!(listed["leases"][0]["udid"], json!(udid));
    assert_eq!(listed["leases"][0]["owner"], "agent-1");

    let released = sim.run(call("release", json!({"udid": udid, "deviceSet": set}), ToolContext::new())).await.unwrap();
    assert_schema("release", &released);
    let mut released = released;
    assert!(released.as_object_mut().unwrap().remove("savings").is_some(), "release says what is saved");
    assert_eq!(released, json!({"schemaVersion": 1, "udid": udid, "status": "released"}));
    let again = sim.run(call("release", json!({"udid": udid}), ToolContext::new())).await.unwrap();
    assert_eq!(again["status"], "not-leased");
    fios_sim::disabled_store::remove(&udid);
}

#[tokio::test]
async fn a_memory_refusal_is_an_answer_not_an_error() {
    let _g = fresh().await;
    let sim = fake();
    let set = set_folder("refusal");
    let out = fios_lease::with_memory(
        critical(),
        sim.run(call("lease", json!({"full": true, "waitForMemory": "0", "deviceSet": set}), ToolContext::new())),
    )
    .await
    .unwrap();
    assert_schema("lease", &out);
    assert_eq!(out["status"], "refused");
    assert_eq!(out["reason"], "memory");
    assert_eq!(out["deviceSet"], json!(set));
    assert!(out["nextStep"].is_string());
}

#[tokio::test]
async fn lease_and_pool_check_their_arguments() {
    let _g = fresh().await;
    let e = call("lease", json!({"full": true, "ttl": "forever"}), ToolContext::new()).await.unwrap_err();
    assert_eq!(e.to_string(), "ttl must look like 90s, 30m or 2h.");
    let e = call("lease", json!({"full": true, "waitForMemory": "soon"}), ToolContext::new()).await.unwrap_err();
    assert_eq!(e.to_string(), "waitForMemory must look like 90s, 5m or 1h; got soon.");

    let e = call("pool", json!({"size": 9}), ToolContext::new()).await.unwrap_err();
    assert_eq!(e.code(), "invalid_arguments");
    assert_eq!(e.to_string(), "size must be 0 to 8.");
    let e =
        call("pool", json!({"size": 1, "full": true, "maxPressure": "high"}), ToolContext::new()).await.unwrap_err();
    assert_eq!(e.to_string(), "maxPressure must be normal or warning; got high.");
    let e = call("pool", json!({}), ToolContext::new()).await.unwrap_err();
    assert_eq!(e.to_string(), "arguments.size is required.");
}

#[tokio::test]
async fn pool_zero_shuts_down_idle_simulators_and_matches_the_schema() {
    let _g = fresh().await;
    let sim = fake();
    let set = set_folder("pool");
    let out = fios_lease::with_memory(
        roomy(),
        sim.run(call("pool", json!({"size": 0, "full": true, "deviceSet": set}), ToolContext::new())),
    )
    .await
    .unwrap();
    assert_schema("pool", &out);
    assert_eq!(out["size"], 0);
}

// MARK: - Heal, shot, run

#[tokio::test]
async fn heal_checks_seconds_first() {
    let _g = fresh().await;
    let sim = fake();
    for seconds in [0, 1801] {
        let e = sim
            .run(call(
                "heal",
                json!({"simulator": "booted", "app": "com.example.myapp", "seconds": seconds}),
                ToolContext::new(),
            ))
            .await
            .unwrap_err();
        assert_eq!(e.code(), "invalid_arguments");
        assert_eq!(e.to_string(), "seconds must be 1 to 1800.");
    }
    assert!(sim.calls().is_empty(), "nothing ran");
}

#[tokio::test]
async fn shot_and_run_check_their_arguments_before_anything_runs() {
    let _g = fresh().await;
    let sim = fake();
    let app = sample_app().display().to_string();
    let cases = [
        ("shot", json!({"app": app, "scale": 2.0}), "scale must be more than 0 and at most 1."),
        ("shot", json!({"app": app, "maxWidth": 0}), "maxWidth must be a positive number of pixels."),
        ("shot", json!({"app": app, "timeout": -1}), "timeout must be 0 or more seconds."),
        ("shot", json!({"app": app, "configuration": ""}), "configuration must not be empty, such as Debug."),
        ("run", json!({"app": app, "ttl": "soon"}), "ttl must look like 90s, 30m or 2h; got soon."),
        ("run", json!({"app": app, "maxPressure": "high"}), "maxPressure must be normal or warning; got high."),
    ];
    for (tool, arguments, message) in cases {
        let e = sim.run(call(tool, arguments, ToolContext::new())).await.unwrap_err();
        assert_eq!(e.code(), "invalid_arguments", "{tool}: {e}");
        assert_eq!(e.to_string(), message);
    }
    let e = sim.run(call("run", json!({"app": app, "grant": ["camera"]}), ToolContext::new())).await.unwrap_err();
    assert_eq!(e.code(), "invalid_arguments");
    assert!(sim.calls().is_empty(), "nothing ran: {:?}", sim.calls());
}

// MARK: - Cancellation, progress lines, resources

#[tokio::test]
async fn a_cancelled_call_stops_with_cancelled() {
    let _g = fresh().await;
    let sim = fake();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cx = ToolContext::new().with_cancel(cancel);
    let e = sim.run(call("status", json!({}), cx)).await.unwrap_err();
    assert!(matches!(e, FiosError::Cancelled), "{e:?}");
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_waiting_lease_ends_it() {
    let _g = fresh().await;
    let sim = fake();
    let set = set_folder("cancel");
    let cancel = CancellationToken::new();
    let (seen, progress) = recorder();
    let cx = ToolContext::new().with_cancel(cancel.clone()).with_progress(progress);
    let lease = fios_lease::with_memory(
        critical(),
        sim.run(call("lease", json!({"full": true, "waitForMemory": "10m", "deviceSet": set}), cx)),
    );
    let stop = async {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        cancel.cancel();
    };
    let (out, ()) = tokio::join!(lease, stop);
    assert!(matches!(out, Err(FiosError::Cancelled)), "{out:?}");
    let said = messages(&seen);
    assert_eq!(said.first().map(String::as_str), Some(Phase::Waiting.message()), "{said:?}");
    assert!(
        said.iter().any(|m| m.starts_with("Mac memory is low, so fast-ios cannot start a new simulator yet.")),
        "{said:?}"
    );
}

#[test]
fn engine_lines_map_to_phases() {
    let cases = [
        ("Waiting for memory to start a new simulator. x", Some(Phase::Waiting)),
        ("Mac memory is low, so fast-ios cannot start a new simulator yet. x", Some(Phase::Waiting)),
        ("Freeing memory: shutting down idle simulator A…", Some(Phase::Waiting)),
        ("Still waiting: 30 s of 5m.", Some(Phase::Waiting)),
        ("Another agent builds it; waiting for it (up to 20m) instead of building it twice.", Some(Phase::Waiting)),
        ("No stored app for fingerprint abc; building it with `make`…", Some(Phase::Building)),
        ("The other build stopped without storing an app; building it here.", Some(Phase::Building)),
        ("Making iPhone light, then starting it (fast-ios replaces it if it hangs for 3m)…", Some(Phase::Slimming)),
        ("Using iPhone, already running; making it light for this app…", Some(Phase::Slimming)),
        ("Wrote 3 disables and 0 re-enables to /x", Some(Phase::Slimming)),
        ("Turning 4 services off in iPhone now, without restarting it…", Some(Phase::Slimming)),
        ("Starting iPhone…", Some(Phase::Booting)),
        ("Restarting iPhone so the change takes effect…", Some(Phase::Booting)),
        ("Booting iPhone…", Some(Phase::Booting)),
        ("Creating a new simulator, fast-ios-lease-1…", Some(Phase::Booting)),
        ("Installing MyApp.app on iPhone…", Some(Phase::Installing)),
        ("Granting photos to com.example.myapp…", Some(Phase::Launching)),
        ("Compiling the accessibility runner once for this Xcode…", Some(Phase::ReadingScreen)),
        ("Starting the accessibility session (once per simulator; later shots reuse it)…", Some(Phase::ReadingScreen)),
        ("Using /x/MyApp.app (DerivedData).", None),
        ("attempt 2 of 3", None),
    ];
    for (line, phase) in cases {
        assert_eq!(phase_of(line), phase, "{line}");
    }
}

#[tokio::test]
async fn resources_read_simulators_live_and_log_progress() {
    let _g = fresh().await;
    let sim = fake();
    let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
    let set = set_folder("resources");
    let backend = DirectBackend::new().with_device_set(Some(set.clone()));
    let body = sim.run(backend.read_resource(SIMULATORS_URI)).await.unwrap();
    let [ResourceBody::Json(v)] = body.as_slice() else { panic!("{body:?}") };
    assert_eq!(v["deviceSet"], json!(set));
    assert_eq!(v["simulators"][0]["udid"], json!(udid));

    let arguments = args(json!({"simulator": udid, "full": true}));
    sim.run(fios_mcp::tools::dispatch(&backend, "slim", &arguments, ToolContext::new())).await.unwrap();
    let logs = backend.read_resource(LOGS_URI).await.unwrap();
    let [ResourceBody::Text { text, .. }] = logs.as_slice() else { panic!("{logs:?}") };
    assert!(text.starts_with("Wrote "), "{text}");
    fios_sim::disabled_store::remove(&udid);
}
