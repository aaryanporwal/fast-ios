//! What the fake Mac has installed: runtimes, device types, and the launchd
//! jobs inside each runtime.
//!
//! The job list mixes services fast-ios never turns off (SpringBoard,
//! backboardd, …) with ones it does (assetsd, contactsd, apsd, …), each with
//! the Mach services it vends, so heal's Mach-service → label mapping can be
//! exercised against plists on disk exactly as on a Mac.

/// A launchd job inside the simulator runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSpec {
    pub label: String,
    /// Mach services from the job plist's `MachServices`.
    pub mach_services: Vec<String>,
    /// LaunchAgents (true) or LaunchDaemons (false) folder.
    pub agent: bool,
    /// Loaded at boot. On-demand jobs are loaded only by `bootstrap`.
    pub at_boot: bool,
    /// phys_footprint while running, in bytes.
    pub footprint: i64,
}

impl JobSpec {
    pub fn new(label: &str, mach: &[&str], footprint_mb: i64) -> Self {
        Self {
            label: label.into(),
            mach_services: mach.iter().map(|s| s.to_string()).collect(),
            agent: false,
            at_boot: true,
            footprint: footprint_mb * 1024 * 1024,
        }
    }

    pub fn agent(mut self) -> Self {
        self.agent = true;
        self
    }

    pub fn on_demand(mut self) -> Self {
        self.at_boot = false;
        self
    }

    /// The process name `ps` shows: the label's last component.
    pub fn process_name(&self) -> String {
        self.label.rsplit('.').next().unwrap_or(&self.label).to_string()
    }
}

/// The jobs every fake runtime ships.
pub fn default_jobs() -> Vec<JobSpec> {
    vec![
        // Never turned off.
        JobSpec::new("com.apple.SpringBoard", &["com.apple.springboard.services"], 180).agent(),
        JobSpec::new("com.apple.backboardd", &["com.apple.backboard.hid.services"], 90),
        JobSpec::new("com.apple.runningboardd", &["com.apple.runningboard"], 25),
        JobSpec::new("com.apple.lsd", &["com.apple.lsd.mapdb"], 30),
        JobSpec::new("com.apple.installd", &["com.apple.mobile.installd"], 20),
        JobSpec::new("com.apple.containermanagerd", &["com.apple.containermanagerd"], 15),
        JobSpec::new("com.apple.tccd", &["com.apple.tccd"], 12).agent(),
        JobSpec::new("com.apple.securityd", &["com.apple.securityd"], 18),
        JobSpec::new("com.apple.trustd", &["com.apple.trustd"], 16),
        JobSpec::new("com.apple.locationd", &["com.apple.locationd.registration"], 22),
        JobSpec::new("com.apple.mediaserverd", &["com.apple.mediaserverd"], 40),
        JobSpec::new("com.apple.dasd", &["com.apple.duetactivityscheduler"], 14),
        JobSpec::new("com.apple.sharingd", &["com.apple.sharingd"], 20).agent(),
        // Turned off in a light simulator unless an app needs them.
        JobSpec::new("com.apple.assetsd", &["com.apple.photos.service", "com.apple.assetsd.library"], 120),
        JobSpec::new("com.apple.assetsd.nebulad", &["com.apple.assetsd.nebulad"], 35),
        JobSpec::new("com.apple.contactsd", &["com.apple.contactsd", "com.apple.contactsd.persistence"], 45),
        JobSpec::new("com.apple.apsd", &["com.apple.apsd"], 30),
        JobSpec::new("com.apple.swcd", &["com.apple.swc"], 18).agent(),
        JobSpec::new("com.apple.searchd", &["com.apple.searchd"], 60).agent(),
        JobSpec::new("com.apple.corespeechd", &["com.apple.corespeech.xpc"], 55).agent(),
        JobSpec::new("com.apple.photoanalysisd", &["com.apple.photoanalysisd"], 150).agent(),
        JobSpec::new("com.apple.mediaanalysisd", &["com.apple.mediaanalysisd"], 140),
        JobSpec::new("com.apple.suggestd", &["com.apple.suggestd.contacts"], 70).agent(),
        JobSpec::new("com.apple.healthd", &["com.apple.healthd.server"], 65),
        JobSpec::new("com.apple.homed", &["com.apple.homed.xpc"], 50).agent(),
        JobSpec::new("com.apple.calaccessd", &["com.apple.calaccessd"], 28).agent(),
        JobSpec::new("com.apple.remindd", &["com.apple.remindd"], 32).agent(),
        JobSpec::new("com.apple.cloudd", &["com.apple.cloudd"], 40).agent(),
        JobSpec::new("com.apple.bird", &["com.apple.bird"], 26).agent(),
        JobSpec::new("com.apple.itunesstored", &["com.apple.itunesstored.xpc"], 45).agent(),
        JobSpec::new("com.apple.storekitd", &["com.apple.storekitd"], 24).agent(),
        JobSpec::new("com.apple.amsaccountsd", &["com.apple.amsaccountsd"], 20).agent(),
        JobSpec::new("com.apple.passd", &["com.apple.passd.library"], 30),
        JobSpec::new("com.apple.siriknowledged", &["com.apple.siriknowledged"], 38).agent(),
        JobSpec::new("com.apple.parsecd", &["com.apple.parsec-fbf"], 34).agent(),
        JobSpec::new("com.apple.weatherd", &["com.apple.weatherd"], 22).agent().on_demand(),
        JobSpec::new("com.apple.tipsd", &["com.apple.tipsd"], 18).agent().on_demand(),
        JobSpec::new("com.apple.findmydeviced", &["com.apple.findmydeviced"], 25),
    ]
}

/// The labels of [`default_jobs`] fast-ios never turns off.
pub const PROTECTED: &[&str] = &[
    "com.apple.SpringBoard",
    "com.apple.backboardd",
    "com.apple.runningboardd",
    "com.apple.lsd",
    "com.apple.installd",
    "com.apple.containermanagerd",
    "com.apple.tccd",
    "com.apple.securityd",
    "com.apple.trustd",
    "com.apple.locationd",
    "com.apple.mediaserverd",
    "com.apple.dasd",
    "com.apple.sharingd",
];

/// Labels of [`default_jobs`] a light simulator turns off.
pub fn slimmable_labels() -> Vec<String> {
    default_jobs().into_iter().map(|j| j.label).filter(|l| !PROTECTED.contains(&l.as_str())).collect()
}

/// An installed simulator runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSpec {
    /// "com.apple.CoreSimulator.SimRuntime.iOS-27-0"
    pub identifier: String,
    /// "iOS 27.0"
    pub name: String,
    pub platform: String,
    pub version: String,
    pub build: String,
    pub available: bool,
    /// Device type identifiers it runs.
    pub device_types: Vec<String>,
}

/// A simulator hardware model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceTypeSpec {
    /// "com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro"
    pub identifier: String,
    /// "iPhone 18 Pro"
    pub name: String,
    /// "iPhone", "iPad"
    pub family: String,
}

fn device_type(id: &str, name: &str, family: &str) -> DeviceTypeSpec {
    DeviceTypeSpec {
        identifier: format!("com.apple.CoreSimulator.SimDeviceType.{id}"),
        name: name.into(),
        family: family.into(),
    }
}

pub fn default_device_types() -> Vec<DeviceTypeSpec> {
    vec![
        device_type("iPhone-18-Pro", "iPhone 18 Pro", "iPhone"),
        device_type("iPhone-18-Pro-Max", "iPhone 18 Pro Max", "iPhone"),
        device_type("iPhone-18", "iPhone 18", "iPhone"),
        device_type("iPhone-17-Pro", "iPhone 17 Pro", "iPhone"),
        device_type("iPad-Air-11-inch-M4", "iPad Air 11-inch (M4)", "iPad"),
    ]
}

pub fn default_runtimes() -> Vec<RuntimeSpec> {
    let types = default_device_types();
    let all: Vec<String> = types.iter().map(|t| t.identifier.clone()).collect();
    let older: Vec<String> = types.iter().filter(|t| !t.name.contains("18")).map(|t| t.identifier.clone()).collect();
    vec![
        RuntimeSpec {
            identifier: "com.apple.CoreSimulator.SimRuntime.iOS-27-0".into(),
            name: "iOS 27.0".into(),
            platform: "iOS".into(),
            version: "27.0".into(),
            build: "24A5355".into(),
            available: true,
            device_types: all,
        },
        RuntimeSpec {
            identifier: "com.apple.CoreSimulator.SimRuntime.iOS-26-2".into(),
            name: "iOS 26.2".into(),
            platform: "iOS".into(),
            version: "26.2".into(),
            build: "23C54".into(),
            available: true,
            device_types: older,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_unique_and_protected_ones_exist() {
        let jobs = default_jobs();
        let mut labels: Vec<&str> = jobs.iter().map(|j| j.label.as_str()).collect();
        labels.sort();
        let n = labels.len();
        labels.dedup();
        assert_eq!(labels.len(), n);
        for p in PROTECTED {
            assert!(labels.contains(p), "{p}");
        }
        assert!(slimmable_labels().contains(&"com.apple.assetsd".to_string()));
    }
}
