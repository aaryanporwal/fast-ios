//! Lanes: several copies of one app, running at once in one booted
//! simulator.
//!
//! A lane is the app's own executable, started with `simctl spawn`
//! instead of `simctl launch`. A spawned process is not managed by
//! RunningBoard, so it is never suspended when another app is in front.
//! The agent dylib (`agent/lane.m`, injected with DYLD_INSERT_LIBRARIES)
//! gives the app a foreground window scene of its own, draws its window
//! offscreen with `CALayer.render(in:)`, and answers on a Unix socket:
//! `ping`, `shot`, `tree`, `tap`, `type`. Each lane gets its own HOME and
//! TMPDIR, so the copies never share defaults or files.
//!
//! What a lane cannot do is listed in docs/lanes.md.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use fios_core::{FiosError, Result};
use fios_host::shell::{self, Cmd};

/// The agent's source. Compiled once per source hash on first use.
pub const AGENT_SOURCE: &str = include_str!("../agent/lane.m");

/// How long `start` waits for the first window.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How long one agent command may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// sun_path is 104 bytes on Darwin, including the trailing NUL.
const MAX_SOCKET_PATH: usize = 103;

/// One running lane, as saved in `<lane dir>/lane.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lane {
    pub id: String,
    pub udid: String,
    pub bundle_id: String,
    pub executable: String,
    /// The app's pid, as the agent reports it.
    pub pid: i32,
    /// Holds lane.sock, lane.json and the lane's HOME.
    pub dir: String,
    pub started_at: String,
    /// Seconds from `start` to the first window answering.
    pub start_seconds: f64,
}

impl Lane {
    pub fn socket(&self) -> PathBuf {
        Path::new(&self.dir).join("lane.sock")
    }
    /// The pid is running this lane's executable. After a reboot the pid
    /// may belong to some other process, so the pid alone is not enough.
    pub fn alive(&self) -> bool {
        self.pid > 0 && fios_host::process::executable_path(self.pid).is_some_and(|p| p == self.executable)
    }
}

fn cache_folder() -> PathBuf {
    match std::env::var("FASTIOS_CACHE_DIR") {
        Ok(dir) if !dir.is_empty() => fios_host::paths::expand_tilde(&dir),
        _ => fios_host::paths::home().join("Library/Caches/fast-ios"),
    }
}

/// `<state dir>/lanes`, or `/tmp/fios-lanes-<uid>` when the state dir
/// is too long for a socket path.
pub fn lanes_root() -> PathBuf {
    let root = fios_host::paths::state_dir().join("lanes");
    // "<root>/l-xxxxxxxx/lane.sock"
    if root.as_os_str().len() + 21 <= MAX_SOCKET_PATH {
        root
    } else {
        PathBuf::from(format!("/tmp/fios-lanes-{}", fios_host::sys::getuid()))
    }
}

/// Compiles the agent for the simulator if this source has not been
/// compiled yet. Returns the dylib's path.
pub async fn ensure_agent() -> Result<PathBuf> {
    let hash = hex::encode(&Sha256::digest(AGENT_SOURCE.as_bytes())[..6]);
    let dir = cache_folder().join("lane").join(&hash);
    let dylib = dir.join("libfios_lane.dylib");
    if dylib.exists() {
        return Ok(dylib);
    }
    std::fs::create_dir_all(&dir).map_err(|e| FiosError::internal(format!("create {}: {e}", dir.display())))?;
    let src = dir.join("lane.m");
    std::fs::write(&src, AGENT_SOURCE).map_err(|e| FiosError::internal(format!("write {}: {e}", src.display())))?;
    let sdk = shell::xcrun(["--sdk", "iphonesimulator", "--show-sdk-path"]).await?.text().trim().to_string();
    let tmp = dir.join("libfios_lane.dylib.tmp");
    let tmp_s = tmp.to_string_lossy().to_string();
    shell::run(
        Cmd::new("/usr/bin/xcrun")
            .args([
                "-sdk",
                "iphonesimulator",
                "clang",
                "-target",
                "arm64-apple-ios15.0-simulator",
                "-isysroot",
                &sdk,
                "-fobjc-arc",
                "-Os",
                "-dynamiclib",
                "-framework",
                "UIKit",
                "-framework",
                "Foundation",
                "-framework",
                "QuartzCore",
                "-framework",
                "CoreGraphics",
                &src.to_string_lossy(),
                "-o",
                &tmp_s,
            ])
            .timeout(Duration::from_secs(120)),
    )
    .await?;
    shell::run(Cmd::new("/usr/bin/codesign").args(["-f", "-s", "-", &tmp_s])).await?;
    std::fs::rename(&tmp, &dylib).map_err(|e| FiosError::internal(format!("rename {}: {e}", dylib.display())))?;
    Ok(dylib)
}

fn read_plist(path: &Path) -> Result<plist::Dictionary> {
    plist::Value::from_file(path)
        .ok()
        .and_then(|v| v.into_dictionary())
        .ok_or_else(|| FiosError::app(format!("cannot read {}", path.display())))
}

fn plist_string(d: &plist::Dictionary, key: &str) -> Option<String> {
    d.get(key).and_then(|v| v.as_string()).map(str::to_string)
}

/// Installs `app` when it is a `.app` folder and returns its bundle id;
/// returns a bundle id unchanged. Call it once before starting several
/// lanes, so the copies do not install the app once each.
pub async fn prepare(udid: &str, app: &str) -> Result<String> {
    if !(app.ends_with(".app") || Path::new(app).is_dir()) {
        return Ok(app.to_string());
    }
    let info = read_plist(&Path::new(app).join("Info.plist"))?;
    let id = plist_string(&info, "CFBundleIdentifier")
        .ok_or_else(|| FiosError::app(format!("{app} has no CFBundleIdentifier")))?;
    fios_sim::simctl::simctl(["install", udid, app]).await?;
    Ok(id)
}

/// The top safe area, in points, that `bundle_id` gets in a real launch on
/// `udid`. A lane's scene has no status bar, so the agent adds this back.
/// Measured once with a normal `simctl launch` (the agent only reports
/// and serves nothing), then cached in `<lanes root>/calibration.json`.
/// The calibration launch brings the app to the front for a moment and
/// then terminates it. None when it could not be measured.
pub async fn calibrate(udid: &str, bundle_id: &str) -> Option<f64> {
    let cache = lanes_root().join("calibration.json");
    let key = format!("{udid} {bundle_id}");
    let mut map: serde_json::Map<String, Value> =
        std::fs::read_to_string(&cache).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if let Some(v) = map.get(&key).and_then(Value::as_f64) {
        return Some(v);
    }
    let dylib = ensure_agent().await.ok()?;
    let dir = lanes_root().join(format!("cal-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    std::fs::create_dir_all(&dir).ok()?;
    let launch = shell::run(
        Cmd::new("/usr/bin/xcrun")
            .args(["simctl", "launch", "--terminate-running-process", udid, bundle_id])
            .env("SIMCTL_CHILD_DYLD_INSERT_LIBRARIES", dylib.to_string_lossy())
            .env("SIMCTL_CHILD_FASTIOS_LANE_DIR", dir.to_string_lossy())
            .env("SIMCTL_CHILD_FASTIOS_LANE_CALIBRATE", "1")
            .timeout(Duration::from_secs(60)),
    )
    .await;
    let file = dir.join("safe-top");
    let t0 = Instant::now();
    let mut top = None;
    while launch.is_ok() && t0.elapsed() < Duration::from_secs(15) {
        if let Some(v) = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse::<f64>().ok()) {
            top = Some(v);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = fios_sim::simctl::simctl_unchecked(["terminate", udid, bundle_id]).await;
    let _ = std::fs::remove_dir_all(&dir);
    let top = top?;
    map.insert(key, json_number(top));
    let _ = std::fs::write(&cache, Value::Object(map).to_string());
    Some(top)
}

fn json_number(x: f64) -> Value {
    serde_json::Number::from_f64(x).map(Value::Number).unwrap_or(Value::Null)
}

/// The bundle id and installed executable for `app` (see [`prepare`]).
async fn installed_app(udid: &str, app: &str) -> Result<(String, String)> {
    let bundle_id = prepare(udid, app).await?;
    let container = fios_sim::simctl::simctl_unchecked(["get_app_container", udid, &bundle_id, "app"]).await?;
    if !container.ok() {
        return Err(FiosError::with_next_step(
            "appNotInstalled",
            format!("{bundle_id} is not installed on {udid}"),
            "Pass the .app folder instead of the bundle id, and fast-ios installs it.",
        ));
    }
    let bundle = PathBuf::from(container.text().trim());
    let info = read_plist(&bundle.join("Info.plist"))?;
    let exe = plist_string(&info, "CFBundleExecutable")
        .ok_or_else(|| FiosError::app(format!("{bundle_id} has no CFBundleExecutable")))?;
    Ok((bundle_id, bundle.join(exe).to_string_lossy().to_string()))
}

/// Starts one lane of `app` on the booted simulator `udid` and waits for
/// its first window. `safe_top` is the result of [`calibrate`].
pub async fn start(udid: &str, app: &str, safe_top: Option<f64>) -> Result<Lane> {
    let t0 = Instant::now();
    let dylib = ensure_agent().await?;
    let (bundle_id, executable) = installed_app(udid, app).await?;
    let id = format!("l-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let dir = lanes_root().join(&id);
    let home = dir.join("home");
    for sub in ["Documents", "Library/Preferences", "Library/Caches", "tmp"] {
        std::fs::create_dir_all(home.join(sub))
            .map_err(|e| FiosError::internal(format!("create {}: {e}", home.display())))?;
    }
    let dir_s = dir.to_string_lossy().to_string();
    let home_s = home.to_string_lossy().to_string();
    let mut env: Vec<(String, String)> = [
        ("DYLD_INSERT_LIBRARIES", dylib.to_string_lossy().to_string()),
        ("FASTIOS_LANE_DIR", dir_s.clone()),
        ("FASTIOS_LANE_AX", "1".to_string()),
        ("HOME", home_s.clone()),
        ("CFFIXED_USER_HOME", home_s.clone()),
        ("TMPDIR", format!("{home_s}/tmp/")),
    ]
    .into_iter()
    .map(|(k, v)| (format!("SIMCTL_CHILD_{k}"), v))
    .collect();
    if let Some(top) = safe_top {
        env.push(("SIMCTL_CHILD_FASTIOS_LANE_SAFE_TOP".into(), top.to_string()));
    }
    // `simctl spawn` stays on the Mac for the lane's whole life (about
    // 9 MB): the app dies with it. Starting the app in the background from
    // /bin/sh inside the simulator, so simctl could exit, did not work: the
    // app never loaded.
    let args = vec!["simctl".to_string(), "spawn".to_string(), udid.to_string(), executable.clone()];
    if !shell::spawn_detached_with_env("/usr/bin/xcrun", &args, &env) {
        return Err(FiosError::internal("could not start xcrun simctl spawn"));
    }
    let mut lane = Lane {
        id,
        udid: udid.to_string(),
        bundle_id,
        executable,
        pid: 0,
        dir: dir_s,
        started_at: chrono::Utc::now().to_rfc3339(),
        start_seconds: 0.0,
    };
    loop {
        if let Ok(v) = call(&lane, "ping").await
            && truthy(v.get("window"))
        {
            lane.pid = v.get("pid").and_then(Value::as_i64).unwrap_or(0) as i32;
            break;
        }
        if t0.elapsed() > START_TIMEOUT {
            // Stop the copy that started but drew nothing, so it does not
            // run on unseen.
            if let Ok(v) = call(&lane, "ping").await
                && let Some(pid) = v.get("pid").and_then(Value::as_i64)
            {
                lane.pid = pid as i32;
                if lane.alive() {
                    fios_host::sys::kill(lane.pid, 15);
                }
            }
            let _ = std::fs::remove_dir_all(&lane.dir);
            return Err(FiosError::with_next_step(
                "laneTimeout",
                format!("{} did not show a window in a lane within {} s", lane.bundle_id, START_TIMEOUT.as_secs()),
                lease_fallback(app),
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    lane.start_seconds = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    save(&lane)?;
    Ok(lane)
}

/// What to do when an app cannot run in a lane: lease a whole simulator.
pub fn lease_fallback(app: &str) -> String {
    let app = if app.contains(' ') { format!("\"{app}\"") } else { app.to_string() };
    format!(
        "Use a whole simulator instead: `fast-ios lease --app {app}`, then `fast-ios shot --app {app} --udid <udid from the lease>`."
    )
}

/// Why `app` is a kind of app lanes were not tested with, when it is one:
/// Flutter, React Native and Unity apps, found by the frameworks they ship.
/// None for a bundle id or an app of a tested kind (SwiftUI, UIKit with a
/// scene delegate, UIKit with an app delegate only).
pub fn untested_kind(app: &str) -> Option<&'static str> {
    let frameworks = Path::new(app).join("Frameworks");
    let has = |name: &str| frameworks.join(name).exists();
    if has("Flutter.framework") {
        Some("a Flutter app")
    } else if has("hermes.framework") || has("React.framework") || Path::new(app).join("main.jsbundle").exists() {
        Some("a React Native app")
    } else if has("UnityFramework.framework") {
        Some("a Unity app")
    } else {
        None
    }
}

/// Starts `count` lanes of `app` on the booted simulator `udid` at once:
/// installs a .app once, measures the safe area once, remembers the
/// accessibility setting, then starts the copies in parallel. Returns the
/// lanes that started, oldest first; an error only when none did.
pub async fn start_many(udid: &str, app: &str, count: usize) -> Result<Vec<Lane>> {
    // The agent compiles once; do it before the copies race for it.
    ensure_agent().await?;
    let bundle_id = prepare(udid, app).await?;
    let safe_top = calibrate(udid, &bundle_id).await;
    remember_accessibility(udid).await;
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..count {
        let (udid, bundle_id) = (udid.to_string(), bundle_id.clone());
        set.spawn(async move { start(&udid, &bundle_id, safe_top).await });
    }
    let mut lanes = Vec::new();
    let mut first_err = None;
    while let Some(r) = set.join_next().await {
        match r {
            Ok(Ok(l)) => lanes.push(l),
            Ok(Err(e)) => first_err = first_err.or(Some(e)),
            Err(e) => first_err = first_err.or(Some(FiosError::internal(e.to_string()))),
        }
    }
    if lanes.is_empty() {
        if !list().iter().any(|l| l.udid == udid && l.alive()) {
            restore_accessibility(udid).await;
        }
        let e = first_err.unwrap_or_else(|| FiosError::internal("no lane started"));
        // Name the app as the caller gave it in the lease command.
        return Err(match e.code() {
            "laneTimeout" => FiosError::with_next_step("laneTimeout", e.to_string(), lease_fallback(app)),
            _ => e,
        });
    }
    lanes.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    Ok(lanes)
}

/// A lane as JSON, with `alive`.
pub fn to_json(l: &Lane) -> Value {
    let mut v = serde_json::to_value(l).unwrap_or(Value::Null);
    if let Some(m) = v.as_object_mut() {
        m.insert("alive".into(), Value::Bool(l.alive()));
    }
    v
}

fn shared_file() -> PathBuf {
    lanes_root().join("shared-simulator")
}

/// The simulator that `lane start` without a simulator leased for lanes,
/// if it recorded one.
pub fn shared_simulator() -> Option<String> {
    std::fs::read_to_string(shared_file()).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// Records the simulator leased for lanes.
pub fn set_shared_simulator(udid: &str) {
    let _ = std::fs::create_dir_all(lanes_root());
    let _ = std::fs::write(shared_file(), udid);
}

/// Forgets the simulator leased for lanes.
pub fn clear_shared_simulator() {
    let _ = std::fs::remove_file(shared_file());
}

fn save(lane: &Lane) -> Result<()> {
    let path = Path::new(&lane.dir).join("lane.json");
    let text = serde_json::to_string_pretty(lane).map_err(|e| FiosError::internal(e.to_string()))?;
    std::fs::write(&path, text).map_err(|e| FiosError::internal(format!("write {}: {e}", path.display())))
}

/// Every lane with a lane.json, alive or not.
pub fn list() -> Vec<Lane> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(lanes_root()) else { return out };
    for e in entries.flatten() {
        let Ok(text) = std::fs::read_to_string(e.path().join("lane.json")) else { continue };
        if let Ok(l) = serde_json::from_str::<Lane>(&text) {
            out.push(l);
        }
    }
    out.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    out
}

/// Each running lane's simulator UDID and app pid, for
/// [`fios_sim::savings::summary`].
pub fn running() -> Vec<(String, i32)> {
    list().into_iter().filter(Lane::alive).map(|l| (l.udid, l.pid)).collect()
}

/// What the running simulators use and what fast-ios saves, lanes included
/// (`fios_sim::savings::summary` with the lanes running now).
pub async fn savings(live: bool) -> Result<fios_sim::savings::Summary> {
    fios_sim::savings::summary(&running(), live).await
}

/// The lane with this id, or the only live one when `id` is None.
pub fn find(id: Option<&str>) -> Result<Lane> {
    let all = list();
    match id {
        Some(id) => all
            .into_iter()
            .find(|l| l.id == id)
            .ok_or_else(|| FiosError::invalid(format!("no lane {id}; `fast-ios lane list` shows them"))),
        None => {
            let live: Vec<Lane> = all.into_iter().filter(Lane::alive).collect();
            match live.len() {
                1 => Ok(live.into_iter().next().unwrap_or_else(|| unreachable!())),
                0 => Err(FiosError::invalid("no lane is running; start one with `fast-ios lane start <app>`")),
                n => Err(FiosError::invalid(format!("{n} lanes are running; pass --lane <id>"))),
            }
        }
    }
}

/// Stops a lane and removes its folder, HOME included. When it was the
/// last lane on its simulator, puts the accessibility setting back.
pub async fn stop(lane: &Lane) {
    // Signal only a process that answers on this lane's socket with this
    // lane's pid.
    let answers = call(lane, "ping")
        .await
        .ok()
        .and_then(|v| v.get("pid").and_then(Value::as_i64))
        .is_some_and(|p| p == i64::from(lane.pid));
    if answers && lane.alive() {
        fios_host::sys::kill(lane.pid, 15);
    }
    let _ = std::fs::remove_dir_all(&lane.dir);
    if !list().iter().any(|l| l.udid == lane.udid && l.alive()) {
        restore_accessibility(&lane.udid).await;
    }
}

const AX_DOMAIN: &str = "com.apple.Accessibility";
const AX_KEY: &str = "ApplicationAccessibilityEnabled";

fn ax_file(udid: &str) -> PathBuf {
    lanes_root().join(format!("ax-{udid}"))
}

/// The agent turns on app accessibility so that `tree` and `tap` see
/// SwiftUI elements. That call writes ApplicationAccessibilityEnabled in
/// the simulator's com.apple.Accessibility domain, for every app on it, and
/// the value stays after the lane exits. Remember the value from before
/// the first lane, so [`stop`] can put it back.
pub async fn remember_accessibility(udid: &str) {
    let file = ax_file(udid);
    if file.exists() {
        return;
    }
    let r = fios_sim::simctl::simctl_unchecked(["spawn", udid, "defaults", "read", AX_DOMAIN, AX_KEY]).await;
    let before = match r {
        Ok(r) if r.ok() => r.text().trim().to_string(),
        _ => "unset".to_string(),
    };
    let _ = std::fs::create_dir_all(lanes_root());
    let _ = std::fs::write(file, before);
}

async fn restore_accessibility(udid: &str) {
    let file = ax_file(udid);
    let Ok(before) = std::fs::read_to_string(&file) else { return };
    let args: Vec<&str> = match before.trim() {
        "1" => vec!["spawn", udid, "defaults", "write", AX_DOMAIN, AX_KEY, "-bool", "YES"],
        "0" => vec!["spawn", udid, "defaults", "write", AX_DOMAIN, AX_KEY, "-bool", "NO"],
        _ => vec!["spawn", udid, "defaults", "delete", AX_DOMAIN, AX_KEY],
    };
    let _ = fios_sim::simctl::simctl_unchecked(args).await;
    let _ = std::fs::remove_file(file);
}

/// NSJSONSerialization writes a BOOL NSNumber as `true` but an int one as `1`.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        _ => false,
    }
}

/// Sends one command line to the lane's agent and returns its JSON reply.
pub async fn call(lane: &Lane, command: &str) -> Result<Value> {
    let socket = lane.socket();
    let fut = async {
        let stream = tokio::net::UnixStream::connect(&socket)
            .await
            .map_err(|e| FiosError::app(format!("lane {} is not answering: {e}", lane.id)))?;
        let (read, mut write) = stream.into_split();
        write
            .write_all(format!("{}\n", command.replace('\n', " ")).as_bytes())
            .await
            .map_err(|e| FiosError::app(format!("lane {}: {e}", lane.id)))?;
        let mut line = String::new();
        BufReader::new(read)
            .read_line(&mut line)
            .await
            .map_err(|e| FiosError::app(format!("lane {}: {e}", lane.id)))?;
        let v: Value = serde_json::from_str(line.trim())
            .map_err(|e| FiosError::app(format!("lane {} sent a bad reply: {e}", lane.id)))?;
        if !truthy(v.get("ok")) {
            let msg = v.get("error").and_then(Value::as_str).unwrap_or("unknown error");
            return Err(FiosError::app(format!("lane {}: {msg}", lane.id)));
        }
        Ok(v)
    };
    tokio::time::timeout(CALL_TIMEOUT, fut)
        .await
        .map_err(|_| FiosError::app(format!("lane {} did not answer within {} s", lane.id, CALL_TIMEOUT.as_secs())))?
}

/// Draws the lane's window into a PNG at `path`.
pub async fn shot(lane: &Lane, path: &Path) -> Result<Value> {
    let abs =
        if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    call(lane, &format!("shot {}", abs.display())).await
}

/// The accessibility elements on screen, in points.
pub async fn tree(lane: &Lane) -> Result<Vec<Value>> {
    let v = call(lane, "tree").await?;
    Ok(v.get("elements").and_then(Value::as_array).cloned().unwrap_or_default())
}

/// The center of the first element whose identifier, or else label,
/// equals `query`.
pub fn find_element(elements: &[Value], query: &str) -> Option<(f64, f64)> {
    let field = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).map(str::to_string);
    let hit = elements
        .iter()
        .find(|e| field(e, "identifier").as_deref() == Some(query))
        .or_else(|| elements.iter().find(|e| field(e, "label").as_deref() == Some(query)))?;
    // frame is [x, y, width, height] in points.
    let f = hit.get("frame")?.as_array()?;
    let n = |i: usize| f.get(i).and_then(Value::as_f64);
    Some((n(0)? + n(2)? / 2.0, n(1)? + n(3)? / 2.0))
}

/// Taps at a point, or on the element named `query`.
pub async fn tap(lane: &Lane, point: Option<(f64, f64)>, query: Option<&str>) -> Result<Value> {
    let (x, y) = match (point, query) {
        (Some(p), _) => p,
        (None, Some(q)) => {
            let els = tree(lane).await?;
            find_element(&els, q)
                .ok_or_else(|| FiosError::invalid(format!("no element with identifier or label \"{q}\"")))?
        }
        (None, None) => return Err(FiosError::usage("tap needs x y, --id or --label")),
    };
    call(lane, &format!("tap {x} {y}")).await
}

/// Types text into whatever has focus in the lane.
pub async fn type_text(lane: &Lane, text: &str) -> Result<Value> {
    call(lane, &format!("type {text}")).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_by_identifier_before_label() {
        let els = vec![
            json!({"label": "nameField", "frame": [0.0, 0.0, 10.0, 10.0]}),
            json!({"label": "Name", "identifier": "nameField",
                   "frame": [100.0, 200.0, 50.0, 20.0]}),
        ];
        assert_eq!(find_element(&els, "nameField"), Some((125.0, 210.0)));
        assert_eq!(find_element(&els, "missing"), None);
    }

    #[test]
    fn socket_path_fits() {
        let lane = Lane {
            id: "l-12345678".into(),
            udid: String::new(),
            bundle_id: String::new(),
            executable: String::new(),
            pid: 0,
            dir: lanes_root().join("l-12345678").to_string_lossy().to_string(),
            started_at: String::new(),
            start_seconds: 0.0,
        };
        assert!(lane.socket().as_os_str().len() <= MAX_SOCKET_PATH);
    }

    #[test]
    fn agent_source_has_every_command() {
        for c in ["ping", "shot", "tree", "tap", "type"] {
            assert!(AGENT_SOURCE.contains(&format!("\"{c}\"")), "{c}");
        }
    }
}
