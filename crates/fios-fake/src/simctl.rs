//! `xcrun simctl`, with the output shapes fast-ios parses (Simctl.swift,
//! SimHealth.swift, LiveSlimmer.swift, HealServiceMap.swift, Measure.swift)
//! and the exit statuses and messages simctl uses.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::spawner::{Out, Shared};
use crate::world::{App, DeviceState, ToolError, ToolResult, World};

/// A 1×1 PNG, what `io screenshot` writes.
pub const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D,
    0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Privacy services `simctl privacy` accepts.
pub const PRIVACY_SERVICES: &[&str] = &[
    "all",
    "calendar",
    "contacts-limited",
    "contacts",
    "location",
    "location-always",
    "photos-add",
    "photos",
    "media-library",
    "microphone",
    "motion",
    "reminders",
    "siri",
];

pub(crate) async fn run(shared: &Arc<Shared>, set: Option<PathBuf>, args: Vec<String>) -> Out {
    let pause = shared.lock().timings.simctl;
    if !pause.is_zero() {
        tokio::time::sleep(pause).await;
    }
    let Some(sub) = args.first().cloned() else {
        return Out::status(64, Vec::new(), "usage: simctl [--set <path>] <subcommand> ...\n");
    };
    let rest = &args[1..];
    match sub.as_str() {
        "list" => locked(shared, |w| list(w, set.as_deref(), rest)),
        "create" => locked(shared, |w| create(w, set.as_deref(), rest)),
        "clone" => locked(shared, |w| clone(w, set.as_deref(), rest)),
        "boot" => locked(shared, |w| boot(w, set.as_deref(), rest)),
        "bootstatus" => bootstatus(shared, set, rest).await,
        "shutdown" => locked(shared, |w| shutdown(w, set.as_deref(), rest)),
        "delete" => locked(shared, |w| delete(w, set.as_deref(), rest)),
        "erase" => locked(shared, |w| each_device(w, set.as_deref(), rest, "erase", World::erase)),
        "spawn" => spawn(shared, set, rest).await,
        "privacy" => locked(shared, |w| privacy(w, set.as_deref(), rest)),
        "io" => io(shared, set, rest).await,
        "install" => locked(shared, |w| install(w, set.as_deref(), rest)),
        "uninstall" => locked(shared, |w| uninstall(w, set.as_deref(), rest)),
        "launch" => locked(shared, |w| launch(w, set.as_deref(), rest)),
        "terminate" => locked(shared, |w| terminate(w, set.as_deref(), rest)),
        "listapps" => locked(shared, |w| listapps(w, set.as_deref(), rest)),
        "get_app_container" => locked(shared, |w| app_container(w, set.as_deref(), rest)),
        "openurl" => locked(shared, |w| booted_device(w, set.as_deref(), rest.first()).map(|_| Out::empty())),
        "getenv" => locked(shared, |w| {
            booted_device(w, set.as_deref(), rest.first()).map(|_| match rest.get(1).map(String::as_str) {
                Some("HOME") => Out::ok("/Users/fake\n"),
                _ => Out::status(1, Vec::new(), String::new()),
            })
        }),
        other => Out::status(64, Vec::new(), format!("Unknown subcommand '{other}'\n")),
    }
}

fn locked(shared: &Shared, f: impl FnOnce(&mut World) -> ToolResult<Out>) -> Out {
    let mut w = shared.lock();
    f(&mut w).into()
}

fn usage(text: &str) -> ToolError {
    ToolError::new(64, format!("Usage: simctl {text}"))
}

fn booted_device(w: &mut World, set: Option<&Path>, selector: Option<&String>) -> ToolResult<(PathBuf, String)> {
    let set = w.open_set(set)?;
    let sel = selector.ok_or_else(|| usage("<device> …"))?;
    let udid = w.resolve(&set, sel)?;
    let d = w.device(&set, &udid).ok_or_else(|| ToolError::invalid_device(sel))?;
    if !d.is_booted() {
        return Err(ToolError::new(
            149,
            "An error was encountered processing the command (domain=com.apple.CoreSimulator.SimError, code=405):\nUnable to lookup in current state: Shutdown",
        ));
    }
    Ok((set, udid))
}

// MARK: list

fn list(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let set = w.open_set(set)?;
    let json = rest.iter().any(|a| a == "-j" || a == "--json");
    let only_available = rest.iter().any(|a| a == "available");
    let kind = rest.iter().find(|a| !a.starts_with('-') && *a != "available").map(String::as_str);
    let mut top = Map::new();
    let want = |k: &str| kind.is_none() || kind == Some(k);
    if want("devicetypes") {
        top.insert("devicetypes".into(), device_types_json(w));
    }
    if want("runtimes") {
        top.insert("runtimes".into(), runtimes_json(w));
    }
    if want("devices") {
        top.insert("devices".into(), devices_json(w, &set, only_available));
    }
    if want("pairs") {
        top.insert("pairs".into(), json!({}));
    }
    if top.is_empty() {
        return Err(usage("list [-j | --json] [-v] [devices|devicetypes|runtimes|pairs] [<search term>|available]"));
    }
    if json {
        let text = fios_core::json::to_string_pretty(&Value::Object(top)).unwrap_or_default() + "\n";
        return Ok(Out::ok(text));
    }
    Ok(Out::ok(list_text(w, &set, kind)))
}

fn devices_json(w: &World, set: &Path, only_available: bool) -> Value {
    let mut by_runtime: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for rt in &w.runtimes {
        by_runtime.entry(rt.identifier.clone()).or_default();
    }
    for d in w.devices(set) {
        if only_available && !d.available {
            continue;
        }
        let mut e = Map::new();
        e.insert("dataPath".into(), json!(set.join(&d.udid).join("data").to_string_lossy()));
        e.insert("dataPathSize".into(), json!(if d.last_booted_at.is_some() { 1_204_543_488u64 } else { 18_337_792 }));
        e.insert(
            "logPath".into(),
            json!(w.paths.home.join("Library/Logs/CoreSimulator").join(&d.udid).to_string_lossy()),
        );
        e.insert("udid".into(), json!(d.udid));
        e.insert("isAvailable".into(), json!(d.available));
        if !d.available {
            e.insert("availabilityError".into(), json!("runtime profile not found using \"System\" match policy"));
        }
        e.insert("deviceTypeIdentifier".into(), json!(d.device_type));
        e.insert("state".into(), json!(d.state.as_str()));
        e.insert("name".into(), json!(d.name));
        if let Some(at) = &d.last_booted_at {
            e.insert("lastBootedAt".into(), json!(fios_core::json::date::format(at)));
            e.insert("logPathSize".into(), json!(65_536));
        }
        by_runtime.entry(d.runtime.clone()).or_default().push(Value::Object(e));
    }
    for list in by_runtime.values_mut() {
        list.sort_by(|a, b| {
            a["name"].as_str().cmp(&b["name"].as_str()).then(a["udid"].as_str().cmp(&b["udid"].as_str()))
        });
    }
    json!(by_runtime)
}

fn runtimes_json(w: &World) -> Value {
    let runtimes: Vec<Value> = w
        .runtimes
        .iter()
        .map(|rt| {
            let types: Vec<Value> = w
                .device_types
                .iter()
                .filter(|t| rt.device_types.contains(&t.identifier))
                .map(|t| {
                    json!({
                        "bundlePath": format!("/Library/Developer/CoreSimulator/Profiles/DeviceTypes/{}.simdevicetype", t.name),
                        "name": t.name,
                        "identifier": t.identifier,
                        "productFamily": t.family,
                    })
                })
                .collect();
            json!({
                "bundlePath": w.paths.runtime_bundle(&rt.identifier).to_string_lossy(),
                "buildversion": rt.build,
                "platform": rt.platform,
                "runtimeRoot": w.paths.runtime_root(&rt.identifier).to_string_lossy(),
                "identifier": rt.identifier,
                "version": rt.version,
                "isInternal": false,
                "isAvailable": rt.available,
                "name": rt.name,
                "supportedDeviceTypes": types,
            })
        })
        .collect();
    Value::Array(runtimes)
}

fn device_types_json(w: &World) -> Value {
    Value::Array(
        w.device_types
            .iter()
            .map(|t| {
                json!({
                    "productFamily": t.family,
                    "bundlePath": format!("/Library/Developer/CoreSimulator/Profiles/DeviceTypes/{}.simdevicetype", t.name),
                    "maxRuntimeVersion": 4_294_967_295u64,
                    "maxRuntimeVersionString": "65535.255.255",
                    "identifier": t.identifier,
                    "modelIdentifier": "iPhone99,1",
                    "minRuntimeVersionString": "26.0.0",
                    "minRuntimeVersion": 1_703_936u64,
                    "name": t.name,
                })
            })
            .collect(),
    )
}

fn list_text(w: &World, set: &Path, kind: Option<&str>) -> String {
    let mut out = String::new();
    if kind.is_none() || kind == Some("devices") {
        out.push_str("== Devices ==\n");
        for rt in &w.runtimes {
            out.push_str(&format!("-- {} --\n", rt.name));
            for d in w.devices(set).filter(|d| d.runtime == rt.identifier) {
                out.push_str(&format!("    {} ({}) ({}) \n", d.name, d.udid, d.state.as_str()));
            }
        }
    }
    if kind.is_none() || kind == Some("runtimes") {
        out.push_str("== Runtimes ==\n");
        for rt in &w.runtimes {
            out.push_str(&format!("{} ({} - {}) - {}\n", rt.name, rt.version, rt.build, rt.identifier));
        }
    }
    out
}

// MARK: lifecycle

fn create(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let (name, ty) = match rest {
        [n, t, ..] => (n, t),
        _ => return Err(usage("create <name> <device type id> [<runtime id>]")),
    };
    let udid = w.create(set, name, ty, rest.get(2).map(String::as_str))?;
    Ok(Out::ok(format!("{udid}\n")))
}

fn clone(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let (src, name) = match rest {
        [s, n, ..] => (s, n),
        _ => return Err(usage("clone <device> <new name> [<destination device set>]")),
    };
    let dest = rest.get(2).map(PathBuf::from);
    let udid = w.clone_device(set, src, name, dest.as_deref())?;
    Ok(Out::ok(format!("{udid}\n")))
}

fn boot(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let set = w.open_set(set)?;
    let sel = rest.first().ok_or_else(|| usage("boot <device> [--arch=<arch>]"))?;
    let udid = w.resolve(&set, sel)?;
    w.boot(&set, &udid)?;
    Ok(Out::empty())
}

fn shutdown(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let set = w.open_set(set)?;
    let sel = rest.first().ok_or_else(|| usage("shutdown <device> | all"))?;
    if sel == "all" {
        let booted: Vec<String> = w.devices(&set).filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
        for u in booted {
            w.shutdown(&set, &u)?;
        }
        return Ok(Out::empty());
    }
    let udid = w.resolve(&set, sel)?;
    w.shutdown(&set, &udid)?;
    Ok(Out::empty())
}

fn delete(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let set = w.open_set(set)?;
    if rest.is_empty() {
        return Err(usage("delete <device> [... <device n>] | unavailable | all"));
    }
    let targets: Vec<String> = match rest[0].as_str() {
        "all" => w.devices(&set).map(|d| d.udid.clone()).collect(),
        "unavailable" => w.devices(&set).filter(|d| !d.available).map(|d| d.udid.clone()).collect(),
        _ => rest.iter().map(|s| w.resolve(&set, s)).collect::<ToolResult<_>>()?,
    };
    for u in targets {
        if w.device(&set, &u).is_some_and(|d| d.is_booted()) {
            w.shutdown(&set, &u)?;
        }
        w.delete(&set, &u)?;
    }
    Ok(Out::empty())
}

fn each_device(
    w: &mut World,
    set: Option<&Path>,
    rest: &[String],
    what: &str,
    f: fn(&mut World, &Path, &str) -> ToolResult<()>,
) -> ToolResult<Out> {
    let set = w.open_set(set)?;
    if rest.is_empty() {
        return Err(usage(&format!("{what} <device> [... <device n>] | all")));
    }
    let targets: Vec<String> = if rest[0] == "all" {
        w.devices(&set).map(|d| d.udid.clone()).collect()
    } else {
        rest.iter().map(|s| w.resolve(&set, s)).collect::<ToolResult<_>>()?
    };
    for u in targets {
        f(w, &set, &u)?;
    }
    Ok(Out::empty())
}

/// `bootstatus <device> [-b]`: waits until the boot finished. With `-b` it
/// boots a stopped simulator first; without, it waits for someone else to.
async fn bootstatus(shared: &Arc<Shared>, set: Option<PathBuf>, rest: &[String]) -> Out {
    let Some(sel) = rest.iter().find(|a| !a.starts_with('-')).cloned() else {
        return usage("bootstatus <device> [-bcd]").into();
    };
    let boot_it = rest.iter().any(|a| a == "-b");
    let (set, udid) = {
        let mut w = shared.lock();
        let set = match w.open_set(set.as_deref()) {
            Ok(s) => s,
            Err(e) => return e.into(),
        };
        match w.resolve(&set, &sel) {
            Ok(u) => (set, u),
            Err(e) => return e.into(),
        }
    };
    enum Next {
        Done(Out),
        Hang,
        Wait(Option<tokio::time::Instant>),
    }
    let mut booted_here = false;
    let mut hang_checked = false;
    loop {
        let next = {
            let mut w = shared.lock();
            let Some(d) = w.device(&set, &udid) else {
                // Deleted while we waited.
                return ToolError::invalid_device(&udid).into();
            };
            let name = d.name.clone();
            let ready_at = d.live.as_ref().map(|l| l.ready_at);
            let stopped = d.state == DeviceState::Shutdown;
            match ready_at {
                None if stopped && boot_it && !booted_here => {
                    if let Err(e) = w.boot(&set, &udid) {
                        return e.into();
                    }
                    booted_here = true;
                    continue;
                }
                None => Next::Wait(None),
                Some(_)
                    if !hang_checked && {
                        hang_checked = true;
                        crate::world::take_pending(&mut w.boot_hangs, &udid)
                    } =>
                {
                    Next::Hang
                }
                Some(t) if tokio::time::Instant::now() >= t => {
                    let msg = if booted_here {
                        format!("Monitoring boot status for {name} ({udid}).\nWaiting on Data Migration\nFinished.\n")
                    } else {
                        format!("Monitoring boot status for {name} ({udid}).\nDevice already booted, nothing to do.\n")
                    };
                    Next::Done(Out::ok(msg))
                }
                Some(t) => Next::Wait(Some(t)),
            }
        };
        match next {
            Next::Done(out) => return out,
            Next::Hang => return std::future::pending().await,
            Next::Wait(Some(t)) => tokio::time::sleep_until(t).await,
            // Stopped and not ours to boot: poll, as bootstatus does.
            Next::Wait(None) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

// MARK: spawn

async fn spawn(shared: &Arc<Shared>, set: Option<PathBuf>, rest: &[String]) -> Out {
    let mut i = 0;
    while i < rest.len() && rest[i].starts_with('-') {
        i += 1;
    }
    let (Some(sel), Some(exe)) = (rest.get(i), rest.get(i + 1)) else {
        return usage("spawn [-w | --wait-for-debugger] [-s | --standalone] [-a <arch>] <device> <path to executable> [<argv 1> <argv 2> ... <argv n>]").into();
    };
    let args = &rest[i + 2..];
    let exe_name = exe.rsplit('/').next().unwrap_or(exe).to_string();
    let (set, udid) = {
        let mut w = shared.lock();
        match booted_device(&mut w, set.as_deref(), Some(sel)) {
            Ok(x) => x,
            Err(e) => return e.into(),
        }
    };
    match exe_name.as_str() {
        "launchctl" => {
            let mut w = shared.lock();
            launchctl(&mut w, &set, &udid, args).into()
        }
        "log" => {
            let lines = {
                let mut w = shared.lock();
                match w.device_mut(&set, &udid) {
                    Ok(d) => std::mem::take(&mut d.log_lines),
                    Err(e) => return e.into(),
                }
            };
            if lines.is_empty() {
                // `log stream` never ends by itself.
                return std::future::pending().await;
            }
            let mut text = String::from("Filtering the log data using the given predicate\n");
            for l in lines {
                text.push_str(&l);
                text.push('\n');
            }
            Out::ok(text)
        }
        _ => Out::empty(),
    }
}

/// `launchctl` inside a booted simulator.
fn launchctl(w: &mut World, set: &Path, udid: &str, args: &[String]) -> ToolResult<Out> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let label_of = |target: Option<&String>| -> ToolResult<String> {
        let t = target.ok_or_else(|| ToolError::new(64, "Usage: launchctl <subcommand> <service-target>"))?;
        Ok(t.strip_prefix("system/").unwrap_or(t).to_string())
    };
    match sub {
        "print-disabled" => {
            let live = w.live_mut(set, udid)?;
            let mut text = String::from("disabled services = {\n");
            for (label, disabled) in &live.overrides {
                text.push_str(&format!("\t\"{label}\" => {}\n", if *disabled { "disabled" } else { "enabled" }));
            }
            text.push_str("}\nlogin item associations = {\n}\n");
            Ok(Out::ok(text))
        }
        "disable" | "enable" => {
            let label = label_of(args.get(1))?;
            w.set_override(set, udid, &label, sub == "disable")?;
            Ok(Out::empty())
        }
        "bootout" => {
            let label = label_of(args.get(1))?;
            let live = w.live_mut(set, udid)?;
            if live.loaded.remove(&label).is_some() {
                Ok(Out::empty())
            } else {
                Err(ToolError::new(3, "Boot-out failed: 3: No such process"))
            }
        }
        "bootstrap" => {
            let plist =
                args.get(2).ok_or_else(|| ToolError::new(64, "Usage: launchctl bootstrap <domain-target> <path>"))?;
            let runtime = w.device(set, udid).map(|d| d.runtime.clone()).unwrap_or_default();
            let job = w
                .job_for_plist(&runtime, plist)
                .ok_or_else(|| ToolError::new(2, format!("Bootstrap failed: 2: No such file or directory: {plist}")))?;
            let pid = w.pid();
            let live = w.live_mut(set, udid)?;
            if live.overrides.get(&job.label) == Some(&true) {
                return Err(ToolError::new(119, "Bootstrap failed: 119: Service is disabled"));
            }
            if live.loaded.contains_key(&job.label) {
                return Err(ToolError::new(5, "Bootstrap failed: 5: Input/output error"));
            }
            live.loaded.insert(job.label.clone(), pid);
            Ok(Out::empty())
        }
        "print" => {
            let label = label_of(args.get(1))?;
            let live = w.live_mut(set, udid)?;
            match live.loaded.get(&label) {
                Some(pid) => Ok(Out::ok(format!(
                    "system/{label} = {{\n\tactive count = 1\n\tpath = /System/Library/LaunchDaemons/{label}.plist\n\tstate = running\n\n\tprogram = /usr/libexec/{}\n\tpid = {pid}\n}}\n",
                    label.rsplit('.').next().unwrap_or(&label)
                ))),
                None => Err(ToolError::new(113, format!("Could not find service \"{label}\" in domain for port"))),
            }
        }
        "list" => {
            let live = w.live_mut(set, udid)?;
            let mut text = String::from("PID\tStatus\tLabel\n");
            for (label, pid) in &live.loaded {
                text.push_str(&format!("{pid}\t0\t{label}\n"));
            }
            Ok(Out::ok(text))
        }
        other => Err(ToolError::new(64, format!("Unrecognized subcommand: {other}"))),
    }
}

// MARK: privacy, io, apps

fn privacy(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let (sel, action, service) = match rest {
        [s, a, v, ..] => (s, a.as_str(), v.as_str()),
        _ => return Err(usage("privacy <device> <action> <service> [<bundle identifier>]")),
    };
    if !matches!(action, "grant" | "revoke" | "reset") {
        return Err(ToolError::new(64, format!("Unknown action '{action}'. Use grant, revoke or reset.")));
    }
    if !PRIVACY_SERVICES.contains(&service) {
        return Err(ToolError::new(64, format!("Unknown service '{service}'.")));
    }
    let bundle = rest.get(3).cloned();
    if action != "reset" && bundle.is_none() {
        return Err(usage("privacy <device> grant|revoke <service> <bundle identifier>"));
    }
    let set = w.open_set(set)?;
    let udid = w.resolve(&set, sel)?;
    let d = w.device_mut(&set, &udid)?;
    let services: Vec<String> = if service == "all" {
        PRIVACY_SERVICES.iter().filter(|s| **s != "all").map(|s| s.to_string()).collect()
    } else {
        vec![service.to_string()]
    };
    for s in services {
        let entry = d.privacy.entry(s).or_default();
        match action {
            "grant" => {
                entry.insert(bundle.clone().unwrap_or_default(), true);
            }
            "revoke" => {
                entry.insert(bundle.clone().unwrap_or_default(), false);
            }
            _ => match &bundle {
                Some(b) => {
                    entry.remove(b);
                }
                None => entry.clear(),
            },
        }
    }
    Ok(Out::empty())
}

async fn io(shared: &Arc<Shared>, set: Option<PathBuf>, rest: &[String]) -> Out {
    let (sel, op) = match rest {
        [s, o, ..] => (s.clone(), o.clone()),
        _ => return usage("io <device> <operation> <arguments>").into(),
    };
    if op != "screenshot" && op != "recordVideo" {
        return ToolError::new(64, format!("Unknown operation '{op}'")).into();
    }
    let pause = {
        let mut w = shared.lock();
        if let Err(e) = booted_device(&mut w, set.as_deref(), Some(&sel)) {
            return e.into();
        }
        w.timings.screenshot
    };
    if !pause.is_zero() {
        tokio::time::sleep(pause).await;
    }
    // Deleted or stopped while the screenshot was taken?
    {
        let mut w = shared.lock();
        if let Err(e) = booted_device(&mut w, set.as_deref(), Some(&sel)) {
            return e.into();
        }
    }
    let Some(path) = rest[2..].iter().rev().find(|a| !a.starts_with("--")) else {
        return usage("io <device> screenshot [--type=<type>] [--display=<display>] [--mask=<policy>] <file or url>")
            .into();
    };
    if path == "-" {
        return Out::status(0, TINY_PNG.to_vec(), "Detected file type 'PNG' from extension\n");
    }
    if let Some(dir) = Path::new(path).parent()
        && !dir.as_os_str().is_empty()
        && !dir.is_dir()
    {
        return ToolError::new(2, format!("Error creating the image: {path}: No such file or directory")).into();
    }
    if let Err(e) = std::fs::write(path, TINY_PNG) {
        return ToolError::new(1, format!("Error creating the image: {e}")).into();
    }
    Out::status(0, Vec::new(), format!("Detected file type 'PNG' from extension\nWrote screenshot to: {path}\n"))
}

fn app_identity(path: &str) -> (String, String, String) {
    let folder = Path::new(path);
    let stem = folder.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "App".into());
    let info = plist::Value::from_file(folder.join("Info.plist")).ok();
    let dict = info.as_ref().and_then(|v| v.as_dictionary());
    let get = |k: &str| dict.and_then(|d| d.get(k)).and_then(|v| v.as_string()).map(str::to_string);
    let bundle = get("CFBundleIdentifier").unwrap_or_else(|| format!("com.example.{stem}"));
    let exe = get("CFBundleExecutable").unwrap_or_else(|| stem.clone());
    let name = get("CFBundleName").unwrap_or(stem);
    (bundle, exe, name)
}

fn install(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let path = rest.get(1).ok_or_else(|| usage("install <device> <path>"))?;
    let (set, udid) = booted_device(w, set, rest.first())?;
    let (bundle, exe, name) = app_identity(path);
    let d = w.device_mut(&set, &udid)?;
    d.apps.insert(bundle.clone(), App { bundle_id: bundle, executable: exe, name, source: path.clone() });
    Ok(Out::empty())
}

fn uninstall(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let bundle = rest.get(1).ok_or_else(|| usage("uninstall <device> <app bundle identifier>"))?;
    let (set, udid) = booted_device(w, set, rest.first())?;
    let d = w.device_mut(&set, &udid)?;
    d.apps.remove(bundle);
    if let Some(l) = d.live.as_mut() {
        l.apps.remove(bundle);
    }
    Ok(Out::empty())
}

fn launch(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let positional: Vec<&String> = rest.iter().filter(|a| !a.starts_with('-')).collect();
    let (sel, bundle) = match positional.as_slice() {
        [s, b, ..] => ((*s).clone(), (*b).clone()),
        _ => {
            return Err(usage(
                "launch [-w | --wait-for-debugger] [--console|--console-pty] <device> <app bundle identifier> [<argv 1> ...]",
            ));
        }
    };
    let (set, udid) = booted_device(w, set, Some(&sel))?;
    let pid = w.pid();
    let d = w.device_mut(&set, &udid)?;
    if !d.apps.contains_key(&bundle) && !bundle.starts_with("com.apple.") {
        return Err(ToolError::new(
            4,
            format!(
                "An error was encountered processing the command (domain=FBSOpenApplicationServiceErrorDomain, code=4):\nThe request to open \"{bundle}\" failed."
            ),
        ));
    }
    if let Some(l) = d.live.as_mut() {
        l.apps.insert(bundle.clone(), pid);
    }
    Ok(Out::ok(format!("{bundle}: {pid}\n")))
}

fn terminate(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let bundle = rest.get(1).ok_or_else(|| usage("terminate <device> <app bundle identifier>"))?;
    let (set, udid) = booted_device(w, set, rest.first())?;
    let d = w.device_mut(&set, &udid)?;
    match d.live.as_mut().and_then(|l| l.apps.remove(bundle)) {
        Some(_) => Ok(Out::empty()),
        None => Err(ToolError::new(
            3,
            format!(
                "An error was encountered processing the command (domain=com.apple.CoreSimulator.SimError, code=164):\nfound nothing to terminate: {bundle}"
            ),
        )),
    }
}

/// `listapps` prints an old-style (OpenStep) property list.
fn listapps(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let (set, udid) = booted_device(w, set, rest.first())?;
    let d = w.device(&set, &udid).ok_or_else(|| ToolError::invalid_device(&udid))?;
    let mut entries: BTreeMap<String, Vec<(&str, String)>> = BTreeMap::new();
    for (bundle, exe, name) in
        [("com.apple.mobilesafari", "MobileSafari", "Safari"), ("com.apple.Preferences", "Preferences", "Settings")]
    {
        entries.insert(
            bundle.into(),
            vec![
                ("ApplicationType", "System".into()),
                ("CFBundleDisplayName", name.into()),
                ("CFBundleExecutable", exe.into()),
                ("CFBundleIdentifier", bundle.into()),
                ("CFBundleName", name.into()),
                ("Path", format!("/Applications/{exe}.app")),
            ],
        );
    }
    for app in d.apps.values() {
        let container = container_path(&set, &udid, &app.bundle_id, &app.name, "app");
        entries.insert(
            app.bundle_id.clone(),
            vec![
                ("ApplicationType", "User".into()),
                ("CFBundleDisplayName", app.name.clone()),
                ("CFBundleExecutable", app.executable.clone()),
                ("CFBundleIdentifier", app.bundle_id.clone()),
                ("CFBundleName", app.name.clone()),
                ("Path", container),
            ],
        );
    }
    let mut text = String::from("{\n");
    for (bundle, fields) in entries {
        text.push_str(&format!("    {} =     {{\n", openstep(&bundle)));
        for (k, v) in fields {
            text.push_str(&format!("        {k} = {};\n", openstep(&v)));
        }
        text.push_str("    };\n");
    }
    text.push_str("}\n");
    Ok(Out::ok(text))
}

/// An OpenStep string: bare when it is only letters, digits and `_`, quoted otherwise.
fn openstep(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        s.to_string()
    } else {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

fn stable_uuid(seed: &str) -> String {
    use sha2::Digest;
    let h = hex::encode_upper(sha2::Sha256::digest(seed.as_bytes()));
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn container_path(set: &Path, udid: &str, bundle: &str, name: &str, kind: &str) -> String {
    let base = set.join(udid).join("data/Containers");
    let p = match kind {
        "data" => base.join("Data/Application").join(stable_uuid(&format!("{udid}/{bundle}/data"))),
        _ => base
            .join("Bundle/Application")
            .join(stable_uuid(&format!("{udid}/{bundle}/app")))
            .join(format!("{name}.app")),
    };
    p.to_string_lossy().into_owned()
}

fn app_container(w: &mut World, set: Option<&Path>, rest: &[String]) -> ToolResult<Out> {
    let bundle =
        rest.get(1).ok_or_else(|| usage("get_app_container <device> <app bundle identifier> [<container>]"))?;
    let kind = rest.get(2).map(String::as_str).unwrap_or("app");
    let (set, udid) = booted_device(w, set, rest.first())?;
    let d = w.device(&set, &udid).ok_or_else(|| ToolError::invalid_device(&udid))?;
    let app = d.apps.get(bundle).ok_or_else(|| {
        ToolError::new(
            2,
            format!(
                "An error was encountered processing the command (domain=NSPOSIXErrorDomain, code=2):\nFailed to get the container for {bundle}\nNo such file or directory"
            ),
        )
    })?;
    Ok(Out::ok(format!("{}\n", container_path(&set, &udid, bundle, &app.name, kind))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openstep_quotes_what_needs_quoting() {
        assert_eq!(openstep("User"), "User");
        assert_eq!(openstep("com.apple.x"), "\"com.apple.x\"");
        assert_eq!(openstep("a \"b\""), "\"a \\\"b\\\"\"");
    }

    #[test]
    fn tiny_png_has_the_signature() {
        assert_eq!(&TINY_PNG[..8], b"\x89PNG\r\n\x1a\n");
    }
}
