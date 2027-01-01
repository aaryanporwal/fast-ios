//! The simctl client.
//!
//! simctl's path is resolved once per process (`xcrun -f simctl`) and then
//! run directly, saving xcrun's start-up on every call. When xcrun cannot
//! resolve it, each call falls back to `/usr/bin/xcrun simctl`.
//!
//! Device set: a custom CoreSimulator device set comes from, in order, the
//! task's override ([`with_device_set`], for library callers such as the
//! menu bar app and the daemon), the process-wide one ([`use_device_set`],
//! what the CLI's `--set` calls), then `FASTIOS_DEVICE_SET`. None means the
//! default set. Every simctl call passes `--set` when one applies.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use fios_core::model::SimDevice;
use fios_core::sim_health::BootFailure;
use fios_core::{Date, FiosError};
use fios_host::shell::{self, Cmd, ShellResult};
use serde::Deserialize;
use tokio::sync::OnceCell;

tokio::task_local! {
    static DEVICE_SET_OVERRIDE: Option<String>;
    static BOOT_TIMEOUT: Option<f64>;
}

static PROCESS_DEVICE_SET: RwLock<Option<String>> = RwLock::new(None);
static SIMCTL_PATH: OnceCell<String> = OnceCell::const_new();
/// Makes `FASTIOS_INJECT_BOOT_TIMEOUT` fire once per process.
static FAULT_USED: AtomicBool = AtomicBool::new(false);

/// How long [`shutdown_and_wait`] waits.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs `fut` with `set` as the device set of every simctl call inside it
/// (None: whatever applies outside).
pub async fn with_device_set<F: Future>(set: Option<String>, fut: F) -> F::Output {
    DEVICE_SET_OVERRIDE.scope(set.filter(|s| !s.is_empty()), fut).await
}

/// Runs `fut` on the default device set, whatever `--set` or
/// `FASTIOS_DEVICE_SET` say outside it (bench's shot scenario: the tree
/// runner only sees the default set).
pub async fn with_default_device_set<F: Future>(fut: F) -> F::Output {
    DEVICE_SET_OVERRIDE.scope(Some(String::new()), fut).await
}

/// Runs `fut` with an override exactly as [`device_set_override`] returned
/// it (`Some("")` forces the default set). For passing to spawned tasks.
pub async fn with_device_set_override<F: Future>(raw: Option<String>, fut: F) -> F::Output {
    DEVICE_SET_OVERRIDE.scope(raw, fut).await
}

/// The task's own override, for passing to spawned tasks with
/// [`with_device_set_override`]. `Some("")` means the default set was
/// forced with [`with_default_device_set`].
pub fn device_set_override() -> Option<String> {
    DEVICE_SET_OVERRIDE.try_with(Clone::clone).ok().flatten()
}

/// The custom device set in effect, or None for the default set.
pub fn device_set() -> Option<String> {
    if let Some(set) = device_set_override() {
        return if set.is_empty() { None } else { Some(set) };
    }
    if let Some(set) = PROCESS_DEVICE_SET.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(set);
    }
    std::env::var("FASTIOS_DEVICE_SET").ok().filter(|s| !s.is_empty())
}

/// Points every later simctl call in this process at a custom device set,
/// creating the folder when it does not exist yet (simctl refuses a missing
/// folder with "Provided set path does not exist"). Returns the full path.
pub fn use_device_set(path: &str) -> Result<String, FiosError> {
    let shown = resolve_device_set(path)?;
    *PROCESS_DEVICE_SET.write().unwrap_or_else(|e| e.into_inner()) = Some(shown.clone());
    Ok(shown)
}

/// The full path of a custom device set, creating the folder when it does
/// not exist yet, without changing the process's device set: what
/// [`use_device_set`] checks, for a caller that scopes the set to one task
/// with [`with_device_set`] (the MCP tools' `deviceSet`).
pub fn resolve_device_set(path: &str) -> Result<String, FiosError> {
    let expanded = fios_host::paths::expand_tilde(path);
    let full = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir().map(|d| d.join(&expanded)).unwrap_or(expanded)
    };
    let full = fios_host::paths::standardize(&full);
    let shown = full.display().to_string();
    if full.exists() {
        if !full.is_dir() {
            return Err(FiosError::simulator(format!(
                "{shown} is a file, not a folder. Pass a folder for --set, or leave --set out to use your normal simulators."
            )));
        }
    } else if let Err(e) = std::fs::create_dir_all(&full) {
        return Err(FiosError::simulator(format!(
            "Could not create the folder {shown} for --set ({e}). Pick a folder you can write to."
        )));
    }
    Ok(shown)
}

/// Forgets [`use_device_set`].
pub fn clear_device_set() {
    *PROCESS_DEVICE_SET.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Runs `fut` with a boot timeout (seconds): [`boot_and_wait`] inside it
/// gives up after that long and fails with `FiosError::Boot`.
pub async fn with_boot_timeout<F: Future>(seconds: Option<f64>, fut: F) -> F::Output {
    BOOT_TIMEOUT.scope(seconds, fut).await
}

/// The boot timeout in effect for this task.
pub fn boot_timeout() -> Option<f64> {
    BOOT_TIMEOUT.try_with(|t| *t).ok().flatten()
}

/// simctl's path from `xcrun -f simctl`, cached for the process.
pub async fn simctl_path() -> Option<String> {
    SIMCTL_PATH
        .get_or_try_init(|| async {
            let r = shell::run(Cmd::new("/usr/bin/xcrun").args(["-f", "simctl"])).await?;
            let path = r.text().trim().to_string();
            if path.is_empty() { Err(FiosError::internal("xcrun -f simctl printed nothing")) } else { Ok(path) }
        })
        .await
        .ok()
        .cloned()
}

/// A simctl command, with `--set` when a device set applies. Add a timeout
/// or `unchecked()` and pass it to `fios_host::shell::run`.
pub async fn command<I, S>(args: I) -> Cmd
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut cmd = match simctl_path().await {
        Some(path) => Cmd::new(path),
        None => Cmd::new("/usr/bin/xcrun").arg("simctl"),
    };
    if let Some(set) = device_set() {
        cmd = cmd.args(["--set".to_string(), set]);
    }
    cmd.args(args)
}

/// Runs simctl; fails when it exits non-zero.
pub async fn simctl<I, S>(args: I) -> Result<ShellResult, FiosError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    shell::run(command(args).await).await
}

/// Runs simctl; a non-zero exit is returned, not an error.
pub async fn simctl_unchecked<I, S>(args: I) -> Result<ShellResult, FiosError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    shell::run(command(args).await.unchecked()).await
}

#[derive(Deserialize)]
struct ListOutput {
    devices: BTreeMap<String, Vec<ListEntry>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListEntry {
    udid: String,
    name: String,
    state: String,
    is_available: Option<bool>,
    device_type_identifier: Option<String>,
}

/// Parses `simctl list devices -j`: booted first, then by runtime and name.
pub fn parse_devices(json: &[u8]) -> Result<Vec<SimDevice>, FiosError> {
    let list: ListOutput = serde_json::from_slice(json)?;
    let mut devices: Vec<SimDevice> = list
        .devices
        .into_iter()
        .flat_map(|(runtime, entries)| {
            entries.into_iter().map(move |e| SimDevice {
                udid: e.udid,
                name: e.name,
                state: e.state,
                is_available: e.is_available.unwrap_or(true),
                runtime_identifier: runtime.clone(),
                device_type_identifier: e.device_type_identifier,
            })
        })
        .collect();
    devices.sort_by(|a, b| {
        (!a.is_booted(), &a.runtime_identifier, &a.name).cmp(&(!b.is_booted(), &b.runtime_identifier, &b.name))
    });
    Ok(devices)
}

/// Device type identifier -> the name Xcode shows ("iPad Pro 13-inch (M5)").
static DEVICE_TYPE_NAMES: OnceCell<HashMap<String, String>> = OnceCell::const_new();

/// Parses `simctl list devicetypes -j` into identifier -> name.
pub fn parse_device_types(json: &[u8]) -> Result<HashMap<String, String>, FiosError> {
    #[derive(Deserialize)]
    struct Output {
        devicetypes: Vec<DeviceType>,
    }
    #[derive(Deserialize)]
    struct DeviceType {
        identifier: String,
        name: String,
    }
    let list: Output = serde_json::from_slice(json)?;
    Ok(list.devicetypes.into_iter().map(|t| (t.identifier, t.name)).collect())
}

/// Reads the device types' names for [`device_type_name`], once per process.
/// A failed read is tried again at the next call.
pub async fn load_device_type_names() {
    let read = DEVICE_TYPE_NAMES
        .get_or_try_init(|| async { parse_device_types(&simctl(["list", "devicetypes", "-j"]).await?.stdout) })
        .await;
    if let Err(e) = read {
        tracing::debug!("device types: {e}");
    }
}

/// "iPhone 18 Pro" for its device type identifier: Xcode's name once
/// [`load_device_type_names`] has read it, else the identifier's own words.
pub fn device_type_name(identifier: &str) -> String {
    DEVICE_TYPE_NAMES
        .get()
        .and_then(|names| names.get(identifier).cloned())
        .unwrap_or_else(|| identifier.rsplit('.').next().unwrap_or(identifier).replace('-', " "))
}

/// Every simulator in the device set.
pub async fn list_devices() -> Result<Vec<SimDevice>, FiosError> {
    let r = simctl(["list", "devices", "-j"]).await?;
    parse_devices(&r.stdout)
}

/// When each simulator was last used, by UDID, from `simctl list devices
/// -j`: `lastUsedAt` in Xcode 27.3, `lastBootedAt` under its other name. One
/// with neither is left out.
pub async fn last_used() -> Result<BTreeMap<String, Date>, FiosError> {
    #[derive(Deserialize)]
    struct List {
        devices: BTreeMap<String, Vec<Entry>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        udid: String,
        #[serde(default, with = "fios_core::json::date::iso_opt")]
        last_used_at: Option<Date>,
        #[serde(default, with = "fios_core::json::date::iso_opt")]
        last_booted_at: Option<Date>,
    }
    let r = simctl(["list", "devices", "-j"]).await?;
    let list: List = serde_json::from_slice(&r.stdout)?;
    Ok(list
        .devices
        .into_values()
        .flatten()
        .filter_map(|e| Some((e.udid, e.last_used_at.max(e.last_booted_at)?)))
        .collect())
}

/// Accepts a UDID, "booted" (exactly one booted device), or a unique name.
pub async fn resolve(selector: &str) -> Result<SimDevice, FiosError> {
    resolve_in(list_devices().await?, selector)
}

/// [`resolve`] over a device list.
pub fn resolve_in(devices: Vec<SimDevice>, selector: &str) -> Result<SimDevice, FiosError> {
    if let Some(d) = devices.iter().find(|d| d.udid.eq_ignore_ascii_case(selector)) {
        return Ok(d.clone());
    }
    let booted = selector.to_lowercase() == "booted";
    let mut matches: Vec<SimDevice> = devices
        .into_iter()
        .filter(|d| if booted { d.is_booted() } else { d.name == selector && d.is_available })
        .collect();
    if matches.len() == 1 {
        return Ok(matches.remove(0));
    }
    let set = device_set().map(|s| format!(" in device set {s}")).unwrap_or_default();
    Err(FiosError::simulator(if matches.is_empty() {
        if booted {
            format!(
                "No simulator is booted{set}. Get one with `fast-ios run` or `fast-ios lease`, or pass a UDID from `fast-ios status`."
            )
        } else {
            format!("No simulator matches \"{selector}\"{set}. `fast-ios status` lists UDIDs and names.")
        }
    } else {
        format!("{} simulators match \"{selector}\"; pass a UDID (`fast-ios status` lists them).", matches.len())
    }))
}

/// The simulator with this UDID.
pub async fn device(udid: &str) -> Result<SimDevice, FiosError> {
    list_devices()
        .await?
        .into_iter()
        .find(|d| d.udid == udid)
        .ok_or_else(|| FiosError::simulator(format!("Simulator {udid} no longer exists.")))
}

/// Boots the device and waits until its services are up. Inside
/// [`with_boot_timeout`] it gives up after that long; a timeout or a failed
/// boot is then `FiosError::Boot`.
pub async fn boot_and_wait(udid: &str) -> Result<(), FiosError> {
    let Some(timeout) = boot_timeout() else {
        simctl(["bootstatus", udid, "-b"]).await?;
        return Ok(());
    };
    // Fault injection for `bench --scenario parallel --inject-fault`: the
    // first boot in this process hangs past a 1 s deadline.
    let injected =
        std::env::var("FASTIOS_INJECT_BOOT_TIMEOUT").as_deref() == Ok("1") && !FAULT_USED.swap(true, Ordering::SeqCst);
    let limit = if injected { 1.0 } else { timeout };
    let cmd = command(["bootstatus", udid, "-b"]).await.timeout(Duration::from_secs_f64(limit.max(0.001)));
    match shell::run(cmd).await {
        Ok(_) => Ok(()),
        Err(FiosError::Timeout { .. }) => Err(FiosError::Boot(BootFailure::TimedOut { seconds: limit as u64 })),
        Err(FiosError::CommandFailed { stderr, status, .. }) if status != -1 => {
            Err(FiosError::Boot(BootFailure::BootFailed(stderr.trim().to_string())))
        }
        Err(e) => Err(e),
    }
}

/// Shuts the device down and waits until simctl reports it shut down
/// (within [`DEFAULT_SHUTDOWN_TIMEOUT`]).
pub async fn shutdown_and_wait(udid: &str) -> Result<(), FiosError> {
    shutdown_and_wait_within(udid, DEFAULT_SHUTDOWN_TIMEOUT).await
}

pub async fn shutdown_and_wait_within(udid: &str, timeout: Duration) -> Result<(), FiosError> {
    simctl_unchecked(["shutdown", udid]).await?;
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if device(udid).await?.state == "Shutdown" {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(FiosError::simulator(format!(
        "Simulator {udid} did not shut down within {:.1} seconds.",
        timeout.as_secs_f64()
    )))
}

/// Deletes the device with its apps and data, shutting it down first when
/// it runs. A device that is already gone counts as deleted.
pub async fn delete_device(udid: &str) -> Result<(), FiosError> {
    let Some(found) = list_devices().await?.into_iter().find(|d| d.udid.eq_ignore_ascii_case(udid)) else {
        return Ok(());
    };
    if found.state != "Shutdown" {
        shutdown_and_wait(&found.udid).await?;
    }
    simctl(["delete", found.udid.as_str()]).await?;
    Ok(())
}

/// Labels launchd inside the booted simulator reports as disabled.
pub async fn print_disabled(udid: &str) -> Result<BTreeSet<String>, FiosError> {
    let out = simctl(["spawn", udid, "launchctl", "print-disabled", "system"]).await?;
    Ok(parse_disabled(&out.text()))
}

/// [`print_disabled`], or None when it cannot be read.
pub async fn live_disabled(udid: &str) -> Option<BTreeSet<String>> {
    print_disabled(udid).await.ok()
}

pub async fn launchctl_disable(udid: &str, label: &str) -> Result<(), FiosError> {
    simctl(["spawn".to_string(), udid.to_string(), "launchctl".into(), "disable".into(), format!("system/{label}")])
        .await?;
    Ok(())
}

/// Parses `"label" => disabled` (or `=> true`) lines.
pub fn parse_disabled(output: &str) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for line in output.split('\n').filter(|l| !l.is_empty()) {
        let parts: Vec<&str> = line.split('"').collect();
        if parts.len() < 3 {
            continue;
        }
        let value = parts[2].replace("=>", "");
        let value = value.trim_matches(|c: char| c == ' ' || c == '\t');
        if value.starts_with("disabled") || value.starts_with("true") {
            set.insert(parts[1].to_string());
        }
    }
    set
}

/// The runtime's root folder (`RuntimeRoot` in `simctl list runtimes -j`).
pub async fn runtime_root(identifier: &str) -> Result<String, FiosError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct R {
        identifier: String,
        runtime_root: Option<String>,
    }
    #[derive(Deserialize)]
    struct Runtimes {
        runtimes: Vec<R>,
    }
    let out = simctl(["list", "runtimes", "-j"]).await?;
    let list: Runtimes = serde_json::from_slice(&out.stdout)?;
    list.runtimes
        .into_iter()
        .find(|r| r.identifier == identifier)
        .and_then(|r| r.runtime_root)
        .ok_or_else(|| FiosError::simulator(format!("Runtime {identifier} has no RuntimeRoot.")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeMac, device};

    #[test]
    fn parses_print_disabled_in_both_formats() {
        let out = "disabled services = {\n\t\"com.apple.assetsd\" => disabled\n\t\"com.apple.contactsd\" => true\n\t\"com.apple.backboardd\" => enabled\n\t\"com.apple.healthd\" => false\n}\n";
        assert_eq!(parse_disabled(out), ["com.apple.assetsd", "com.apple.contactsd"].map(String::from).into());
        assert!(parse_disabled("").is_empty());
    }

    #[test]
    fn device_type_names() {
        let id = "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro";
        let json = format!(r#"{{"devicetypes":[{{"identifier":"{id}","name":"iPhone 18 Pro","bundlePath":"/x"}}]}}"#);
        assert_eq!(parse_device_types(json.as_bytes()).unwrap()[id], "iPhone 18 Pro");
        // Not listed by simctl: the identifier's own words.
        assert_eq!(device_type_name("com.apple.CoreSimulator.SimDeviceType.Not-Listed"), "Not Listed");
    }

    #[test]
    fn runtime_names() {
        assert_eq!(device("U", "Booted").runtime_name(), "iOS 27.0");
    }

    #[test]
    fn devices_sort_booted_first() {
        let json = br#"{"devices":{
            "com.apple.CoreSimulator.SimRuntime.iOS-27-0":[
                {"udid":"B","name":"iPhone B","state":"Shutdown","isAvailable":true},
                {"udid":"A","name":"iPhone A","state":"Booted","deviceTypeIdentifier":"dt"}],
            "com.apple.CoreSimulator.SimRuntime.iOS-26-5":[
                {"udid":"C","name":"iPhone C","state":"Shutdown","isAvailable":false}]}}"#;
        let d = parse_devices(json).unwrap();
        let order: Vec<&str> = d.iter().map(|d| d.udid.as_str()).collect();
        assert_eq!(order, ["A", "C", "B"]);
        assert!(d[0].is_available);
        assert!(!d[1].is_available);
    }

    #[test]
    fn resolve_rules() {
        let devs = vec![device("AAA", "Booted"), device("BBB", "Shutdown")];
        assert_eq!(resolve_in(devs.clone(), "aaa").unwrap().udid, "AAA");
        assert_eq!(resolve_in(devs.clone(), "booted").unwrap().udid, "AAA");
        let e = resolve_in(devs.clone(), "Test iPhone").unwrap_err();
        assert_eq!(e.to_string(), "2 simulators match \"Test iPhone\"; pass a UDID (`fast-ios status` lists them).");
        let e = resolve_in(vec![device("BBB", "Shutdown")], "booted").unwrap_err();
        assert_eq!(e.code(), "simulator");
        assert!(e.to_string().starts_with("No simulator is booted. Get one with"));
        let e = resolve_in(devs, "nope").unwrap_err();
        assert_eq!(e.to_string(), "No simulator matches \"nope\". `fast-ios status` lists UDIDs and names.");
    }

    #[tokio::test]
    async fn calls_simctl_directly_with_the_device_set() {
        let fake = FakeMac::new(|args| {
            if args.ends_with(&["list".into(), "devices".into(), "-j".into()]) {
                (0, r#"{"devices":{}}"#.into())
            } else {
                (0, String::new())
            }
        });
        fake.run(with_device_set(Some("/tmp/set".into()), async {
            assert_eq!(device_set().as_deref(), Some("/tmp/set"));
            list_devices().await.unwrap();
        }))
        .await;
        let calls = fake.calls();
        let last = calls.last().unwrap();
        assert_eq!(last[0], crate::testutil::SIMCTL);
        assert_eq!(&last[1..], ["--set", "/tmp/set", "list", "devices", "-j"]);
    }

    #[tokio::test]
    async fn boot_timeout_becomes_a_boot_failure() {
        let fake = FakeMac::new(|args| {
            if args.contains(&"bootstatus".to_string()) { (149, "Unable to boot\n".into()) } else { (0, String::new()) }
        });
        let e = fake.run(with_boot_timeout(Some(30.0), boot_and_wait("U"))).await.unwrap_err();
        assert_eq!(e.boot_failure(), Some(&BootFailure::BootFailed("Unable to boot".into())));
        let e = fake.run(boot_and_wait("U")).await.unwrap_err();
        assert_eq!(e.code(), "command_failed");
    }

    #[tokio::test]
    async fn shutdown_waits_for_the_state() {
        let fake = FakeMac::new(|args| {
            if args.contains(&"list".to_string()) {
                (0, r#"{"devices":{"rt":[{"udid":"U","name":"n","state":"Shutdown"}]}}"#.into())
            } else {
                (0, String::new())
            }
        });
        fake.run(shutdown_and_wait("U")).await.unwrap();
        assert!(fake.calls().iter().any(|c| c.ends_with(&["shutdown".into(), "U".into()])));
    }
}
