//! The bar's view model: plain data, as the daemon pushes it.
//!
//! These structs mirror what the Swift `BarModel` showed. The daemon (or a
//! fixture) computes everything that needs the Mac: memory, light state,
//! savings, the service catalog's groups. The bar only formats and lays out.
//! Protocol messages and engine data convert into these types in
//! `source::rows`, `source::daemon` and `source::direct`.

use std::path::PathBuf;

use fios_core::Date;

use crate::bytes;

/// What the list area shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LoadState {
    /// Nothing read yet: placeholders.
    #[default]
    Loading,
    /// The list below is current.
    Loaded,
    /// The simulator list could not be read; the text is the tool's error.
    Failed(String),
    /// The daemon cannot be reached; the text says why.
    Unavailable(String),
}

/// Light or full, from the simulator's real state. A running simulator keeps
/// the services it started with until it restarts, so the switch and the
/// buttons can change what it becomes without changing what it is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LightStatus {
    /// Optional services are off.
    Light,
    /// Every service runs.
    Full,
    /// Running light, but it comes back full at its next start (the switch
    /// was turned off while it ran).
    LightUntilRestart,
    /// Running full, but it starts light next time (the switch was turned on
    /// while it ran).
    FullUntilRestart,
}

impl LightStatus {
    /// What it uses now: the state the memory figure belongs to.
    pub fn is_light_now(self) -> bool {
        matches!(self, LightStatus::Light | LightStatus::LightUntilRestart)
    }
}

/// simctl's device state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SimState {
    /// Running.
    Booted,
    /// Starting.
    Booting,
    /// Stopped.
    Shutdown,
    /// Stopping.
    ShuttingDown,
}

impl SimState {
    /// simctl's text: "Booted", "Shutdown", "Booting", "Shutting Down".
    pub fn from_simctl(text: &str) -> Self {
        match text {
            "Booted" => SimState::Booted,
            "Booting" => SimState::Booting,
            "Shutting Down" => SimState::ShuttingDown,
            _ => SimState::Shutdown,
        }
    }
}

/// The kind of device, for its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// iPhone (also the fallback).
    Phone,
    /// iPad.
    Tablet,
    /// Apple Watch.
    Watch,
    /// Apple TV.
    Tv,
    /// Apple Vision Pro.
    Vision,
}

impl DeviceKind {
    /// From simctl's device type identifier, as `SimRow.symbol` read it.
    pub fn from_device_type(identifier: Option<&str>) -> Self {
        let t = identifier.unwrap_or("");
        if t.contains("iPad") {
            DeviceKind::Tablet
        } else if t.contains("Watch") {
            DeviceKind::Watch
        } else if t.contains("Apple-TV") {
            DeviceKind::Tv
        } else if t.contains("Vision") {
            DeviceKind::Vision
        } else {
            DeviceKind::Phone
        }
    }
}

/// Memory of a running simulator: every process under its launchd_sim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Memory {
    /// Summed footprint in bytes.
    pub bytes: u64,
    /// Processes in its launchd tree.
    pub processes: u32,
}

/// The profile a simulator was made light with (from state.json).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProfileInfo {
    /// "auto: MyApp.app", "full", "general" or a custom name.
    pub name: String,
    /// The app the profile was read from.
    pub app_path: Option<String>,
}

impl ProfileInfo {
    /// "MyApp" for an app path ".../MyApp.app".
    pub fn app_name(&self) -> Option<String> {
        self.app_path.as_deref().map(app_stem)
    }
}

/// "MyApp" from "/x/MyApp.app" (or "MyApp.app").
pub fn app_stem(path: &str) -> String {
    let file = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
    file.strip_suffix(".app").unwrap_or(file).to_string()
}

/// "MyApp.app" from "/x/MyApp.app".
pub fn file_name(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

/// Who holds a simulator through `fast-ios lease`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LeaseInfo {
    /// The agent or tool name the lease was taken for.
    pub owner: String,
    /// When it was taken.
    pub since: Date,
    /// When the lease runs out.
    pub expires_at: Date,
}

impl LeaseInfo {
    /// How long it has been held: "just now", "12 min", "2 h 5 min".
    pub fn held(&self, now: Date) -> String {
        let minutes = (now - self.since).num_minutes().max(0);
        match (minutes / 60, minutes % 60) {
            (0, 0) => "just now".into(),
            (0, m) => format!("{m} min"),
            (h, 0) => format!("{h} h"),
            (h, m) => format!("{h} h {m} min"),
        }
    }

    /// When the lease of a stopped simulator ends: "ends within 10 min" with
    /// the helper running, else "until 9:24 PM".
    pub fn ends(&self, now: Date, helper: bool) -> String {
        if helper && self.expires_at - now > chrono::Duration::minutes(10) {
            "ends within 10 min".into()
        } else {
            format!("until {}", crate::state::format_time(self.expires_at))
        }
    }

    /// The holder as shown: the session's name, such as "Claude · Fix
    /// login" (fast-ios names it when the lease is taken). A lease named
    /// only after its process, "claude[64076]", shows as "Claude (pid 64076)".
    pub fn holder(&self) -> String {
        let named_by_pid = self
            .owner
            .strip_suffix(']')
            .and_then(|o| o.rsplit_once('['))
            .filter(|(name, pid)| !name.is_empty() && !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()));
        match named_by_pid {
            Some((name, pid)) => {
                let mut chars = name.chars();
                let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
                format!("{first}{} (pid {pid})", chars.as_str())
            }
            None => self.owner.clone(),
        }
    }
}

/// The latest service fast-ios switched back on (or failed to) for an app on
/// a simulator, from repairs.jsonl.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Repair {
    /// "repair-failed" events set this.
    pub failed: bool,
    /// The launchd label, when known.
    pub label: Option<String>,
    /// The feature the label belongs to ("Photos & Media Analysis"), or the
    /// label when the catalog has no feature for it.
    pub feature: Option<String>,
    /// The app's bundle identifier.
    pub bundle_identifier: String,
    /// From the log line to the service answering.
    pub repair_ms: Option<u64>,
    /// When it happened.
    pub at: Option<Date>,
    /// The log line that showed the failed call.
    pub evidence: Option<String>,
}

impl Repair {
    /// "MyApp" from "com.example.MyApp".
    pub fn app(&self) -> &str {
        self.bundle_identifier.rsplit('.').next().unwrap_or(&self.bundle_identifier)
    }
}

/// Disabled services grouped by the feature they serve.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OffGroup {
    /// Catalog category id.
    pub id: String,
    /// "Siri & Dictation".
    pub name: String,
    /// What stops working while it is off.
    pub downside: String,
    /// Labels of this group that are off.
    pub off: u32,
    /// Slimmable labels in this group.
    pub total: u32,
}

impl OffGroup {
    /// Groups that are completely off first, then by name (as Swift sorted).
    pub fn sort(groups: &mut [OffGroup]) {
        groups.sort_by(|a, b| {
            let rank = |g: &OffGroup| if g.off == g.total { 0 } else { 1 };
            (rank(a), &a.name).cmp(&(rank(b), &b.name))
        });
    }

    /// "All 12 off", or after a repair "2 of 12 on".
    pub fn count_text(&self) -> String {
        if self.off == self.total {
            format!("All {} off", self.total)
        } else {
            format!("{} of {} on", self.total.saturating_sub(self.off), self.total)
        }
    }
}

/// Who a simulator is for right now: the list's sections, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Usage {
    /// An agent or tool leases it, and it runs.
    InUse,
    /// An agent or tool leases it, but it is not running: nobody else gets
    /// it, and it uses no memory.
    Reserved,
    /// Running, from fast-ios's pool, and nobody leases it: the next agent
    /// gets it.
    Free,
    /// Running, but fast-ios did not hand it out: opened in Xcode or
    /// Simulator. It may well be busy, so it is never called free.
    OpenedByYou,
    /// Not running.
    Stopped,
}

impl Usage {
    /// Every section, in the list's order.
    pub const ALL: [Usage; 5] = [Usage::InUse, Usage::Reserved, Usage::Free, Usage::OpenedByYou, Usage::Stopped];

    /// The section's title, without its count.
    pub fn title(self) -> &'static str {
        match self {
            Usage::InUse => "In use",
            Usage::Reserved => "Reserved",
            Usage::Free => "Free",
            Usage::OpenedByYou => "Opened by you",
            Usage::Stopped => "Stopped",
        }
    }

    /// What the information button beside the title explains, for a title
    /// that does not explain itself. `helper`: the background helper runs,
    /// which ends the lease of a simulator that stays off.
    pub fn explanation(self, helper: bool) -> Option<&'static str> {
        (self == Usage::Reserved).then_some(if helper {
            "An agent has reserved these, but they are not running. They use disk space but no memory, and no other agent can take them. A reservation ends when the agent releases it or quits, or once the simulator has been off for 10 minutes."
        } else {
            "An agent has reserved these, but they are not running. They use disk space but no memory, and no other agent can take them. A reservation ends when the agent releases it or quits, and at the latest at the time shown."
        })
    }
}

/// One simulator as the menu shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Simulator {
    /// simctl UDID.
    pub udid: String,
    /// "iPhone 18 Pro".
    pub name: String,
    /// The device type, "iPhone 18 Pro", when known. Lease simulators are
    /// named "fast-ios-lease-…", which does not say it.
    pub model: Option<String>,
    /// "iOS 27.0".
    pub runtime: String,
    /// For the icon.
    pub kind: DeviceKind,
    /// Running or not.
    pub state: SimState,
    /// Light or full, now and from the next start.
    pub light: LightStatus,
    /// Optional services turned off right now (the running launchd's list
    /// when running, else the overrides it will start with).
    pub disabled_count: u32,
    /// The profile fast-ios applied, from state.json.
    pub profile: Option<ProfileInfo>,
    /// Memory, when running and measured.
    pub memory: Option<Memory>,
    /// Seconds since boot, when booted.
    pub boot_age_secs: Option<u64>,
    /// Who leases it, if anyone.
    pub lease: Option<LeaseInfo>,
    /// In fast-ios's pool: agents can lease it.
    pub from_pool: bool,
    /// The latest self-repair on it.
    pub last_repair: Option<Repair>,
    /// The repair's service is still on (it is not in the disabled list).
    /// Computed by the source, which knows the labels.
    pub repair_still_on: bool,
    /// Disabled services by feature, sorted with [`OffGroup::sort`].
    pub off_groups: Vec<OffGroup>,
    /// The optional services that are not off, by feature or by the reason
    /// the profile keeps them ("Push Notifications", "Photos").
    pub kept: Vec<String>,
}

/// Memory keeps rising for about three minutes after boot.
pub const SETTLE_SECONDS: u64 = 180;

impl Simulator {
    /// Running now.
    pub fn is_booted(&self) -> bool {
        self.state == SimState::Booted
    }

    /// Light now or from its next start: the row's actions offer Make Full.
    pub fn has_light_settings(&self) -> bool {
        matches!(self.light, LightStatus::Light | LightStatus::FullUntilRestart)
    }

    /// Memory keeps rising for about three minutes after boot.
    pub fn is_settling(&self) -> bool {
        self.boot_age_secs.is_some_and(|age| age < SETTLE_SECONDS)
    }

    /// "Light for MyApp", "Light, general set", "Full", "Full until it restarts".
    pub fn state_title(&self) -> String {
        match self.light {
            LightStatus::Full => return "Full".into(),
            // Short enough for the row; the header and the details say what follows.
            LightStatus::LightUntilRestart => return "Light until it restarts".into(),
            LightStatus::FullUntilRestart => return "Full until it restarts".into(),
            LightStatus::Light => {}
        }
        // Nothing is off in its launchd, yet it runs light: `off` allowed its
        // services while it ran and they have not started.
        if self.disabled_count == 0 {
            return "Light".into();
        }
        let Some(profile) = &self.profile else { return "Light, set by another tool".into() };
        let name = profile.name.as_str();
        if let Some(app) = name.strip_prefix("auto: ") {
            return format!("Light for {}", app.strip_suffix(".app").unwrap_or(app));
        }
        match name {
            "full" => "Light, every optional service off".into(),
            "general" => "Light, general set".into(),
            other => format!("Light, {other} set"),
        }
    }

    /// "iPhone 18 Pro, iOS 27.0", or "iOS 27.0" when the name says the
    /// device type already.
    pub fn device(&self) -> String {
        match &self.model {
            Some(model) if *model != self.name => format!("{model}, {}", self.runtime),
            _ => self.runtime.clone(),
        }
    }

    /// The second line of the row: the device, and for one nobody leases
    /// "ready for an agent" or "Light for MyApp". A leased row says who has
    /// it on a line of its own.
    pub fn subtitle(&self, usage: Usage) -> String {
        match (&self.lease, usage) {
            (Some(_), _) => self.device(),
            (None, Usage::Free) => format!("{}, ready for an agent", self.device()),
            (None, _) => format!("{}, {}", self.device(), self.state_title()),
        }
    }

    /// The memory figure of the row, or what stands in for it. None for a
    /// stopped simulator nobody leases: its section says so.
    pub fn memory_text(&self) -> Option<String> {
        match (self.state, self.memory) {
            (SimState::Booted, Some(m)) => Some(bytes::mb(m.bytes)),
            (SimState::Booted, None) => Some("Measuring".into()),
            (SimState::Booting, _) => Some("Starting".into()),
            _ => self.lease.is_some().then(|| "Not running".into()),
        }
    }

    /// "Kept on: Push Notifications, Photos."
    pub fn kept_summary(&self) -> Option<String> {
        (!self.kept.is_empty()).then(|| format!("Kept on: {}.", self.kept.join(", ")))
    }
}

/// Where a saving's full size came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineSource {
    /// Measured on this same simulator while it ran full.
    Measured(Date),
    /// Measured on another simulator of the same model and iOS version.
    SameModel(Date),
    /// No measurement on this Mac: the published reference figure.
    Estimated,
}

/// The published reference figure, in the words `Savings.estimateDescription` used.
pub const ESTIMATE_DESCRIPTION: &str = "a full iPhone 18 Pro on iOS 27.0 (2,845 MB), measured on another Mac";

/// What lanes spare: simulators not booted because copies of the app share
/// one (`fios_core::savings::Summary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaneSaving {
    /// Lanes running.
    pub lanes: u32,
    /// Every lane but the first in each simulator.
    pub simulators_avoided: u32,
    /// Those simulators at the size the shared one uses without its lanes.
    pub saved: u64,
}

/// Everything fast-ios saves now: running light simulators against full
/// ones (`current`, `full`, `count`), plus what lanes spare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Savings {
    /// Light simulators' full minus now, plus what lanes spare.
    pub saved: u64,
    /// What they use now.
    pub current: u64,
    /// What they would use full.
    pub full: u64,
    /// Running light simulators counted.
    pub count: u32,
    /// Any of them is still settling after boot.
    pub settling: bool,
    /// The weakest source among them.
    pub source: BaselineSource,
    /// What lanes spare; zero without lanes.
    pub lanes: LaneSaving,
}

impl Savings {
    /// The light simulators' part of `saved`.
    pub fn light_saved(&self) -> u64 {
        self.saved.saturating_sub(self.lanes.saved)
    }

    /// The figure is the published estimate, not a measurement on this Mac.
    pub fn is_estimate(&self) -> bool {
        matches!(self.source, BaselineSource::Estimated)
    }

    /// Fraction of full in use, for the bar (0...1).
    pub fn fraction_in_use(&self) -> f32 {
        if self.full == 0 { 1.0 } else { (self.current as f64 / self.full as f64).min(1.0) as f32 }
    }
}

/// Another tool that slims the same simulators (simslim's helper).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConflictingAgent {
    /// Its launchd label.
    pub label: String,
}

/// "Keep simulators light", the helper (`fast-ios on` / `off`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HelperStatus {
    /// The helper is installed: fast-ios keeps simulators light.
    pub is_on: bool,
    /// Its LaunchAgent plist exists.
    pub agent_installed: bool,
    /// launchd has it loaded.
    pub agent_loaded: bool,
    /// Another slimming tool would fight it, and turning on would be refused.
    pub conflict: Option<ConflictingAgent>,
}

impl HelperStatus {
    /// Installed but launchd is not running it: the user turned fast-ios off
    /// under Login Items & Extensions.
    pub fn is_paused(&self) -> bool {
        self.agent_installed && !self.agent_loaded
    }
}

/// Claude Code and the fast-ios plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClaudeStatus {
    /// Not looked yet.
    #[default]
    Checking,
    /// No `claude` on this Mac.
    NotFound,
    /// Claude Code is here without the plugin.
    NotConnected,
    /// The plugin is installed and on.
    Connected,
}

/// How fast-ios got onto this Mac, which decides how it updates
/// (`installedWith` in `fast-ios update --json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstallMethod {
    /// fast-ios.app from the install script or the DMG: the install script
    /// replaces it.
    App,
    /// Homebrew: `brew upgrade`.
    Homebrew,
    /// A build from a checkout: it cannot update itself.
    #[default]
    Other,
}

impl InstallMethod {
    /// From `installedWith`.
    pub fn from_id(id: &str) -> Self {
        match id {
            "app" => Self::App,
            "homebrew" => Self::Homebrew,
            _ => Self::Other,
        }
    }
}

/// True when version `a` ("1.10.0") is later than `b`.
pub fn is_newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.parse::<u64>().ok()).collect::<Option<Vec<_>>>();
    matches!((parts(a), parts(b)), (Some(a), Some(b)) if a > b)
}

/// What `fast-ios update --check --json` found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateInfo {
    /// This copy's version.
    pub current: String,
    /// The newest release on GitHub.
    pub latest: String,
    /// `latest` is newer than `current`.
    pub available: bool,
    /// How this copy updates.
    pub installed_with: InstallMethod,
}

impl UpdateInfo {
    /// Reads `fast-ios update --check --json`.
    pub fn from_json(json: &[u8]) -> Option<UpdateInfo> {
        let v: serde_json::Value = serde_json::from_slice(json).ok()?;
        let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        Some(UpdateInfo {
            current: text("current")?,
            latest: text("latest")?,
            available: v.get("updateAvailable").and_then(|x| x.as_bool())?,
            installed_with: InstallMethod::from_id(&text("installedWith").unwrap_or_default()),
        })
    }

    /// The same answer for the version that is running. The command answers
    /// for the version on disk, which is newer when an update replaced the
    /// app but this copy still runs; then there is something to update to.
    pub fn for_running(self, running: &str) -> UpdateInfo {
        UpdateInfo { available: is_newer(&self.latest, running), current: running.to_string(), ..self }
    }

    /// An update is out and this copy can install it from the menu bar.
    pub fn installable(&self) -> bool {
        self.available && self.installed_with != InstallMethod::Other
    }
}

/// One row of the Mac check in onboarding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupCheck {
    /// "xcode", "xcode-license", "runtimes", "simulators", "simslim-watch".
    pub id: String,
    /// One line, in plain words.
    pub title: String,
    /// What it means, or how to fix it.
    pub detail: String,
    /// Severity.
    pub status: CheckStatus,
    /// A command to paste into Terminal, when that is the fix.
    pub command: Option<String>,
    /// A button that opens something, when that is the fix.
    pub action: Option<SetupAction>,
}

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    /// Still running.
    Checking,
    /// Fine.
    Ok,
    /// Nothing to fix but worth knowing (no simulators yet).
    Info,
    /// Works, but something should change.
    Warn,
    /// Blocks fast-ios.
    Fail,
}

/// A button on a failed check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupAction {
    /// Opens Xcode in the App Store.
    GetXcode,
    /// Opens Xcode.
    OpenXcode,
}

impl SetupAction {
    /// The button's title.
    pub fn title(self) -> &'static str {
        match self {
            SetupAction::GetXcode => "Get Xcode",
            SetupAction::OpenXcode => "Open Xcode",
        }
    }
}

/// Everything the bar shows, at once. Sources send it when they connect and
/// whenever a small event would not do.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    /// What the list area shows.
    pub load: LoadState,
    /// Every available simulator.
    pub simulators: Vec<Simulator>,
    /// Saved across running light simulators; `None` when none has been
    /// measured.
    pub savings: Option<Savings>,
    /// The helper; `None` until the first read comes back.
    pub helper: Option<HelperStatus>,
    /// The set Make Light uses: the one fast-ios last read from an app.
    /// `None`: every optional service off.
    pub default_profile: Option<ProfileInfo>,
    /// Set only when fast-ios was pointed at another simulator folder
    /// (`--set` or `FASTIOS_DEVICE_SET`).
    pub device_set: Option<PathBuf>,
    /// Claude Code and the plugin.
    pub claude: ClaudeStatus,
    /// How many optional services the catalog has ("167 of 173").
    pub slimmable_total: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sim(light: LightStatus, disabled: u32, profile: Option<&str>) -> Simulator {
        Simulator {
            udid: "U1".into(),
            name: "iPhone 18 Pro".into(),
            model: Some("iPhone 18 Pro".into()),
            runtime: "iOS 27.0".into(),
            kind: DeviceKind::Phone,
            state: SimState::Booted,
            light,
            disabled_count: disabled,
            profile: profile.map(|n| ProfileInfo { name: n.into(), app_path: None }),
            memory: None,
            boot_age_secs: None,
            lease: None,
            from_pool: false,
            last_repair: None,
            repair_still_on: false,
            off_groups: vec![],
            kept: vec![],
        }
    }

    #[test]
    fn state_titles() {
        assert_eq!(sim(LightStatus::Full, 0, None).state_title(), "Full");
        assert_eq!(sim(LightStatus::LightUntilRestart, 0, None).state_title(), "Light until it restarts");
        assert_eq!(sim(LightStatus::FullUntilRestart, 0, None).state_title(), "Full until it restarts");
        assert_eq!(sim(LightStatus::Light, 0, Some("full")).state_title(), "Light");
        assert_eq!(sim(LightStatus::Light, 5, None).state_title(), "Light, set by another tool");
        assert_eq!(sim(LightStatus::Light, 5, Some("auto: MyApp.app")).state_title(), "Light for MyApp");
        assert_eq!(sim(LightStatus::Light, 5, Some("auto: Tool")).state_title(), "Light for Tool");
        assert_eq!(sim(LightStatus::Light, 5, Some("full")).state_title(), "Light, every optional service off");
        assert_eq!(sim(LightStatus::Light, 5, Some("general")).state_title(), "Light, general set");
        assert_eq!(sim(LightStatus::Light, 5, Some("custom")).state_title(), "Light, custom set");
    }

    #[test]
    fn rows_say_the_device_and_its_memory() {
        let mut s = sim(LightStatus::Light, 5, Some("general"));
        assert_eq!(s.subtitle(Usage::OpenedByYou), "iOS 27.0, Light, general set");
        assert_eq!(s.subtitle(Usage::Free), "iOS 27.0, ready for an agent");
        assert_eq!(s.memory_text().unwrap(), "Measuring");
        s.name = "fast-ios-lease-2954debe".into();
        assert_eq!(s.subtitle(Usage::Free), "iPhone 18 Pro, iOS 27.0, ready for an agent");
        s.lease = Some(lease("Claude · Fix login"));
        s.memory = Some(Memory { bytes: 874 << 20, processes: 9 });
        assert_eq!(s.subtitle(Usage::InUse), "iPhone 18 Pro, iOS 27.0");
        assert_eq!(s.memory_text().unwrap(), "874 MB");
        s.state = SimState::Booting;
        assert_eq!(s.memory_text().unwrap(), "Starting");
        s.state = SimState::Shutdown;
        assert_eq!(s.memory_text().unwrap(), "Not running");
        s.lease = None;
        assert_eq!(s.memory_text(), None);
        s.model = None;
        assert_eq!(s.device(), "iOS 27.0");
    }

    fn lease(owner: &str) -> LeaseInfo {
        let now = fios_core::json::date::now();
        LeaseInfo { owner: owner.into(), since: now, expires_at: now }
    }

    #[test]
    fn leases_say_how_long_they_were_held() {
        let l = lease("claude");
        let after = |minutes| l.held(l.since + chrono::Duration::minutes(minutes));
        assert_eq!(after(0), "just now");
        assert_eq!(after(-3), "just now", "a clock that moved back");
        assert_eq!(after(12), "12 min");
        assert_eq!(after(120), "2 h");
        assert_eq!(after(125), "2 h 5 min");
    }

    #[test]
    fn stopped_simulators_say_when_their_lease_ends() {
        let now = fios_core::json::date::now();
        let mut l = lease("claude");
        l.expires_at = now + chrono::Duration::hours(2);
        assert_eq!(l.ends(now, true), "ends within 10 min");
        assert!(l.ends(now, false).starts_with("until "), "nothing ends it early without the helper");
        l.expires_at = now + chrono::Duration::minutes(4);
        assert!(l.ends(now, true).starts_with("until "), "its time runs out first");
    }

    #[test]
    fn leases_named_by_process_show_the_pid_last() {
        let l = |o: &str| lease(o).holder();
        assert_eq!(l("claude[64076]"), "Claude (pid 64076)");
        assert_eq!(l("Claude · fast-ios"), "Claude · fast-ios");
        assert_eq!(l("tests [beta]"), "tests [beta]");
        assert_eq!(l("pid 12"), "pid 12");
    }

    #[test]
    fn light_now() {
        assert!(LightStatus::Light.is_light_now());
        assert!(LightStatus::LightUntilRestart.is_light_now());
        assert!(!LightStatus::Full.is_light_now());
        assert!(!LightStatus::FullUntilRestart.is_light_now());
        assert!(sim(LightStatus::FullUntilRestart, 0, None).has_light_settings());
        assert!(!sim(LightStatus::LightUntilRestart, 0, None).has_light_settings());
    }

    #[test]
    fn device_kinds() {
        let k = |t: &str| DeviceKind::from_device_type(Some(t));
        assert_eq!(k("com.apple.CoreSimulator.SimDeviceType.iPad-Pro-13-inch-M5"), DeviceKind::Tablet);
        assert_eq!(k("com.apple.CoreSimulator.SimDeviceType.Apple-Watch-Ultra-3"), DeviceKind::Watch);
        assert_eq!(k("com.apple.CoreSimulator.SimDeviceType.Apple-TV-4K-3rd-generation-4K"), DeviceKind::Tv);
        assert_eq!(k("com.apple.CoreSimulator.SimDeviceType.Apple-Vision-Pro"), DeviceKind::Vision);
        assert_eq!(k("com.apple.CoreSimulator.SimDeviceType.iPhone-18-Pro"), DeviceKind::Phone);
        assert_eq!(DeviceKind::from_device_type(None), DeviceKind::Phone);
    }

    #[test]
    fn sim_states() {
        assert_eq!(SimState::from_simctl("Booted"), SimState::Booted);
        assert_eq!(SimState::from_simctl("Shutting Down"), SimState::ShuttingDown);
        assert_eq!(SimState::from_simctl("Creating"), SimState::Shutdown);
    }

    #[test]
    fn off_groups_sort_full_first() {
        let g = |name: &str, off, total| OffGroup {
            id: name.into(),
            name: name.into(),
            downside: String::new(),
            off,
            total,
        };
        let mut groups = vec![g("B", 1, 3), g("C", 2, 2), g("A", 4, 4), g("A2", 1, 2)];
        OffGroup::sort(&mut groups);
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["A", "C", "A2", "B"]);
        assert_eq!(groups[0].count_text(), "All 4 off");
        assert_eq!(groups[3].count_text(), "2 of 3 on");
    }

    #[test]
    fn app_names() {
        assert_eq!(app_stem("/Users/me/Build/MyApp.app"), "MyApp");
        assert_eq!(app_stem("/Users/me/Build/MyApp.app/"), "MyApp");
        assert_eq!(file_name("/Users/me/Build/MyApp.app"), "MyApp.app");
        let r = Repair {
            failed: false,
            label: None,
            feature: None,
            bundle_identifier: "com.example.MyApp".into(),
            repair_ms: None,
            at: None,
            evidence: None,
        };
        assert_eq!(r.app(), "MyApp");
    }

    #[test]
    fn savings_fraction() {
        let s = Savings {
            saved: 2,
            current: 1,
            full: 4,
            count: 1,
            settling: false,
            source: BaselineSource::Estimated,
            lanes: LaneSaving::default(),
        };
        assert!((s.fraction_in_use() - 0.25).abs() < 1e-6);
        assert!(s.is_estimate());
        let empty = Savings { full: 0, ..s };
        assert_eq!(empty.fraction_in_use(), 1.0);
    }

    #[test]
    fn helper_paused() {
        let h = HelperStatus { is_on: true, agent_installed: true, agent_loaded: false, conflict: None };
        assert!(h.is_paused());
        assert!(!HelperStatus { agent_loaded: true, ..h }.is_paused());
    }
}
