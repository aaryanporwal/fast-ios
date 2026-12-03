//! The fake Mac's state: device sets, simulators, launchd inside each
//! booted simulator, the host's LaunchAgents, and the files CoreSimulator
//! and launchd_sim keep on disk.
//!
//! Files are real, under a temporary root, so code that reads them (the
//! device-set watcher, `disabled.plist` readers, the job-plist service map)
//! sees what it would see on a Mac:
//!
//! ```text
//! <root>/home/Library/Developer/CoreSimulator/Devices/<UDID>/device.plist
//! <root>/home/Library/Developer/XCTestDevices/<UDID>/device.plist
//! <root>/private/var/tmp/com.apple.CoreSimulator.SimDevice.<UDID>/disabled.plist
//! <root>/runtimes/<runtime>/RuntimeRoot/System/Library/Launch{Daemons,Agents}/<label>.plist
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fios_core::Date;
use fios_host::clock::Clock;
use rand::RngExt;
use rand_pcg::Pcg64;
use serde::Serialize;

use crate::catalog::{DeviceTypeSpec, JobSpec, RuntimeSpec};
use crate::faults::{RandomFaults, Trigger};
use crate::spawner::Call;
use crate::timings::Timings;

/// A failed tool run: exit status and stderr, as the real tool reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    pub status: i32,
    pub stderr: String,
}

impl ToolError {
    pub fn new(status: i32, stderr: impl Into<String>) -> Self {
        let mut stderr = stderr.into();
        if !stderr.ends_with('\n') {
            stderr.push('\n');
        }
        Self { status, stderr }
    }

    /// simctl's "Invalid device" (exit 164).
    pub fn invalid_device(selector: &str) -> Self {
        Self::new(164, format!("Invalid device: {selector}"))
    }

    /// simctl refusing an action in the device's state (exit 149).
    pub fn bad_state(action: &str, state: &str) -> Self {
        Self::new(
            149,
            format!(
                "An error was encountered processing the command (domain=com.apple.CoreSimulator.SimError, code=405):\nUnable to {action} device in current state: {state}"
            ),
        )
    }
}

pub type ToolResult<T> = Result<T, ToolError>;

/// "Booted" or "Shutdown", as simctl prints them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum DeviceState {
    Shutdown,
    Booted,
}

impl DeviceState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Shutdown => "Shutdown",
            Self::Booted => "Booted",
        }
    }

    /// The `state` number in device.plist.
    pub fn plist_number(&self) -> i64 {
        match self {
            Self::Shutdown => 1,
            Self::Booted => 3,
        }
    }
}

/// An app installed in a simulator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct App {
    pub bundle_id: String,
    pub executable: String,
    pub name: String,
    /// The .app it was installed from.
    pub source: String,
}

/// launchd_sim and its jobs, while a simulator runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub launchd_pid: i32,
    /// launchd_sim's in-memory copy of disabled.plist. It writes the whole
    /// map back on every enable or disable.
    pub overrides: BTreeMap<String, bool>,
    /// Loaded jobs: label -> pid.
    pub loaded: BTreeMap<String, i32>,
    /// Running apps: bundle id -> pid.
    pub apps: BTreeMap<String, i32>,
    /// When `bootstatus` reports the boot finished.
    pub ready_at: tokio::time::Instant,
}

/// One simulator.
#[derive(Debug, Clone)]
pub struct Device {
    pub udid: String,
    pub name: String,
    pub device_type: String,
    pub runtime: String,
    pub state: DeviceState,
    pub available: bool,
    pub last_booted_at: Option<Date>,
    pub live: Option<Live>,
    pub apps: BTreeMap<String, App>,
    /// service -> bundle id ("*" for every app) -> granted.
    pub privacy: BTreeMap<String, BTreeMap<String, bool>>,
    /// Lines `log stream` prints next.
    pub log_lines: Vec<String>,
}

impl Device {
    pub fn is_booted(&self) -> bool {
        self.state == DeviceState::Booted
    }
}

/// A LaunchAgent the host's launchd has loaded (`gui/<uid>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostAgent {
    pub label: String,
    pub plist: String,
    pub program_arguments: Vec<String>,
    pub pid: i32,
}

/// Where the fake keeps its files.
#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
    pub home: PathBuf,
    pub default_set: PathBuf,
    pub xctest_set: PathBuf,
    pub var_tmp: PathBuf,
    pub runtimes: PathBuf,
}

impl Paths {
    pub fn new(root: &Path) -> Self {
        let home = root.join("home");
        Self {
            root: root.to_path_buf(),
            default_set: home.join("Library/Developer/CoreSimulator/Devices"),
            xctest_set: home.join("Library/Developer/XCTestDevices"),
            var_tmp: root.join("private/var/tmp"),
            runtimes: root.join("runtimes"),
            home,
        }
    }

    /// `/private/var/tmp/com.apple.CoreSimulator.SimDevice.<UDID>/disabled.plist`
    pub fn disabled_plist(&self, udid: &str) -> PathBuf {
        self.var_tmp.join(format!("com.apple.CoreSimulator.SimDevice.{udid}")).join("disabled.plist")
    }

    pub fn runtime_root(&self, runtime: &str) -> PathBuf {
        let tail = runtime.rsplit('.').next().unwrap_or(runtime);
        self.runtimes.join(format!("{tail}.simruntime")).join("Contents/Resources/RuntimeRoot")
    }

    pub fn runtime_bundle(&self, runtime: &str) -> PathBuf {
        let tail = runtime.rsplit('.').next().unwrap_or(runtime);
        self.runtimes.join(format!("{tail}.simruntime"))
    }

    pub fn job_plist(&self, runtime: &str, job: &JobSpec) -> PathBuf {
        let folder = if job.agent { "LaunchAgents" } else { "LaunchDaemons" };
        self.runtime_root(runtime).join("System/Library").join(folder).join(format!("{}.plist", job.label))
    }
}

/// The whole fake Mac.
pub struct World {
    pub rng: Pcg64,
    pub next_pid: i32,
    pub paths: Paths,
    pub runtimes: Vec<RuntimeSpec>,
    pub device_types: Vec<DeviceTypeSpec>,
    pub jobs: Vec<JobSpec>,
    /// Device set folder -> UDID -> device.
    pub sets: BTreeMap<PathBuf, BTreeMap<String, Device>>,
    pub agents: BTreeMap<String, HostAgent>,
    pub calls: Vec<Call>,
    pub triggers: Vec<Trigger>,
    pub timings: Timings,
    pub random: RandomFaults,
    pub clock: Arc<dyn Clock>,
    /// Boots still to fail, per UDID ("*" for any device).
    pub boot_failures: BTreeMap<String, u32>,
    /// Boots still to hang in bootstatus, per UDID ("*" for any device).
    pub boot_hangs: BTreeMap<String, u32>,
    pub next_call: u64,
}

impl World {
    pub fn now(&self) -> Date {
        self.clock.now()
    }

    pub fn pid(&mut self) -> i32 {
        self.next_pid += 1;
        self.next_pid
    }

    /// A UUID drawn from the seeded generator, upper-case like simctl's.
    pub fn uuid(&mut self) -> String {
        let a: u32 = self.rng.random();
        let b: u16 = self.rng.random();
        let c: u16 = (self.rng.random::<u16>() & 0x0fff) | 0x4000;
        let d: u16 = (self.rng.random::<u16>() & 0x3fff) | 0x8000;
        let e: u64 = self.rng.random::<u64>() & 0xffff_ffff_ffff;
        format!("{a:08X}-{b:04X}-{c:04X}-{d:04X}-{e:012X}")
    }

    // MARK: lookups

    pub fn set_path(&self, set: Option<&Path>) -> PathBuf {
        set.map(Path::to_path_buf).unwrap_or_else(|| self.paths.default_set.clone())
    }

    /// The set folder, created in the model when the folder exists on disk
    /// (simctl refuses a missing folder).
    pub fn open_set(&mut self, set: Option<&Path>) -> ToolResult<PathBuf> {
        let path = self.set_path(set);
        if !self.sets.contains_key(&path) {
            if !path.is_dir() {
                return Err(ToolError::new(2, format!("Provided set path does not exist: {}", path.display())));
            }
            self.sets.insert(path.clone(), BTreeMap::new());
        }
        Ok(path)
    }

    pub fn devices(&self, set: &Path) -> impl Iterator<Item = &Device> {
        self.sets.get(set).into_iter().flat_map(|m| m.values())
    }

    /// A UDID (any case) or "booted".
    pub fn resolve(&self, set: &Path, selector: &str) -> ToolResult<String> {
        let devices = self.sets.get(set);
        if selector.eq_ignore_ascii_case("booted") {
            return devices
                .and_then(|m| m.values().find(|d| d.is_booted()))
                .map(|d| d.udid.clone())
                .ok_or_else(|| ToolError::new(149, "No devices are booted."));
        }
        devices
            .and_then(|m| m.values().find(|d| d.udid.eq_ignore_ascii_case(selector)))
            .map(|d| d.udid.clone())
            .ok_or_else(|| ToolError::invalid_device(selector))
    }

    pub fn device(&self, set: &Path, udid: &str) -> Option<&Device> {
        self.sets.get(set).and_then(|m| m.get(udid))
    }

    pub fn device_mut(&mut self, set: &Path, udid: &str) -> ToolResult<&mut Device> {
        self.sets.get_mut(set).and_then(|m| m.get_mut(udid)).ok_or_else(|| ToolError::invalid_device(udid))
    }

    /// The set a UDID lives in, searching every set.
    pub fn find(&self, udid: &str) -> Option<PathBuf> {
        self.sets.iter().find(|(_, m)| m.keys().any(|u| u.eq_ignore_ascii_case(udid))).map(|(p, _)| p.clone())
    }

    pub fn runtime(&self, selector: &str) -> Option<&RuntimeSpec> {
        self.runtimes.iter().find(|r| {
            r.identifier == selector
                || r.name == selector
                || r.version == selector
                || r.name.replace(' ', "-") == selector
        })
    }

    pub fn device_type(&self, selector: &str) -> Option<&DeviceTypeSpec> {
        self.device_types.iter().find(|t| t.identifier == selector || t.name == selector)
    }

    // MARK: lifecycle

    pub fn create(
        &mut self,
        set: Option<&Path>,
        name: &str,
        device_type: &str,
        runtime: Option<&str>,
    ) -> ToolResult<String> {
        let set = self.open_set(set)?;
        let ty = self
            .device_type(device_type)
            .cloned()
            .ok_or_else(|| ToolError::new(162, format!("Invalid device type: {device_type}")))?;
        let rt = match runtime {
            Some(r) => self.runtime(r).cloned().ok_or_else(|| ToolError::new(162, format!("Invalid runtime: {r}")))?,
            None => self
                .runtimes
                .iter()
                .filter(|r| r.available && r.device_types.contains(&ty.identifier))
                .max_by(|a, b| a.version.cmp(&b.version))
                .cloned()
                .ok_or_else(|| ToolError::new(162, format!("No runtime supports {}", ty.name)))?,
        };
        if !rt.device_types.contains(&ty.identifier) {
            return Err(ToolError::new(
                162,
                format!(
                    "Incompatible device: {} cannot run {} (domain=com.apple.CoreSimulator.SimError, code=403)",
                    ty.name, rt.name
                ),
            ));
        }
        let udid = self.uuid();
        let device = Device {
            udid: udid.clone(),
            name: name.to_string(),
            device_type: ty.identifier.clone(),
            runtime: rt.identifier.clone(),
            state: DeviceState::Shutdown,
            available: rt.available,
            last_booted_at: None,
            live: None,
            apps: BTreeMap::new(),
            privacy: BTreeMap::new(),
            log_lines: Vec::new(),
        };
        write_device_folder(&set, &device);
        self.sets.entry(set).or_default().insert(udid.clone(), device);
        Ok(udid)
    }

    pub fn clone_device(
        &mut self,
        set: Option<&Path>,
        source: &str,
        name: &str,
        dest: Option<&Path>,
    ) -> ToolResult<String> {
        let set = self.open_set(set)?;
        let udid = self.resolve(&set, source)?;
        let src = self.device(&set, &udid).cloned().ok_or_else(|| ToolError::invalid_device(source))?;
        if src.is_booted() {
            return Err(ToolError::bad_state("clone", "Booted"));
        }
        let dest = match dest {
            Some(d) => self.open_set(Some(d))?,
            None => set,
        };
        let new = self.uuid();
        // Overrides are keyed by UDID, so a clone starts without them.
        let device = Device {
            udid: new.clone(),
            name: name.to_string(),
            live: None,
            state: DeviceState::Shutdown,
            last_booted_at: None,
            log_lines: Vec::new(),
            ..src
        };
        write_device_folder(&dest, &device);
        self.sets.entry(dest).or_default().insert(new.clone(), device);
        Ok(new)
    }

    pub fn boot(&mut self, set: &Path, udid: &str) -> ToolResult<()> {
        let device = self.device(set, udid).ok_or_else(|| ToolError::invalid_device(udid))?;
        if device.is_booted() {
            return Err(ToolError::bad_state("boot", "Booted"));
        }
        if !device.available {
            return Err(ToolError::new(
                149,
                format!("Unable to boot device because the runtime is unavailable: {}", device.runtime),
            ));
        }
        if take_one(&mut self.boot_failures, udid) {
            return Err(ToolError::new(
                149,
                "An error was encountered processing the command (domain=com.apple.CoreSimulator.SimError, code=405):\nUnable to boot the Simulator.\nlaunchd failed to respond.",
            ));
        }
        let chance = self.random.boot_failure.min(1.0);
        if chance > 0.0 && self.rng.random_bool(chance) {
            return Err(ToolError::new(
                149,
                "An error was encountered processing the command (domain=com.apple.CoreSimulator.SimError, code=405):\nUnable to boot the Simulator.\nlaunchd failed to respond.",
            ));
        }
        let overrides = read_overrides(&self.paths.disabled_plist(udid));
        let jobs: Vec<JobSpec> = self.jobs.clone();
        let launchd_pid = self.pid();
        let mut loaded = BTreeMap::new();
        for job in jobs.iter().filter(|j| j.at_boot && overrides.get(&j.label) != Some(&true)) {
            loaded.insert(job.label.clone(), self.pid());
        }
        let ready_at = tokio::time::Instant::now() + self.timings.boot;
        let now = self.now();
        let device = self.device_mut(set, udid)?;
        device.state = DeviceState::Booted;
        device.last_booted_at = Some(now);
        device.live = Some(Live { launchd_pid, overrides, loaded, apps: BTreeMap::new(), ready_at });
        let snapshot = device.clone();
        write_device_plist(set, &snapshot);
        Ok(())
    }

    pub fn shutdown(&mut self, set: &Path, udid: &str) -> ToolResult<()> {
        let device = self.device_mut(set, udid)?;
        if !device.is_booted() {
            return Err(ToolError::bad_state("shutdown", "Shutdown"));
        }
        device.state = DeviceState::Shutdown;
        device.live = None;
        let snapshot = device.clone();
        write_device_plist(set, &snapshot);
        Ok(())
    }

    pub fn delete(&mut self, set: &Path, udid: &str) -> ToolResult<()> {
        let removed =
            self.sets.get_mut(set).and_then(|m| m.remove(udid)).ok_or_else(|| ToolError::invalid_device(udid))?;
        let _ = std::fs::remove_dir_all(set.join(&removed.udid));
        Ok(())
    }

    pub fn erase(&mut self, set: &Path, udid: &str) -> ToolResult<()> {
        let device = self.device_mut(set, udid)?;
        if device.is_booted() {
            return Err(ToolError::bad_state("erase", "Booted"));
        }
        device.apps.clear();
        device.privacy.clear();
        Ok(())
    }

    /// Deletes every disabled.plist: what macOS does to /private/var/tmp
    /// when the Mac restarts. Running simulators keep their in-memory copy.
    pub fn wipe_var_tmp(&mut self) {
        if let Ok(entries) = std::fs::read_dir(&self.paths.var_tmp) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().starts_with("com.apple.CoreSimulator.SimDevice.") {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    /// A Mac restart: every simulator stops and /private/var/tmp is emptied.
    pub fn reboot_mac(&mut self) {
        let sets: Vec<PathBuf> = self.sets.keys().cloned().collect();
        for set in sets {
            let udids: Vec<String> = self.devices(&set).filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
            for u in udids {
                let _ = self.shutdown(&set, &u);
            }
        }
        self.agents.clear();
        self.wipe_var_tmp();
    }

    // MARK: launchd inside a simulator

    pub fn live_mut(&mut self, set: &Path, udid: &str) -> ToolResult<&mut Live> {
        let device = self.device_mut(set, udid)?;
        let state = device.state.as_str();
        device.live.as_mut().ok_or_else(|| {
            ToolError::new(
                149,
                format!(
                    "An error was encountered processing the command (domain=com.apple.CoreSimulator.SimError, code=405):\nUnable to lookup in current state: {state}"
                ),
            )
        })
    }

    /// `launchctl disable|enable system/<label>`: launchd_sim updates its
    /// copy and writes the whole map to disabled.plist.
    pub fn set_override(&mut self, set: &Path, udid: &str, label: &str, disabled: bool) -> ToolResult<()> {
        let path = self.paths.disabled_plist(udid);
        let live = self.live_mut(set, udid)?;
        live.overrides.insert(label.to_string(), disabled);
        let map = live.overrides.clone();
        write_overrides(&path, &map);
        Ok(())
    }

    pub fn job_for_plist(&self, runtime: &str, plist: &str) -> Option<JobSpec> {
        self.jobs.iter().find(|j| self.paths.job_plist(runtime, j).to_string_lossy() == plist).cloned().or_else(|| {
            let label = read_plist_label(Path::new(plist))?;
            self.jobs.iter().find(|j| j.label == label).cloned()
        })
    }

    // MARK: snapshots

    pub fn snapshot(&self) -> WorldSnapshot {
        let mut devices = Vec::new();
        let root = self.paths.root.to_string_lossy().into_owned();
        for (set, map) in &self.sets {
            for d in map.values() {
                let mut info = DeviceInfo::of(set, d, &self.paths);
                // Relative to the fake's root, so snapshots of two runs compare.
                info.device_set = info.device_set.replace(&root, "<root>");
                devices.push(info);
            }
        }
        devices.sort_by(|a, b| a.udid.cmp(&b.udid));
        let mut var_tmp = BTreeMap::new();
        if let Ok(entries) = std::fs::read_dir(&self.paths.var_tmp) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if let Some(udid) = name.strip_prefix("com.apple.CoreSimulator.SimDevice.") {
                    let map = read_overrides(&e.path().join("disabled.plist"));
                    if !map.is_empty() {
                        var_tmp.insert(udid.to_string(), map);
                    }
                }
            }
        }
        WorldSnapshot { devices, var_tmp, agents: self.agents.keys().cloned().collect() }
    }
}

fn take_one(map: &mut BTreeMap<String, u32>, udid: &str) -> bool {
    for key in [udid, "*"] {
        if let Some(n) = map.get_mut(key)
            && *n > 0
        {
            *n -= 1;
            if *n == 0 {
                map.remove(key);
            }
            return true;
        }
    }
    false
}

/// Takes one pending entry for `udid` (or "*") from a fault map.
pub fn take_pending(map: &mut BTreeMap<String, u32>, udid: &str) -> bool {
    take_one(map, udid)
}

/// One simulator as a test sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub udid: String,
    pub name: String,
    pub state: String,
    pub runtime: String,
    pub device_type: String,
    pub device_set: String,
    pub available: bool,
    pub apps: Vec<String>,
    /// Labels launchd_sim has disabled, while it runs.
    pub live_disabled: Option<BTreeSet<String>>,
    /// Labels loaded, while it runs.
    pub loaded: Option<BTreeSet<String>>,
}

impl DeviceInfo {
    fn of(set: &Path, d: &Device, _paths: &Paths) -> Self {
        Self {
            udid: d.udid.clone(),
            name: d.name.clone(),
            state: d.state.as_str().into(),
            runtime: d.runtime.clone(),
            device_type: d.device_type.clone(),
            device_set: set.to_string_lossy().into_owned(),
            available: d.available,
            apps: d.apps.keys().cloned().collect(),
            live_disabled: d
                .live
                .as_ref()
                .map(|l| l.overrides.iter().filter(|(_, v)| **v).map(|(k, _)| k.clone()).collect()),
            loaded: d.live.as_ref().map(|l| l.loaded.keys().cloned().collect()),
        }
    }

    pub fn is_booted(&self) -> bool {
        self.state == "Booted"
    }
}

/// Everything observable about the fake Mac, for assertions and digests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldSnapshot {
    pub devices: Vec<DeviceInfo>,
    /// UDID -> disabled.plist entries on disk.
    pub var_tmp: BTreeMap<String, BTreeMap<String, bool>>,
    /// Loaded host LaunchAgents.
    pub agents: Vec<String>,
}

// MARK: files

/// Reads a flat label -> bool dict; empty when missing or unreadable.
pub fn read_overrides(path: &Path) -> BTreeMap<String, bool> {
    let Ok(value) = plist::Value::from_file(path) else { return BTreeMap::new() };
    let Some(dict) = value.as_dictionary() else { return BTreeMap::new() };
    dict.iter().filter_map(|(k, v)| v.as_boolean().map(|b| (k.clone(), b))).collect()
}

/// Writes the dict atomically (temp file, then rename), as launchd_sim and
/// fast-ios both do.
pub fn write_overrides(path: &Path, map: &BTreeMap<String, bool>) {
    let mut dict = plist::Dictionary::new();
    for (k, v) in map {
        dict.insert(k.clone(), plist::Value::Boolean(*v));
    }
    write_plist_atomic(path, &plist::Value::Dictionary(dict));
}

fn write_plist_atomic(path: &Path, value: &plist::Value) {
    let Some(dir) = path.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(tmp) = tempfile::NamedTempFile::new_in(dir) else { return };
    if value.to_writer_xml(tmp.as_file()).is_ok() {
        let _ = tmp.persist(path);
    }
}

fn device_plist_value(d: &Device) -> plist::Value {
    let mut dict = plist::Dictionary::new();
    dict.insert("UDID".into(), d.udid.clone().into());
    dict.insert("name".into(), d.name.clone().into());
    dict.insert("runtime".into(), d.runtime.clone().into());
    dict.insert("deviceType".into(), d.device_type.clone().into());
    dict.insert("state".into(), plist::Value::Integer(d.state.plist_number().into()));
    dict.insert("isDeleted".into(), false.into());
    plist::Value::Dictionary(dict)
}

fn write_device_folder(set: &Path, d: &Device) {
    let folder = set.join(&d.udid);
    let _ = std::fs::create_dir_all(folder.join("data/Library"));
    write_plist_atomic(&folder.join("device.plist"), &device_plist_value(d));
}

fn write_device_plist(set: &Path, d: &Device) {
    let folder = set.join(&d.udid);
    if folder.is_dir() {
        write_plist_atomic(&folder.join("device.plist"), &device_plist_value(d));
    }
}

fn read_plist_label(path: &Path) -> Option<String> {
    let v = plist::Value::from_file(path).ok()?;
    v.as_dictionary()?.get("Label")?.as_string().map(str::to_string)
}

/// Writes every runtime's job plists (`Label`, `MachServices`) under its
/// RuntimeRoot, so code that maps Mach services to labels from the
/// runtime's own plists works against the fake.
pub fn write_runtime_roots(paths: &Paths, runtimes: &[RuntimeSpec], jobs: &[JobSpec]) {
    for rt in runtimes {
        for job in jobs {
            let mut dict = plist::Dictionary::new();
            dict.insert("Label".into(), job.label.clone().into());
            let mut mach = plist::Dictionary::new();
            for m in &job.mach_services {
                mach.insert(m.clone(), true.into());
            }
            dict.insert("MachServices".into(), plist::Value::Dictionary(mach));
            dict.insert(
                "ProgramArguments".into(),
                plist::Value::Array(vec![format!("/usr/libexec/{}", job.process_name()).into()]),
            );
            write_plist_atomic(&paths.job_plist(&rt.identifier, job), &plist::Value::Dictionary(dict));
        }
    }
}
