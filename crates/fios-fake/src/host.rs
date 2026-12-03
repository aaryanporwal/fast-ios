//! Host tools: `launchctl` (the user's `gui/<uid>` domain, where the
//! fast-ios LaunchAgent lives), and the process tools Measure.swift falls
//! back to (`ps`, `pgrep`, `top`, `footprint`).

use std::path::Path;

use crate::spawner::{Out, Shared};
use crate::world::{HostAgent, ToolError, World};

/// The uid `id -u` prints on the fake Mac.
pub const FAKE_UID: u32 = 501;

pub(crate) fn id(args: &[String]) -> Out {
    match args.first().map(String::as_str) {
        Some("-u") => Out::ok(format!("{FAKE_UID}\n")),
        Some("-un") => Out::ok("fake\n"),
        _ => Out::ok(format!("uid={FAKE_UID}(fake) gid=20(staff)\n")),
    }
}

/// `gui/501/dev.fast-ios.auto` -> ("gui/501", Some("dev.fast-ios.auto")).
fn split_target(t: &str) -> (String, Option<String>) {
    let parts: Vec<&str> = t.splitn(3, '/').collect();
    match parts.as_slice() {
        [d, u, l] => (format!("{d}/{u}"), Some(l.to_string())),
        [d, u] => (format!("{d}/{u}"), None),
        _ => (t.to_string(), None),
    }
}

fn read_agent_plist(path: &Path) -> Option<(String, Vec<String>)> {
    let v = plist::Value::from_file(path).ok()?;
    let d = v.as_dictionary()?;
    let label = d.get("Label")?.as_string()?.to_string();
    let args = d
        .get("ProgramArguments")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_string().map(str::to_string)).collect())
        .unwrap_or_default();
    Some((label, args))
}

pub(crate) fn launchctl(shared: &Shared, args: &[String]) -> Out {
    let mut w = shared.lock();
    launchctl_in(&mut w, args).into()
}

fn launchctl_in(w: &mut World, args: &[String]) -> Result<Out, ToolError> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    match sub {
        "print" => {
            let target = args.get(1).ok_or_else(|| ToolError::new(64, "Usage: launchctl print <service-target>"))?;
            let (domain, label) = split_target(target);
            let Some(label) = label else {
                return Ok(Out::ok(format!("{domain} = {{\n\ttype = login\n}}\n")));
            };
            match w.agents.get(&label) {
                Some(a) => Ok(Out::ok(format!(
                    "{domain}/{label} = {{\n\tactive count = 1\n\tpath = {}\n\ttype = LaunchAgent\n\tstate = running\n\n\tprogram = {}\n\targuments = {{\n{}\t}}\n\n\tpid = {}\n}}\n",
                    a.plist,
                    a.program_arguments.first().cloned().unwrap_or_default(),
                    a.program_arguments.iter().map(|x| format!("\t\t{x}\n")).collect::<String>(),
                    a.pid
                ))),
                None => Err(ToolError::new(
                    113,
                    format!("Could not find service \"{label}\" in domain for user gui: {}", crate::host::FAKE_UID),
                )),
            }
        }
        "bootstrap" => {
            let plist =
                args.get(2).ok_or_else(|| ToolError::new(64, "Usage: launchctl bootstrap <domain-target> <path>"))?;
            let (label, program_arguments) = read_agent_plist(Path::new(plist))
                .ok_or_else(|| ToolError::new(5, "Bootstrap failed: 5: Input/output error"))?;
            if w.agents.contains_key(&label) {
                return Err(ToolError::new(5, "Bootstrap failed: 5: Input/output error"));
            }
            let pid = w.pid();
            w.agents.insert(label.clone(), HostAgent { label, plist: plist.clone(), program_arguments, pid });
            Ok(Out::empty())
        }
        "bootout" => {
            let target = args.get(1).ok_or_else(|| ToolError::new(64, "Usage: launchctl bootout <service-target>"))?;
            let (_, label) = split_target(target);
            let label = match label {
                Some(l) => l,
                // `bootout gui/501 <plist>`
                None => args
                    .get(2)
                    .and_then(|p| read_agent_plist(Path::new(p)))
                    .map(|(l, _)| l)
                    .ok_or_else(|| ToolError::new(5, "Boot-out failed: 5: Input/output error"))?,
            };
            match w.agents.remove(&label) {
                Some(_) => Ok(Out::empty()),
                None => Err(ToolError::new(3, "Boot-out failed: 3: No such process")),
            }
        }
        "kickstart" => {
            let target = args
                .iter()
                .skip(1)
                .find(|a| !a.starts_with('-'))
                .ok_or_else(|| ToolError::new(64, "Usage: launchctl kickstart [-k] <service-target>"))?;
            let (_, label) = split_target(target);
            let label = label.unwrap_or_default();
            let pid = w.pid();
            match w.agents.get_mut(&label) {
                Some(a) => {
                    if args.iter().any(|x| x == "-k") {
                        a.pid = pid;
                    }
                    Ok(Out::empty())
                }
                None => Err(ToolError::new(
                    113,
                    format!("Could not find service \"{label}\" in domain for user gui: {FAKE_UID}"),
                )),
            }
        }
        "list" => {
            let mut text = String::from("PID\tStatus\tLabel\n");
            for a in w.agents.values() {
                text.push_str(&format!("{}\t0\t{}\n", a.pid, a.label));
            }
            text.push_str("-\t0\tcom.apple.Finder\n");
            Ok(Out::ok(text))
        }
        "enable" | "disable" => Ok(Out::empty()),
        other => Err(ToolError::new(64, format!("Unrecognized subcommand: {other}"))),
    }
}

/// Every process the fake Mac runs: launchd_sim and its jobs and apps per
/// booted simulator, and loaded LaunchAgents. (pid, ppid, name, bytes)
fn processes(w: &World) -> Vec<(i32, i32, String, i64)> {
    let mut out = vec![(1, 0, "launchd".to_string(), 30 * 1024 * 1024)];
    for a in w.agents.values() {
        let name =
            a.program_arguments.first().map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).unwrap_or_default();
        out.push((a.pid, 1, name, 20 * 1024 * 1024));
    }
    for map in w.sets.values() {
        for d in map.values() {
            let Some(live) = &d.live else { continue };
            out.push((live.launchd_pid, 1, "launchd_sim".into(), 25 * 1024 * 1024));
            for (label, pid) in &live.loaded {
                let job = w.jobs.iter().find(|j| &j.label == label);
                let name = job.map(|j| j.process_name()).unwrap_or_else(|| label.clone());
                out.push((*pid, live.launchd_pid, name, job.map(|j| j.footprint).unwrap_or(10 * 1024 * 1024)));
            }
            for (bundle, pid) in &live.apps {
                let exe = d.apps.get(bundle).map(|a| a.executable.clone()).unwrap_or_else(|| bundle.clone());
                out.push((*pid, live.launchd_pid, exe, 80 * 1024 * 1024));
            }
        }
    }
    out.sort();
    out
}

/// The launchd_sim command line, as `pgrep -f` matches it.
fn launchd_sim_args(set: &Path, udid: &str) -> String {
    format!("launchd_sim {}/{udid}/data/var/run/launchd_bootstrap.plist", set.display())
}

pub(crate) fn ps(shared: &Shared, _args: &[String]) -> Out {
    let w = shared.lock();
    let mut text = String::new();
    for (pid, ppid, name, _) in processes(&w) {
        text.push_str(&format!("{pid:>5} {ppid:>5} /usr/libexec/{name}\n"));
    }
    Out::ok(text)
}

pub(crate) fn pgrep(shared: &Shared, args: &[String]) -> Out {
    let w = shared.lock();
    let pattern = args.iter().rfind(|a| !a.starts_with('-')).cloned().unwrap_or_default();
    let mut found = Vec::new();
    for (set, map) in &w.sets {
        for d in map.values() {
            if let Some(live) = &d.live
                && launchd_sim_args(set, &d.udid).contains(&pattern)
            {
                found.push(live.launchd_pid);
            }
        }
    }
    if found.is_empty() {
        return Out::status(1, Vec::new(), String::new());
    }
    Out::ok(found.iter().map(|p| format!("{p}\n")).collect::<String>())
}

pub(crate) fn top(shared: &Shared, _args: &[String]) -> Out {
    let w = shared.lock();
    let mut text = String::from("Processes: fake\n\nPID    MEM\n");
    for (pid, _, _, bytes) in processes(&w) {
        text.push_str(&format!("{pid:<6} {}M\n", bytes / (1024 * 1024)));
    }
    Out::ok(text)
}

/// `footprint -f bytes --noCategories <pid>…`
pub(crate) fn footprint(shared: &Shared, args: &[String]) -> Out {
    let w = shared.lock();
    let table = processes(&w);
    let mut text = String::new();
    for a in args {
        let Ok(pid) = a.parse::<i32>() else { continue };
        if let Some((_, _, name, bytes)) = table.iter().find(|p| p.0 == pid) {
            text.push_str(&format!("{name} [{pid}]: 64-bit    Footprint: {bytes} B (16384 bytes per page)\n"));
        }
    }
    Out::ok(text)
}
