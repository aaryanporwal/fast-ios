//! Anonymous usage analytics, sent to PostHog. On unless the person turns
//! it off; one switch covers the `fast-ios` command, the MCP server and the
//! menu bar app.
//!
//! Sent: which command, app action or MCP tool ran, whether it worked (with
//! a fixed error code), how long it took, the fast-ios and macOS versions,
//! the CPU type, and for MCP the agent's name and version. Every event
//! carries a random install ID made on this Mac. Never: names, emails,
//! paths, apps, simulators, arguments, results or error text. No person
//! profiles, no location lookup.
//!
//! Off when any of these holds:
//! - `fast-ios analytics off`, or the app's switch (onboarding or Options)
//! - `FASTIOS_NO_ANALYTICS=1` or `DO_NOT_TRACK=1`
//! - `CI` or `FASTIOS_STATE_DIR` is set (tests and CI never send)
//! - no project token is built in
//!
//! Events go to a queue file first, so nothing waits on the network. The
//! menu bar app and the MCP server send the queue every few minutes and on
//! exit; the command sends it at exit only once it is an hour old or large.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The PostHog project token: public and write-only (it can send events,
/// read nothing). Empty turns analytics off. `FASTIOS_POSTHOG_TOKEN`
/// overrides it, for testing against another project.
pub const BUILT_IN_TOKEN: &str = "phc_su2HJ523t48p8mpVLMmfqvSVJuY4JDT3CgWC78oZwYTF";
/// PostHog's ingestion host for the project's region.
pub const BUILT_IN_HOST: &str = "https://eu.i.posthog.com";

/// A single line for people: what is collected. Onboarding, the command's
/// welcome and `fast-ios analytics` all show it.
pub const WHAT_IS_SENT: &str =
    "Anonymous usage counts: which features run, whether they work, and versions. No code, paths or personal data.";

fn token() -> String {
    std::env::var("FASTIOS_POSTHOG_TOKEN").ok().filter(|t| !t.is_empty()).unwrap_or_else(|| BUILT_IN_TOKEN.into())
}

fn host() -> String {
    std::env::var("FASTIOS_POSTHOG_HOST").ok().filter(|t| !t.is_empty()).unwrap_or_else(|| BUILT_IN_HOST.into())
}

// MARK: The switch

/// Whether events are recorded, and if not, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Recording.
    On,
    /// The person turned it off (setting or environment).
    Off(&'static str),
    /// Not available in this build or environment.
    Unavailable(&'static str),
}

impl Status {
    /// Recording.
    pub fn is_on(&self) -> bool {
        *self == Status::On
    }

    /// Why not, when not.
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Status::On => None,
            Status::Off(r) | Status::Unavailable(r) => Some(r),
        }
    }
}

fn env_set(key: &str) -> bool {
    std::env::var(key).is_ok_and(|v| !v.is_empty() && !matches!(v.to_ascii_lowercase().as_str(), "0" | "false" | "no"))
}

/// Whether events are recorded now.
pub fn status() -> Status {
    if env_set("FASTIOS_NO_ANALYTICS") {
        return Status::Off("FASTIOS_NO_ANALYTICS is set");
    }
    if env_set("DO_NOT_TRACK") {
        return Status::Off("DO_NOT_TRACK is set");
    }
    if settings().enabled == Some(false) {
        return Status::Off("turned off with `fast-ios analytics off` or in the app");
    }
    if std::env::var_os("CI").is_some_and(|v| !v.is_empty()) {
        return Status::Unavailable("CI is set");
    }
    if std::env::var_os("FASTIOS_STATE_DIR").is_some_and(|v| !v.is_empty()) {
        return Status::Unavailable("FASTIOS_STATE_DIR is set");
    }
    if token().is_empty() {
        return Status::Unavailable("this build has no analytics project");
    }
    Status::On
}

/// The saved choice: `Some` once someone chose, `None` before.
pub fn saved_choice() -> Option<bool> {
    settings().enabled
}

/// Turns analytics on or off for the command, the MCP server and the app.
/// Turning it off deletes events not yet sent and clears any stored install ref.
pub fn set_enabled(on: bool) -> std::io::Result<()> {
    let mut s = settings();
    s.enabled = Some(on);
    if !on {
        s.install_ref = None;
        process().install_ref = None;
    }
    save(&s)?;
    if !on {
        let _ = std::fs::remove_file(queue_path());
    }
    Ok(())
}

// MARK: Recording

const MAX_REF_LEN: usize = 40;

/// Validates a campaign ref (`^[a-z0-9]+(?:-[a-z0-9]+)*$`, max 40 chars).
pub fn parse_ref(raw: &str) -> Option<&str> {
    if raw.is_empty() || raw.len() > MAX_REF_LEN {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
        return None;
    }
    let mut prev_hyphen = false;
    for &b in bytes {
        if b == b'-' {
            if prev_hyphen {
                return None;
            }
            prev_hyphen = true;
        } else if b.is_ascii_lowercase() || b.is_ascii_digit() {
            prev_hyphen = false;
        } else {
            return None;
        }
    }
    Some(raw)
}

struct Process {
    source: &'static str,
    version: String,
    install_id: Option<String>,
    install_ref: Option<String>,
    install_source: Option<String>,
    suspended: bool,
}

static PROCESS: Mutex<Process> = Mutex::new(Process {
    source: "cli",
    version: String::new(),
    install_id: None,
    install_ref: None,
    install_source: None,
    suspended: false,
});

fn process() -> std::sync::MutexGuard<'static, Process> {
    PROCESS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Who sends ("cli", "mcp" or "app") and the fast-ios version. Once, at
/// start-up.
pub fn configure(source: &'static str, version: &str) {
    let mut p = process();
    p.source = source;
    p.version = version.to_string();
}

/// Records nothing more in this process (screenshot and demo launches).
pub fn suspend() {
    process().suspended = true;
}

/// Records an event now. Never fails, never waits on the network.
/// `properties` must be strings, numbers, booleans or null: no free text.
pub fn capture(event: &str, properties: Map<String, Value>) {
    capture_at(event, properties, SystemTime::now(), None);
}

/// [`capture`] with the time it happened and a session ID.
pub fn capture_at(event: &str, properties: Map<String, Value>, at: SystemTime, session_id: Option<&str>) {
    if !status().is_on() {
        return;
    }
    let Some(payload) = build_event(event, properties, at, session_id) else {
        return;
    };
    append(&payload);
}

fn build_event(
    event: &str,
    mut properties: Map<String, Value>,
    at: SystemTime,
    session_id: Option<&str>,
) -> Option<Value> {
    let (source, version, suspended) = {
        let p = process();
        (p.source, p.version.clone(), p.suspended)
    };
    if suspended {
        return None;
    }
    let version = if version.is_empty() { "unknown".to_string() } else { version };
    properties.insert("source".into(), json!(source));
    properties.insert("fast_ios_version".into(), json!(version));
    properties.insert("os_version".into(), json!(os_version()));
    properties.insert("arch".into(), json!(std::env::consts::ARCH));
    properties.insert("$lib".into(), json!("fast-ios"));
    properties.insert("$lib_version".into(), json!(version));
    // Anonymous: no person profile, no location from the IP address.
    properties.insert("$process_person_profile".into(), json!(false));
    properties.insert("$geoip_disable".into(), json!(true));
    if let Some(id) = session_id {
        properties.insert("$session_id".into(), json!(id));
    }
    let (distinct_id, install_ref, install_source) = install_identity();
    if let Some(r) = install_ref {
        properties.insert("install_ref".into(), json!(r));
    }
    if let Some(src) = install_source {
        properties.insert("install_source".into(), json!(src));
    }
    let time: chrono::DateTime<chrono::Utc> = at.into();
    Some(json!({
        "event": event,
        "uuid": uuid_v7(),
        "distinct_id": distinct_id,
        "timestamp": time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "properties": properties,
    }))
}

/// A new UUIDv7, also used for MCP session IDs.
pub fn uuid_v7() -> String {
    uuid::Uuid::now_v7().to_string()
}

// MARK: Sending

/// Sends queued events once the queue is an hour old or over 64 KB. For
/// the command at exit: usually returns at once.
pub fn flush_if_due(timeout: Duration) {
    if !status().is_on() {
        return;
    }
    let Ok(meta) = std::fs::metadata(queue_path()) else { return };
    if meta.len() == 0 {
        return;
    }
    let age = meta.created().or_else(|_| meta.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default();
    if meta.len() > 64_000 || age > Duration::from_secs(3600) {
        flush(timeout);
    }
}

/// Sends every queued event, waiting at most about `timeout` per batch.
/// Events that fail to send go back in the queue; events over a week old
/// are dropped.
pub fn flush(timeout: Duration) {
    if !status().is_on() {
        return;
    }
    let queue = queue_path();
    // Claim the queue with a rename, so two processes never send the same events.
    let claimed = queue.with_file_name(format!("analytics-sending-{}-{}.jsonl", std::process::id(), uuid_v7()));
    if std::fs::rename(&queue, &claimed).is_err() {
        return;
    }
    let text = std::fs::read_to_string(&claimed).unwrap_or_default();
    let _ = std::fs::remove_file(&claimed);
    let week_ago = chrono::Utc::now() - chrono::Duration::days(7);
    let events: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|e| {
            e.get("timestamp")
                .and_then(Value::as_str)
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .is_none_or(|t| t > week_ago)
        })
        .collect();
    for (i, chunk) in events.chunks(200).enumerate() {
        if !send(chunk, timeout) {
            for e in &events[i * 200..] {
                append(e);
            }
            return;
        }
    }
}

/// Sends the queue every `interval` on a thread of its own (app, MCP server).
pub fn start_periodic_flush(interval: Duration) {
    if !status().is_on() {
        return;
    }
    let spawned = std::thread::Builder::new().name("fios-analytics".into()).spawn(move || {
        loop {
            std::thread::sleep(interval);
            flush(Duration::from_secs(10));
        }
    });
    if let Err(e) = spawned {
        tracing::debug!("analytics thread not started: {e}");
    }
}

/// One POST to PostHog's batch endpoint. True when PostHog took the batch,
/// or refused it for good (a bad request is never resent).
fn send(batch: &[Value], timeout: Duration) -> bool {
    let body = json!({"api_key": token(), "historical_migration": false, "batch": batch});
    let Ok(bytes) = serde_json::to_vec(&body) else { return true };
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).build().into();
    match agent
        .post(format!("{}/batch/", host()))
        .header("Content-Type", "application/json")
        .header("User-Agent", "fast-ios")
        .send(&bytes[..])
    {
        Ok(response) => {
            let code = response.status().as_u16();
            // 2xx: taken. Other 4xx except 408/429: never will be.
            (200..300).contains(&code) || ((400..500).contains(&code) && code != 408 && code != 429)
        }
        Err(e) => {
            tracing::debug!("analytics not sent: {e}");
            false
        }
    }
}

// MARK: Storage

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    enabled: Option<bool>,
    install_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    install_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    install_source: Option<String>,
}

/// `analytics.json` in the state folder: the switch and the install ID.
pub fn settings_path() -> PathBuf {
    fios_host::paths::state_file("analytics.json")
}

/// `~/Library/Caches/fast-ios/analytics-queue.jsonl` (`FASTIOS_CACHE_DIR`
/// moves it): events not yet sent.
pub fn queue_path() -> PathBuf {
    let dir = match std::env::var("FASTIOS_CACHE_DIR") {
        Ok(d) if !d.is_empty() => fios_host::paths::expand_tilde(&d),
        _ => fios_host::paths::home().join("Library/Caches/fast-ios"),
    };
    dir.join("analytics-queue.jsonl")
}

fn settings() -> Settings {
    std::fs::read(settings_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(s: &Settings) -> std::io::Result<()> {
    let path = settings_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(s).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text + "\n")?;
    std::fs::rename(&tmp, &path)
}

fn detect_install_source(exe: Option<&std::path::Path>) -> Option<&'static str> {
    let path = exe?.to_string_lossy();
    if path.contains("/Cellar/") {
        Some("brew")
    } else if path.contains(".app/Contents/MacOS/") {
        Some("dmg")
    } else {
        None
    }
}

/// The random install ID, optional campaign ref, and install source for this Mac.
fn install_identity() -> (String, Option<String>, Option<String>) {
    {
        let p = process();
        if let Some(id) = p.install_id.clone() {
            return (id, p.install_ref.clone(), p.install_source.clone());
        }
    }
    let mut s = settings();
    let mut dirty = false;
    let id = match &s.install_id {
        Some(id) => id.clone(),
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            s.install_id = Some(id.clone());
            if s.install_source.is_none() {
                s.install_source = detect_install_source(std::env::current_exe().ok().as_deref()).map(String::from);
            }
            dirty = true;
            id
        }
    };
    let install_ref = s.install_ref.as_deref().and_then(parse_ref).map(String::from);
    let install_source = s.install_source.clone();
    if dirty {
        let _ = save(&s);
    }
    let mut p = process();
    p.install_id = Some(id.clone());
    p.install_ref = install_ref.clone();
    p.install_source = install_source.clone();
    (id, install_ref, install_source)
}

/// Appends one event as one line, in a single write in append mode, so
/// lines from several processes never mix.
fn append(event: &Value) {
    let Ok(mut line) = serde_json::to_vec(event) else { return };
    line.push(b'\n');
    let path = queue_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(&line);
    }
}

fn os_version() -> String {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            std::process::Command::new("/usr/bin/sw_vers")
                .arg("-productVersion")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_else(|| std::env::consts::OS.to_string())
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_process_cache() {
        let mut p = process();
        p.install_id = None;
        p.install_ref = None;
        p.install_source = None;
        p.suspended = false;
    }

    #[test]
    fn uuid_v7_is_version_7() {
        let id = uuid_v7();
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'7');
    }

    #[test]
    fn status_reasons() {
        assert_eq!(Status::On.reason(), None);
        assert!(!Status::Off("x").is_on());
        assert_eq!(Status::Unavailable("y").reason(), Some("y"));
    }

    #[test]
    fn parse_ref_validates_strictly() {
        assert_eq!(parse_ref("x-fastios-1229"), Some("x-fastios-1229"));
        assert_eq!(parse_ref("li-fastios-1229-2"), Some("li-fastios-1229-2"));
        assert_eq!(parse_ref("a"), Some("a"));
        let max = "a".repeat(40);
        assert_eq!(parse_ref(&max), Some(max.as_str()));

        for bad in
            ["", "X-fastios-1229", "x_fastios", "-lead", "trail-", "a--b", "x-fastios' | sh", "a b", &"a".repeat(41)]
        {
            assert_eq!(parse_ref(bad), None, "expected {bad:?} to be rejected");
        }
    }

    #[test]
    fn detect_install_source_from_exe_path() {
        use std::path::Path;
        assert_eq!(
            detect_install_source(Some(Path::new("/opt/homebrew/Cellar/fast-ios/1.1.0/bin/fast-ios"))),
            Some("brew")
        );
        assert_eq!(
            detect_install_source(Some(Path::new("/Applications/fast-ios.app/Contents/MacOS/fast-ios"))),
            Some("dmg")
        );
        assert_eq!(detect_install_source(Some(Path::new("/tmp/target/debug/fast-ios"))), None);
        assert_eq!(detect_install_source(None), None);
    }

    #[test]
    fn switch_round_trip_in_a_temp_state_folder() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        fios_host::paths::override_state_dir(Some(dir.path().to_path_buf()));
        reset_process_cache();
        assert_eq!(saved_choice(), None);
        set_enabled(false).unwrap();
        assert_eq!(saved_choice(), Some(false));
        assert!(!status().is_on());
        set_enabled(true).unwrap();
        assert_eq!(saved_choice(), Some(true));
        fios_host::paths::override_state_dir(None);
    }

    #[test]
    fn install_identity_reads_installer_analytics_json_and_ignores_invalid_ref() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        fios_host::paths::override_state_dir(Some(dir.path().to_path_buf()));

        // Valid analytics.json written by packaging/install.sh
        std::fs::write(
            dir.path().join("analytics.json"),
            r#"{
  "installId": "11111111-2222-4333-8444-555555555555",
  "installRef": "x-fastios-1229",
  "installSource": "curl"
}
"#,
        )
        .unwrap();
        reset_process_cache();
        let (id, r, src) = install_identity();
        assert_eq!(id, "11111111-2222-4333-8444-555555555555");
        assert_eq!(r.as_deref(), Some("x-fastios-1229"));
        assert_eq!(src.as_deref(), Some("curl"));

        // Turning analytics off clears installRef on disk and in cache.
        set_enabled(false).unwrap();
        assert_eq!(settings().install_ref, None);
        assert_eq!(process().install_ref, None);

        // Invalid installRef in analytics.json is ignored.
        std::fs::write(
            dir.path().join("analytics.json"),
            r#"{"installId": "11111111-2222-4333-8444-555555555555", "installRef": "BAD!REF"}"#,
        )
        .unwrap();
        reset_process_cache();
        let (_, bad_ref, _) = install_identity();
        assert_eq!(bad_ref, None);

        fios_host::paths::override_state_dir(None);
    }

    #[test]
    fn build_event_attaches_install_ref_source_and_distinct_id() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        fios_host::paths::override_state_dir(Some(dir.path().to_path_buf()));
        std::fs::write(
            dir.path().join("analytics.json"),
            r#"{"installId":"11111111-2222-4333-8444-555555555555","installRef":"li-fastios-1229","installSource":"curl"}"#,
        )
        .unwrap();
        reset_process_cache();

        let payload = build_event("cli_command", Map::new(), SystemTime::now(), None).unwrap();
        assert_eq!(payload["distinct_id"], "11111111-2222-4333-8444-555555555555");
        assert_eq!(payload["properties"]["install_ref"], "li-fastios-1229");
        assert_eq!(payload["properties"]["install_source"], "curl");
        assert_eq!(payload["properties"]["$process_person_profile"], false);
        assert_eq!(payload["properties"]["$geoip_disable"], true);

        fios_host::paths::override_state_dir(None);
    }
}
