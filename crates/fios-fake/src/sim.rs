//! A scripted simctl: a device set in memory that answers `list`, `create`,
//! `clone`, `bootstatus`, `boot`, `shutdown`, `delete` and `launchctl`
//! inside a simulator the way the real tool does, behind
//! `fios_host::shell::with_spawner`. Anything else answers success with no
//! output unless a test scripts it with [`FakeSim::on`].
//!
//! ```ignore
//! let sim = FakeSim::new();
//! let udid = sim.add_device("iPhone 18 Pro", "Shutdown");
//! sim.run(async { /* engine code that calls simctl */ }).await;
//! assert!(sim.calls().iter().any(|c| c[0] == "bootstatus"));
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex};

use fios_core::FiosError;
use fios_host::shell::{BoxFuture, Cmd, ShellResult, Spawner, with_spawner};

/// The path `xcrun -f simctl` answers.
pub const SIMCTL: &str = "/Applications/Xcode.app/Contents/Developer/usr/bin/simctl";

/// The runtime every default device uses.
pub const RUNTIME: &str = "com.apple.CoreSimulator.SimRuntime.iOS-27-0";

/// The device type every default device uses.
pub const DEVICE_TYPE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro";

/// One simulator of the fake set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeDevice {
    pub udid: String,
    pub name: String,
    pub state: String,
    pub runtime: String,
    pub device_type: String,
    pub available: bool,
}

type Answer = Arc<dyn Fn(&[String]) -> (i32, String) + Send + Sync>;
type Labels = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

struct State {
    devices: Vec<FakeDevice>,
    runtimes: String,
    calls: Vec<Vec<String>>,
    failing_boots: usize,
    next: u32,
    scripted: Vec<(Vec<String>, Answer)>,
    programs: BTreeMap<String, Answer>,
    honour: Option<Labels>,
    launchctl_disabled: BTreeMap<String, BTreeSet<String>>,
}

/// A fake simctl with its own device set. Clones share the same set.
#[derive(Clone)]
pub struct FakeSim {
    state: Arc<Mutex<State>>,
}

impl Default for FakeSim {
    fn default() -> Self {
        Self::new()
    }
}

/// `simctl list runtimes -j` with one iOS 27.0 runtime offering an iPhone
/// 18 Pro and an iPhone 18 Pro Max.
pub fn default_runtimes() -> String {
    serde_json::json!({
        "runtimes": [{
            "identifier": RUNTIME,
            "name": "iOS 27.0",
            "version": "27.0",
            "platform": "iOS",
            "isAvailable": true,
            "supportedDeviceTypes": [
                {"identifier": DEVICE_TYPE, "name": "iPhone 18 Pro", "productFamily": "iPhone"},
                {"identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro-Max", "name": "iPhone 18 Pro Max", "productFamily": "iPhone"}
            ]
        }]
    })
    .to_string()
}

impl FakeSim {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                devices: Vec::new(),
                runtimes: default_runtimes(),
                calls: Vec::new(),
                failing_boots: 0,
                next: 0,
                scripted: Vec::new(),
                programs: BTreeMap::new(),
                honour: None,
                launchctl_disabled: BTreeMap::new(),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds an iPhone 18 Pro on iOS 27.0 in `state` ("Booted",
    /// "Shutdown"); returns its UDID.
    pub fn add_device(&self, name: &str, state: &str) -> String {
        self.add(FakeDevice {
            udid: String::new(),
            name: name.into(),
            state: state.into(),
            runtime: RUNTIME.into(),
            device_type: DEVICE_TYPE.into(),
            available: true,
        })
    }

    /// Adds a device; an empty `udid` gets a new one. Returns the UDID.
    pub fn add(&self, mut device: FakeDevice) -> String {
        let mut s = self.lock();
        if device.udid.is_empty() {
            device.udid = new_udid(&mut s);
        }
        let udid = device.udid.clone();
        s.devices.push(device);
        udid
    }

    /// The device with this UDID, as the fake has it now.
    pub fn device(&self, udid: &str) -> Option<FakeDevice> {
        self.lock().devices.iter().find(|d| d.udid == udid).cloned()
    }

    /// Every device.
    pub fn devices(&self) -> Vec<FakeDevice> {
        self.lock().devices.clone()
    }

    pub fn set_state(&self, udid: &str, state: &str) {
        if let Some(d) = self.lock().devices.iter_mut().find(|d| d.udid == udid) {
            d.state = state.into();
        }
    }

    /// Replaces `simctl list runtimes -j`.
    pub fn set_runtimes(&self, json: impl Into<String>) {
        self.lock().runtimes = json.into();
    }

    /// The next `n` boots fail (`bootstatus` exits 1, "Unable to boot").
    pub fn fail_boots(&self, n: usize) {
        self.lock().failing_boots = n;
    }

    /// What `launchctl print-disabled` reports inside a booted simulator,
    /// besides labels turned off with `launchctl disable`: `labels(udid)`
    /// (a test passes the disabled store's reader, as the real runtime
    /// honours it).
    pub fn honour_with(&self, labels: impl Fn(&str) -> Vec<String> + Send + Sync + 'static) {
        self.lock().honour = Some(Arc::new(labels));
    }

    /// Answers simctl calls whose arguments start with `prefix` (after
    /// `--set`) with `answer(args)`: (status, stdout when 0 else stderr).
    /// Later scripts win.
    pub fn on(&self, prefix: &[&str], answer: impl Fn(&[String]) -> (i32, String) + Send + Sync + 'static) {
        let prefix = prefix.iter().map(|s| s.to_string()).collect();
        self.lock().scripted.insert(0, (prefix, Arc::new(answer)));
    }

    /// Answers every run of `program` (any tool but simctl).
    pub fn on_program(&self, program: &str, answer: impl Fn(&[String]) -> (i32, String) + Send + Sync + 'static) {
        self.lock().programs.insert(program.into(), Arc::new(answer));
    }

    /// Every simctl call so far, `--set` removed, starting at the
    /// subcommand; other tools as program then arguments.
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.lock().calls.clone()
    }

    /// The subcommands called, in order ("create", "bootstatus", …).
    pub fn subcommands(&self) -> Vec<String> {
        self.calls().into_iter().filter_map(|c| c.first().cloned()).collect()
    }

    pub fn spawner(&self) -> Arc<dyn Spawner> {
        Arc::new(self.clone())
    }

    /// Runs `fut` with this fake answering every tool.
    pub async fn run<F: Future>(&self, fut: F) -> F::Output {
        with_spawner(self.spawner(), fut).await
    }

    fn answer(&self, cmd: &Cmd) -> (i32, String) {
        let simctl_args: Option<Vec<String>> = if cmd.program == SIMCTL {
            Some(cmd.args.clone())
        } else if cmd.program == "/usr/bin/xcrun" && cmd.args == ["-f", "simctl"] {
            return (0, format!("{SIMCTL}\n"));
        } else if cmd.program == "/usr/bin/xcrun" && cmd.args.first().map(String::as_str) == Some("simctl") {
            Some(cmd.args[1..].to_vec())
        } else {
            None
        };
        let Some(mut args) = simctl_args else {
            let mut line = vec![cmd.program.clone()];
            line.extend(cmd.args.iter().cloned());
            let answer = {
                let mut s = self.lock();
                s.calls.push(line);
                s.programs.get(&cmd.program).cloned()
            };
            return answer.map(|a| a(&cmd.args)).unwrap_or((0, String::new()));
        };
        if args.first().map(String::as_str) == Some("--set") && args.len() >= 2 {
            args.drain(..2);
        }
        let scripted = {
            let mut s = self.lock();
            s.calls.push(args.clone());
            s.scripted.iter().find(|(p, _)| args.starts_with(p)).map(|(_, a)| a.clone())
        };
        if let Some(a) = scripted {
            return a(&args);
        }
        self.builtin(&args)
    }

    fn builtin(&self, args: &[String]) -> (i32, String) {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut s = self.lock();
        match a.as_slice() {
            ["list", "devices", "-j", ..] => (0, devices_json(&s.devices)),
            ["list", "runtimes", "-j", ..] => (0, s.runtimes.clone()),
            ["create", name, device_type, runtime] => {
                let udid = new_udid(&mut s);
                s.devices.push(FakeDevice {
                    udid: udid.clone(),
                    name: name.to_string(),
                    state: "Shutdown".into(),
                    runtime: runtime.to_string(),
                    device_type: device_type.to_string(),
                    available: true,
                });
                (0, format!("{udid}\n"))
            }
            ["clone", source, name] => {
                let Some(src) = s.devices.iter().find(|d| d.udid == *source).cloned() else {
                    return (1, format!("Invalid device: {source}"));
                };
                let udid = new_udid(&mut s);
                s.devices.push(FakeDevice {
                    udid: udid.clone(),
                    name: name.to_string(),
                    state: "Shutdown".into(),
                    ..src
                });
                (0, format!("{udid}\n"))
            }
            ["bootstatus", udid, ..] | ["boot", udid, ..] => {
                if !s.devices.iter().any(|d| d.udid == *udid) {
                    return (1, format!("Invalid device: {udid}"));
                }
                if s.failing_boots > 0 {
                    s.failing_boots -= 1;
                    return (1, "Unable to boot device in current state".into());
                }
                set(&mut s, udid, "Booted");
                (0, String::new())
            }
            ["shutdown", udid] => {
                set(&mut s, udid, "Shutdown");
                (0, String::new())
            }
            ["delete", udid] => {
                s.devices.retain(|d| d.udid != *udid);
                (0, String::new())
            }
            ["spawn", udid, "launchctl", "print-disabled", ..] => {
                let mut labels: BTreeSet<String> = s.launchctl_disabled.get(*udid).cloned().unwrap_or_default();
                if let Some(h) = s.honour.clone() {
                    drop(s);
                    labels.extend(h(udid));
                }
                let mut out = String::from("disabled services = {\n");
                for l in labels {
                    out.push_str(&format!("\t\"{l}\" => disabled\n"));
                }
                out.push_str("}\n");
                (0, out)
            }
            ["spawn", udid, "launchctl", "disable", target] => {
                let label = target.strip_prefix("system/").unwrap_or(target).to_string();
                s.launchctl_disabled.entry(udid.to_string()).or_default().insert(label);
                (0, String::new())
            }
            _ => (0, String::new()),
        }
    }
}

fn set(s: &mut State, udid: &str, state: &str) {
    if let Some(d) = s.devices.iter_mut().find(|d| d.udid == udid) {
        d.state = state.into();
    }
}

fn new_udid(s: &mut State) -> String {
    s.next += 1;
    format!("FA4E0000-0000-4000-8000-{:012X}", s.next)
}

fn devices_json(devices: &[FakeDevice]) -> String {
    let mut by_runtime: BTreeMap<&str, Vec<serde_json::Value>> = BTreeMap::new();
    for d in devices {
        by_runtime.entry(&d.runtime).or_default().push(serde_json::json!({
            "udid": d.udid,
            "name": d.name,
            "state": d.state,
            "isAvailable": d.available,
            "deviceTypeIdentifier": d.device_type,
        }));
    }
    serde_json::json!({ "devices": by_runtime }).to_string()
}

impl Spawner for FakeSim {
    fn spawn(&self, cmd: Cmd) -> BoxFuture<'_, Result<ShellResult, FiosError>> {
        let (status, text) = self.answer(&cmd);
        let result = if status == 0 {
            ShellResult { status, stdout: text.into_bytes(), ..Default::default() }
        } else {
            ShellResult { status, stderr: text, ..Default::default() }
        };
        Box::pin(async move { Ok(result) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_boots_and_lists() {
        let sim = FakeSim::new();
        let run = |args: &[&str]| {
            let sim = sim.clone();
            let cmd = Cmd::new(SIMCTL).args(args.iter().copied());
            async move { sim.spawn(cmd).await.unwrap() }
        };
        let udid = run(&["create", "a", DEVICE_TYPE, RUNTIME]).await.text().trim().to_string();
        assert_eq!(sim.device(&udid).unwrap().state, "Shutdown");
        run(&["--set", "/s", "bootstatus", &udid, "-b"]).await;
        assert_eq!(sim.device(&udid).unwrap().state, "Booted");
        let list = run(&["list", "devices", "-j"]).await.text();
        assert!(list.contains(&udid) && list.contains("Booted"), "{list}");
        sim.fail_boots(1);
        run(&["shutdown", &udid]).await;
        assert_eq!(run(&["bootstatus", &udid, "-b"]).await.status, 1);
        assert_eq!(run(&["bootstatus", &udid, "-b"]).await.status, 0);
        sim.on(&["install"], |_| (2, "no".into()));
        assert_eq!(run(&["install", &udid, "/x.app"]).await.status, 2);
        assert_eq!(sim.subcommands()[0], "create");
    }
}
