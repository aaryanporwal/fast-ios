//! Canned states, for screenshots, tests and design work without a Mac full
//! of simulators. Ports the Swift app's `--fixture` values and adds the
//! states that a working Mac shows but cannot be reached on demand.
//!
//! Actions are simulated: after a short delay the simulator changes the way
//! the daemon would report it, so every flow can be clicked through.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use fios_core::json::date;

use super::{ActionError, ActionId, BarAction, BarEvent, BarSource, Connection, EventSink, ProfileChoice};
use crate::model::{
    BaselineSource, CheckStatus, ClaudeStatus, ConflictingAgent, DeviceKind, HelperStatus, InstallMethod, LeaseInfo,
    LightStatus, LoadState, Memory, OffGroup, ProfileInfo, Repair, Savings, SetupAction, SetupCheck, SimState,
    Simulator, Snapshot, UpdateInfo,
};

const MB: u64 = 1_048_576;
/// A full iPhone 18 Pro on iOS 27.0, three minutes after boot (README).
pub const FULL_BYTES: u64 = 2845 * MB;
/// The same simulator light.
pub const LIGHT_BYTES: u64 = 829 * MB;
const SLIMMABLE_TOTAL: u32 = 173;

/// Every canned state. `--fixture <name>` picks one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fixture {
    /// Nothing read yet: the placeholders.
    Loading,
    /// No simulators at all.
    Empty,
    /// simctl did not answer.
    Error,
    /// The sample Mac plus the banner a failed action shows.
    Banner,
    /// A typical Mac: two light simulators running, two stopped.
    Sample,
    /// Every section: in use, free, opened by you and stopped.
    InUse,
    /// A Mac with many simulators: the list scrolls.
    Long,
    /// Like `Sample`, right after boot: memory still climbing.
    Settling,
    /// The switch was just turned off: one simulator runs light until it
    /// restarts, the stopped ones are full.
    TurningFull,
    /// The switch was just turned on: one simulator started before it runs
    /// full until it restarts.
    TurningLight,
    /// simslim's helper already slims the same simulators.
    Conflict,
    /// macOS paused the helper under Login Items.
    Paused,
    /// Running simulators but nothing measured yet.
    Measuring,
    /// The daemon is not running.
    Offline,
    /// `Sample` with live memory readings every two seconds.
    Demo,
    /// Onboarding from its first page, as on a new Mac. Finish changes
    /// nothing on this Mac.
    FirstLaunch,
    /// Onboarding: the Mac check finds problems.
    ChecksFail,
    /// Onboarding: finished, but macOS waits for login item approval.
    LoginApproval,
    /// Onboarding: finished, everything worked.
    Finished,
}

impl Fixture {
    /// Every fixture, in the order screenshots take them.
    pub const ALL: [Fixture; 19] = [
        Fixture::Loading,
        Fixture::Empty,
        Fixture::Error,
        Fixture::Banner,
        Fixture::Sample,
        Fixture::InUse,
        Fixture::Long,
        Fixture::Settling,
        Fixture::TurningFull,
        Fixture::TurningLight,
        Fixture::Conflict,
        Fixture::Paused,
        Fixture::Measuring,
        Fixture::Offline,
        Fixture::Demo,
        Fixture::FirstLaunch,
        Fixture::ChecksFail,
        Fixture::LoginApproval,
        Fixture::Finished,
    ];

    /// The `--fixture` value.
    pub fn name(self) -> &'static str {
        match self {
            Fixture::Loading => "loading",
            Fixture::Empty => "empty",
            Fixture::Error => "error",
            Fixture::Banner => "banner",
            Fixture::Sample => "sample",
            Fixture::InUse => "in-use",
            Fixture::Long => "long",
            Fixture::Settling => "settling",
            Fixture::TurningFull => "turning-full",
            Fixture::TurningLight => "turning-light",
            Fixture::Conflict => "conflict",
            Fixture::Paused => "paused",
            Fixture::Measuring => "measuring",
            Fixture::Offline => "offline",
            Fixture::Demo => "demo",
            Fixture::FirstLaunch => "first-launch",
            Fixture::ChecksFail => "checks-fail",
            Fixture::LoginApproval => "login-approval",
            Fixture::Finished => "finished",
        }
    }

    /// Parses a `--fixture` value.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }

    /// The onboarding fixtures, which change the onboarding rather than the
    /// menu (the menu then shows the sample Mac).
    pub fn is_onboarding(self) -> bool {
        matches!(self, Fixture::FirstLaunch | Fixture::ChecksFail | Fixture::LoginApproval | Fixture::Finished)
    }

    /// The banner a failed action shows, for `--fixture banner`.
    pub fn banner(self) -> Option<(String, String)> {
        (self == Fixture::Banner).then(|| {
            (
                "Could not boot iPhone 17e".to_string(),
                "Unable to boot device because it cannot be located on disk.".to_string(),
            )
        })
    }

    /// The first state this fixture shows.
    pub fn snapshot(self) -> Snapshot {
        let now = date::now();
        let mut s = sample(now);
        match self {
            Fixture::Loading => {
                return Snapshot {
                    load: LoadState::Loading,
                    // The helper is read apart from the simulator list and
                    // answers first, so the switch shows its state while the
                    // list loads (as the Swift app's did).
                    helper: Some(helper_on()),
                    slimmable_total: SLIMMABLE_TOTAL,
                    ..Default::default()
                };
            }
            Fixture::Empty => {
                s.simulators.clear();
                s.savings = None;
            }
            Fixture::Long => s.simulators.extend(many_stopped()),
            Fixture::InUse => {
                s.simulators.splice(2..2, pool_sims(now));
                s.savings = savings_for(&s.simulators, BaselineSource::Estimated);
            }
            Fixture::Error => {
                return Snapshot {
                    load: LoadState::Failed(
                        "xcrun: error: unable to find utility \"simctl\", not a developer tool or in PATH".into(),
                    ),
                    helper: Some(helper_on()),
                    slimmable_total: SLIMMABLE_TOTAL,
                    ..Default::default()
                };
            }
            Fixture::Offline => {
                return Snapshot {
                    load: LoadState::Unavailable(offline_reason()),
                    helper: None,
                    slimmable_total: SLIMMABLE_TOTAL,
                    ..Default::default()
                };
            }
            Fixture::Settling => {
                for sim in s.simulators.iter_mut().filter(|s| s.is_booted()) {
                    sim.boot_age_secs = Some(64);
                    if let Some(m) = &mut sim.memory {
                        m.bytes -= 140 * MB;
                    }
                }
                s.savings = savings_for(&s.simulators, BaselineSource::Estimated);
            }
            Fixture::TurningFull => {
                s.helper =
                    Some(HelperStatus { is_on: false, agent_installed: false, agent_loaded: false, conflict: None });
                for sim in &mut s.simulators {
                    if sim.is_booted() && sim.light.is_light_now() {
                        sim.light = LightStatus::LightUntilRestart;
                        sim.disabled_count = 0;
                        sim.off_groups.clear();
                        sim.kept.clear();
                    } else if !sim.is_booted() {
                        make_full(sim);
                    }
                }
                // Only the first running one turns full in this picture.
                if let Some(second) = s.simulators.iter_mut().filter(|s| s.is_booted()).nth(1) {
                    second.light = LightStatus::Full;
                    second.memory = Some(Memory { bytes: FULL_BYTES - 41 * MB, processes: 271 });
                }
                s.savings = savings_for(&s.simulators, BaselineSource::Estimated);
            }
            Fixture::TurningLight => {
                if let Some(second) = s.simulators.iter_mut().filter(|s| s.is_booted()).nth(1) {
                    make_full(second);
                    second.light = LightStatus::FullUntilRestart;
                    second.lease = None;
                    second.memory = Some(Memory { bytes: FULL_BYTES - 41 * MB, processes: 271 });
                }
                s.savings = savings_for(&s.simulators, BaselineSource::Estimated);
            }
            Fixture::Conflict => {
                s.helper = Some(HelperStatus {
                    is_on: false,
                    agent_installed: false,
                    agent_loaded: false,
                    conflict: Some(ConflictingAgent { label: "ai.example.simslim-watch".into() }),
                });
            }
            Fixture::Paused => {
                s.helper =
                    Some(HelperStatus { is_on: true, agent_installed: true, agent_loaded: false, conflict: None });
            }
            Fixture::Measuring => {
                for sim in s.simulators.iter_mut().filter(|s| s.is_booted()) {
                    sim.memory = None;
                    sim.boot_age_secs = Some(4);
                }
                s.savings = None;
            }
            Fixture::Banner
            | Fixture::Sample
            | Fixture::Demo
            | Fixture::FirstLaunch
            | Fixture::ChecksFail
            | Fixture::LoginApproval
            | Fixture::Finished => {}
        }
        s
    }

    /// The Mac check results this fixture's onboarding shows.
    pub fn checks(self) -> Vec<SetupCheck> {
        if self == Fixture::ChecksFail { failing_checks() } else { passing_checks() }
    }
}

fn offline_reason() -> String {
    "fiosd is not running, so there is nothing to read the simulators from.".into()
}

fn helper_on() -> HelperStatus {
    HelperStatus { is_on: true, agent_installed: true, agent_loaded: true, conflict: None }
}

fn group(id: &str, name: &str, downside: &str, off: u32, total: u32) -> OffGroup {
    OffGroup { id: id.into(), name: name.into(), downside: downside.into(), off, total }
}

/// What a light simulator made for an app has off.
fn app_groups() -> Vec<OffGroup> {
    let mut groups = vec![
        group(
            "widgets",
            "Widgets & Wallpaper",
            "Home and Lock Screen widgets, wallpaper posters, and Live Activities stop updating.",
            4,
            4,
        ),
        group(
            "siri",
            "Siri & Intelligence",
            "Siri, speech features, and Apple Intelligence services are unavailable.",
            28,
            28,
        ),
        group(
            "search",
            "Spotlight & Search",
            "Spotlight and Settings search return no results, and Recents in Files and the document picker fails to load.",
            11,
            11,
        ),
        group(
            "icloud",
            "iCloud & Apple Account",
            "iCloud sync, Apple Account, Keychain, and backup workflows will not work.",
            24,
            24,
        ),
        group(
            "store",
            "App Store, Push & Media",
            "Remote push notifications and StoreKit or App Store testing will not work.",
            17,
            19,
        ),
        group(
            "photos",
            "Photos & Media Analysis",
            "Photo picker, Photos-library workflows, and media analysis may fail.",
            11,
            14,
        ),
        group(
            "telemetry",
            "Ads, Diagnostics & Telemetry",
            "DeviceCheck plus analytics, diagnostics, and feedback services are unavailable.",
            16,
            16,
        ),
        group(
            "messaging",
            "Messaging & FaceTime",
            "iMessage, FaceTime, and related identity services will not work.",
            12,
            12,
        ),
        group(
            "connectivity",
            "Sharing & Device Connectivity",
            "AirDrop, Continuity, CarPlay, Watch, and Find My connectivity will not work.",
            15,
            15,
        ),
        group(
            "other",
            "Other Background Services",
            "Wallet, App Clips, accessibility asset downloads, merchant, business, and miscellaneous background services are unavailable.",
            29,
            30,
        ),
    ];
    OffGroup::sort(&mut groups);
    groups
}

/// The general set: everything but what most apps touch.
fn general_groups() -> Vec<OffGroup> {
    let mut groups = app_groups();
    for g in &mut groups {
        if g.id == "photos" {
            g.off = 9;
        }
    }
    OffGroup::sort(&mut groups);
    groups
}

fn make_full(sim: &mut Simulator) {
    sim.light = LightStatus::Full;
    sim.disabled_count = 0;
    sim.profile = None;
    sim.off_groups.clear();
    sim.kept.clear();
    sim.last_repair = None;
}

fn make_light(sim: &mut Simulator, profile: ProfileInfo) {
    sim.light = LightStatus::Light;
    let general = profile.name == "general";
    sim.disabled_count = if general { 165 } else { 167 };
    sim.off_groups = if general { general_groups() } else { app_groups() };
    sim.kept = if general {
        vec!["push notifications".into(), "photo picker".into(), "keychain".into()]
    } else {
        vec!["App Store, Push & Media".into(), "Photos & Media Analysis".into(), "Other Background Services".into()]
    };
    sim.profile = Some(profile);
}

fn app_profile() -> ProfileInfo {
    ProfileInfo {
        name: "auto: MyApp.app".into(),
        app_path: Some("/Users/me/Developer/MyApp/build/Build/Products/Debug-iphonesimulator/MyApp.app".into()),
    }
}

fn general_profile() -> ProfileInfo {
    ProfileInfo { name: "general".into(), app_path: None }
}

fn base_sim(udid: &str, name: &str, runtime: &str, kind: DeviceKind, state: SimState) -> Simulator {
    Simulator {
        udid: udid.into(),
        name: name.into(),
        model: Some(name.into()),
        runtime: runtime.into(),
        kind,
        state,
        light: LightStatus::Full,
        disabled_count: 0,
        profile: None,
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

/// The sample Mac.
fn sample(now: fios_core::Date) -> Snapshot {
    let mut phone = base_sim(
        "5C2D1F0A-7A3B-4E21-9C55-2B4F8D3E1A01",
        "iPhone 18 Pro",
        "iOS 27.0",
        DeviceKind::Phone,
        SimState::Booted,
    );
    make_light(&mut phone, app_profile());
    phone.memory = Some(Memory { bytes: LIGHT_BYTES, processes: 93 });
    phone.boot_age_secs = Some(1260);
    phone.last_repair = Some(Repair {
        failed: false,
        label: Some("com.apple.photoanalysisd".into()),
        feature: Some("Photos & Media Analysis".into()),
        bundle_identifier: "com.example.MyApp".into(),
        repair_ms: Some(1600),
        at: Some(now - ChronoDuration::minutes(42)),
        evidence: Some("MyApp[4123]: connection to service named com.apple.photoanalysisd was invalidated".into()),
    });
    phone.repair_still_on = true;

    let mut pad = base_sim(
        "9E0B7C44-1D2E-4F3A-8B6C-7D5E4F3A2B10",
        "iPad Pro 13-inch (M5)",
        "iOS 27.0",
        DeviceKind::Tablet,
        SimState::Booted,
    );
    make_light(&mut pad, general_profile());
    pad.memory = Some(Memory { bytes: 912 * MB, processes: 101 });
    pad.boot_age_secs = Some(3480);
    pad.from_pool = true;
    pad.lease = Some(LeaseInfo {
        owner: "Claude · Fix login".into(),
        since: now - ChronoDuration::minutes(12),
        expires_at: now + ChronoDuration::minutes(38),
    });

    let mut small = base_sim(
        "2A7F3C19-6B4D-4E8A-9F01-3C2B1A0D9E22",
        "iPhone 17e",
        "iOS 26.2",
        DeviceKind::Phone,
        SimState::Shutdown,
    );
    make_light(&mut small, general_profile());

    let air = base_sim(
        "D41E8B2C-3F5A-4C7D-8E9F-0A1B2C3D4E33",
        "iPhone Air",
        "iOS 27.0",
        DeviceKind::Phone,
        SimState::Shutdown,
    );

    let simulators = vec![phone, pad, small, air];
    let savings = savings_for(&simulators, BaselineSource::Measured(now - ChronoDuration::days(2)));
    Snapshot {
        load: LoadState::Loaded,
        simulators,
        savings,
        helper: Some(helper_on()),
        default_profile: Some(app_profile()),
        device_set: None,
        claude: ClaudeStatus::NotConnected,
        slimmable_total: SLIMMABLE_TOTAL,
    }
}

/// Three more simulators from the pool: one in use, one reserved but
/// stopped (named as leases are) and one free.
fn pool_sims(now: fios_core::Date) -> Vec<Simulator> {
    let sim = |udid: &str, name: &str, mb: u64| {
        let mut sim = base_sim(udid, name, "iOS 27.0", DeviceKind::Phone, SimState::Booted);
        make_light(&mut sim, general_profile());
        sim.memory = Some(Memory { bytes: mb * MB, processes: 91 });
        sim.boot_age_secs = Some(900);
        sim.from_pool = true;
        sim
    };
    let mut leased = sim("7B1C5E90-2F4A-4D6B-A1C3-5E7F90A1B244", "iPhone 18 Pro Max", 874);
    leased.lease = Some(LeaseInfo {
        owner: "Codex · Checkout tests".into(),
        since: now - ChronoDuration::minutes(4),
        expires_at: now + ChronoDuration::minutes(56),
    });
    let mut reserved = sim("2954DEBE-5D3C-4B8A-9E1F-7A9102C3D466", "iPhone SE (3rd generation)", 0);
    reserved.name = "fast-ios-lease-2954debe".into();
    reserved.state = SimState::Shutdown;
    reserved.memory = None;
    reserved.boot_age_secs = None;
    reserved.lease = Some(LeaseInfo {
        owner: "short-stack-sim-check".into(),
        since: now - ChronoDuration::minutes(19),
        expires_at: now + ChronoDuration::minutes(41),
    });
    vec![leased, reserved, sim("C60A2D17-8E3B-4F5C-B2D4-6F8091B2C355", "iPhone 18", 806)]
}

/// Every device Xcode offers on two runtimes, stopped, half of them light:
/// more than the list shows without scrolling.
fn many_stopped() -> Vec<Simulator> {
    let devices = [
        ("iPhone 18", DeviceKind::Phone),
        ("iPhone 18 Pro Max", DeviceKind::Phone),
        ("iPhone 17", DeviceKind::Phone),
        ("iPhone 17 Pro", DeviceKind::Phone),
        ("iPhone 16e", DeviceKind::Phone),
        ("iPad Air 11-inch (M4)", DeviceKind::Tablet),
        ("iPad mini (A17 Pro)", DeviceKind::Tablet),
        ("Apple Watch Series 11 (46mm)", DeviceKind::Watch),
        ("Apple TV 4K (3rd generation)", DeviceKind::Tv),
        ("Apple Vision Pro", DeviceKind::Vision),
    ];
    let mut sims = Vec::new();
    for (r, runtime) in ["iOS 27.0", "iOS 26.2"].into_iter().enumerate() {
        for (i, (name, kind)) in devices.iter().enumerate() {
            let runtime = match kind {
                DeviceKind::Watch => runtime.replace("iOS", "watchOS"),
                DeviceKind::Tv => runtime.replace("iOS", "tvOS"),
                DeviceKind::Vision => runtime.replace("iOS", "visionOS"),
                _ => runtime.to_string(),
            };
            let udid = format!("0000{r}{i:03}-0000-4000-8000-00000000{r}{i:03}");
            let mut sim = base_sim(&udid, name, &runtime, *kind, SimState::Shutdown);
            if (r + i) % 2 == 0 {
                make_light(&mut sim, general_profile());
            }
            sims.push(sim);
        }
    }
    // What agents leave behind, and the template new ones are copied from.
    for (i, name) in ["fast-ios-lease-3fa85f64", "fast-ios-lease-9b1deb4d", "fast-ios-template-ios-27-0-iphone-18-pro"]
        .into_iter()
        .enumerate()
    {
        let udid = format!("00002{i:03}-0000-4000-8000-000000002{i:03}");
        sims.push(base_sim(&udid, name, "iOS 27.0", DeviceKind::Phone, SimState::Shutdown));
    }
    sims
}

/// The saved figure across running light simulators, as `Savings.total`
/// sums it, against the reference full size.
pub fn savings_for(simulators: &[Simulator], source: BaselineSource) -> Option<Savings> {
    let mut total: Option<Savings> = None;
    for sim in simulators.iter().filter(|s| s.is_booted() && s.light.is_light_now()) {
        let Some(memory) = sim.memory else { continue };
        let t = total.get_or_insert(Savings {
            saved: 0,
            current: 0,
            full: 0,
            count: 0,
            settling: false,
            source,
            lanes: Default::default(),
        });
        t.current += memory.bytes;
        t.full += FULL_BYTES;
        t.saved += FULL_BYTES.saturating_sub(memory.bytes);
        t.count += 1;
        t.settling |= sim.is_settling();
    }
    total
}

fn check(id: &str, title: &str, detail: &str, status: CheckStatus) -> SetupCheck {
    SetupCheck { id: id.into(), title: title.into(), detail: detail.into(), status, command: None, action: None }
}

/// The checks while they run.
pub fn checking_checks() -> Vec<SetupCheck> {
    [
        ("xcode", "Looking for Xcode"),
        ("xcode-license", "Checking the Xcode licence"),
        ("runtimes", "Looking for iOS runtimes"),
        ("simulators", "Counting your simulators"),
    ]
    .into_iter()
    .map(|(id, title)| check(id, title, "", CheckStatus::Checking))
    .collect()
}

fn passing_checks() -> Vec<SetupCheck> {
    vec![
        check("xcode", "Xcode 27.1 is ready", "Simulators come from Xcode, and it is installed.", CheckStatus::Ok),
        check(
            "xcode-license",
            "Xcode is set up",
            "Its licence is accepted and its parts are installed.",
            CheckStatus::Ok,
        ),
        check("runtimes", "iOS runtimes are installed", "iOS 26.2, iOS 27.0", CheckStatus::Ok),
        check("simulators", "4 simulators found", "3 iPhones, 1 iPad.", CheckStatus::Ok),
    ]
}

fn failing_checks() -> Vec<SetupCheck> {
    vec![
        SetupCheck {
            action: Some(SetupAction::GetXcode),
            ..check(
                "xcode",
                "Xcode is missing",
                "fast-ios works through Xcode's simulators. Install Xcode, open it once, then check again.",
                CheckStatus::Fail,
            )
        },
        SetupCheck {
            command: Some("sudo xcodebuild -license accept".into()),
            ..check(
                "xcode-license",
                "Agree to the Xcode licence",
                "Simulators do not start until the licence is accepted. Paste this in Terminal; it asks for your password.",
                CheckStatus::Fail,
            )
        },
        SetupCheck {
            command: Some("xcodebuild -downloadPlatform iOS".into()),
            ..check(
                "runtimes",
                "No iOS runtime yet",
                "Simulators need one. Download it with this command, or in Xcode > Settings > Components.",
                CheckStatus::Fail,
            )
        },
        SetupCheck {
            command: Some("launchctl bootout gui/$(id -u)/ai.example.simslim-watch".into()),
            ..check(
                "simslim-watch",
                "Another tool also makes simulators light",
                "simslim's helper is running. Keep one of them on so they do not undo each other.",
                CheckStatus::Warn,
            )
        },
    ]
}

struct World {
    fixture: Fixture,
    snapshot: Snapshot,
    sink: Option<EventSink>,
    /// The newest release, for update checks.
    release: String,
}

/// A [`BarSource`] that plays a [`Fixture`].
pub struct FixtureSource {
    world: Arc<Mutex<World>>,
    /// Simulated actions take this long (zero in tests).
    delay: Duration,
}

impl FixtureSource {
    /// A source that shows `fixture`.
    pub fn new(fixture: Fixture) -> Self {
        Self::with_delay(fixture, Duration::from_millis(1200))
    }

    /// A source whose simulated actions take `delay`.
    pub fn with_delay(fixture: Fixture, delay: Duration) -> Self {
        let world = World { fixture, snapshot: fixture.snapshot(), sink: None, release: canned_release() };
        Self { world: Arc::new(Mutex::new(world)), delay }
    }

    /// Publishes a release while the app runs.
    #[cfg(test)]
    pub fn publish(&self, version: &str) {
        Self::lock(&self.world).release = version.into();
    }

    fn lock(world: &Mutex<World>) -> MutexGuard<'_, World> {
        world.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl BarSource for FixtureSource {
    fn name(&self) -> &'static str {
        "fixture"
    }

    fn start(&self, sink: EventSink) {
        let mut world = Self::lock(&self.world);
        let connection = match &world.snapshot.load {
            LoadState::Unavailable(reason) => Connection::Unavailable(reason.clone()),
            _ => Connection::Connected,
        };
        sink.send(BarEvent::Connection(connection));
        sink.send(BarEvent::Snapshot(Box::new(world.snapshot.clone())));
        world.sink = Some(sink.clone());
        if world.fixture == Fixture::Demo {
            let shared = self.world.clone();
            thread::Builder::new().name("fixture-demo".into()).spawn(move || demo_ticks(shared)).ok();
        }
    }

    fn perform(&self, id: ActionId, action: BarAction) {
        let world = self.world.clone();
        let delay = self.delay;
        let spawned = thread::Builder::new().name("fixture-action".into()).spawn(move || {
            simulate(&world, id, action, delay);
        });
        if spawned.is_err() {
            let sink = Self::lock(&self.world).sink.clone();
            if let Some(sink) = sink {
                sink.send(BarEvent::ActionFinished {
                    id,
                    outcome: Err(ActionError::new("Could not start the action.")),
                });
            }
        }
    }
}

/// Live memory for `--fixture demo`: small changes every two seconds, the
/// way the daemon pushes readings.
fn demo_ticks(world: Arc<Mutex<World>>) {
    let mut step: u64 = 0;
    loop {
        thread::sleep(Duration::from_secs(2));
        step += 1;
        let mut w = FixtureSource::lock(&world);
        let Some(sink) = w.sink.clone() else { return };
        let mut events = Vec::new();
        for sim in w.snapshot.simulators.iter_mut().filter(|s| s.is_booted()) {
            if let Some(memory) = &mut sim.memory {
                let wobble = [0u64, 3, 7, 2, 5, 1][(step as usize + sim.name.len()) % 6] * MB;
                let base = if sim.light.is_light_now() { LIGHT_BYTES } else { FULL_BYTES - 41 * MB };
                memory.bytes = base + wobble;
                sim.boot_age_secs = sim.boot_age_secs.map(|a| a + 2);
                events.push(BarEvent::Memory {
                    udid: sim.udid.clone(),
                    memory: Some(*memory),
                    boot_age_secs: sim.boot_age_secs,
                });
            }
        }
        let source = w.snapshot.savings.map(|s| s.source).unwrap_or(BaselineSource::Estimated);
        w.snapshot.savings = savings_for(&w.snapshot.simulators, source);
        events.push(BarEvent::Savings(w.snapshot.savings));
        drop(w);
        for e in events {
            if !sink.send(e) {
                return;
            }
        }
    }
}

fn simulate(world: &Mutex<World>, id: ActionId, action: BarAction, delay: Duration) {
    let send = |event: BarEvent| {
        let sink = FixtureSource::lock(world).sink.clone();
        if let Some(sink) = sink {
            sink.send(event);
        }
    };
    let pause = |d: Duration| {
        if !d.is_zero() {
            thread::sleep(d);
        }
    };

    match action {
        BarAction::Refresh => {
            let snapshot = FixtureSource::lock(world).snapshot.clone();
            send(BarEvent::Snapshot(Box::new(snapshot)));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::RefreshClaude => {
            let claude = FixtureSource::lock(world).snapshot.claude;
            send(BarEvent::Claude(claude));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::RunChecks => {
            let fixture = FixtureSource::lock(world).fixture;
            send(BarEvent::Checks(checking_checks()));
            pause(delay);
            send(BarEvent::Checks(fixture.checks()));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::CheckForUpdates => {
            pause(delay / 2);
            send(BarEvent::Update(fixture_update(world)));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::InstallUpdate => {
            send(BarEvent::ActionProgress { id, note: "Downloading and installing the new version…".into() });
            pause(delay * 2);
            send(BarEvent::Update(UpdateInfo { available: false, ..fixture_update(world) }));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::ConnectClaude => {
            for note in ["Looking for Claude Code", "Adding the fast-ios marketplace", "Installing the fast-ios plugin"]
            {
                send(BarEvent::ActionProgress { id, note: note.into() });
                pause(delay / 2);
            }
            send(BarEvent::ActionProgress { id, note: "Checking the plugin".into() });
            pause(delay / 3);
            FixtureSource::lock(world).snapshot.claude = ClaudeStatus::Connected;
            send(BarEvent::Claude(ClaudeStatus::Connected));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::SetHelper { on } => {
            pause(delay);
            let mut w = FixtureSource::lock(world);
            if let Some(conflict) = w.snapshot.helper.as_ref().and_then(|h| h.conflict.clone()).filter(|_| on) {
                drop(w);
                send(BarEvent::ActionFinished {
                    id,
                    outcome: Err(ActionError {
                        message: "Another tool already keeps simulators light.".into(),
                        next_step: Some(format!("Stop it with: launchctl bootout gui/$(id -u)/{}", conflict.label)),
                    }),
                });
                return;
            }
            let helper = HelperStatus { is_on: on, agent_installed: on, agent_loaded: on, conflict: None };
            w.snapshot.helper = Some(helper.clone());
            for sim in &mut w.snapshot.simulators {
                match (on, sim.is_booted(), sim.light) {
                    (true, false, LightStatus::Full) => make_light(sim, general_profile()),
                    (true, true, LightStatus::Full) => sim.light = LightStatus::FullUntilRestart,
                    (true, true, LightStatus::LightUntilRestart) => sim.light = LightStatus::Light,
                    (false, false, _) => make_full(sim),
                    (false, true, LightStatus::Light) => {
                        sim.light = LightStatus::LightUntilRestart;
                        sim.disabled_count = 0;
                        sim.off_groups.clear();
                        sim.kept.clear();
                    }
                    (false, true, LightStatus::FullUntilRestart) => sim.light = LightStatus::Full,
                    _ => {}
                }
            }
            let snapshot = w.snapshot.clone();
            drop(w);
            send(BarEvent::Helper(helper));
            send(BarEvent::Snapshot(Box::new(snapshot)));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::MakeLight { udid, profile } => {
            let chosen = match &profile {
                ProfileChoice::Last => FixtureSource::lock(world)
                    .snapshot
                    .default_profile
                    .clone()
                    .unwrap_or(ProfileInfo { name: "full".into(), app_path: None }),
                ProfileChoice::EverythingOff => ProfileInfo { name: "full".into(), app_path: None },
                ProfileChoice::ForApp(path) => {
                    pause(delay / 2);
                    let path = path.to_string_lossy().to_string();
                    if !path.ends_with(".app") && !path.contains("Products") {
                        send(BarEvent::ActionFinished {
                            id,
                            outcome: Err(ActionError {
                                message: "No simulator app in that folder.".into(),
                                next_step: Some("Build the app for a simulator first, then pick its .app.".into()),
                            }),
                        });
                        return;
                    }
                    let name = crate::model::file_name(&path);
                    let profile = ProfileInfo { name: format!("auto: {name}"), app_path: Some(path) };
                    FixtureSource::lock(world).snapshot.default_profile = Some(profile.clone());
                    send(BarEvent::DefaultProfile(Some(profile.clone())));
                    send(BarEvent::ActionProgress { id, note: "Making it light while it runs. No restart.".into() });
                    profile
                }
            };
            pause(delay);
            change_sim(world, &udid, |sim| {
                make_light(sim, chosen.clone());
                if sim.is_booted() {
                    sim.memory = Some(Memory { bytes: LIGHT_BYTES + 12 * MB, processes: 95 });
                }
            });
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::MakeFull { udid } => {
            pause(delay);
            change_sim(world, &udid, |sim| {
                make_full(sim);
                if sim.is_booted() {
                    sim.memory = None;
                    sim.boot_age_secs = Some(0);
                }
            });
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::Boot { udid } => {
            let fixture = FixtureSource::lock(world).fixture;
            pause(delay);
            if fixture == Fixture::Banner && udid.starts_with("2A7F") {
                send(BarEvent::ActionFinished {
                    id,
                    outcome: Err(ActionError::new("Unable to boot device because it cannot be located on disk.")),
                });
                return;
            }
            change_sim(world, &udid, |sim| {
                sim.state = SimState::Booted;
                sim.boot_age_secs = Some(0);
                sim.memory = None;
            });
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
            pause(delay * 2);
            change_sim(world, &udid, |sim| {
                if sim.is_booted() {
                    let light = sim.light.is_light_now();
                    sim.memory = Some(if light {
                        Memory { bytes: LIGHT_BYTES - 120 * MB, processes: 90 }
                    } else {
                        Memory { bytes: FULL_BYTES - 300 * MB, processes: 262 }
                    });
                    sim.boot_age_secs = Some(3);
                }
            });
        }
        BarAction::ShutDown { udid } => {
            pause(delay);
            change_sim(world, &udid, |sim| {
                sim.state = SimState::Shutdown;
                sim.memory = None;
                sim.boot_age_secs = None;
                if sim.light == LightStatus::LightUntilRestart {
                    make_full(sim);
                }
                if sim.light == LightStatus::FullUntilRestart {
                    make_light(sim, general_profile());
                }
            });
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
        BarAction::Delete { udid } => {
            pause(delay);
            let mut w = FixtureSource::lock(world);
            w.snapshot.simulators.retain(|s| s.udid != udid);
            let source = w.snapshot.savings.map(|s| s.source).unwrap_or(BaselineSource::Estimated);
            w.snapshot.savings = savings_for(&w.snapshot.simulators, source);
            let savings = w.snapshot.savings;
            drop(w);
            send(BarEvent::SimulatorRemoved { udid });
            send(BarEvent::Savings(savings));
            send(BarEvent::ActionFinished { id, outcome: Ok(()) });
        }
    }
}

/// `FASTIOS_LATEST_VERSION` as the newest release (for screenshots of
/// "Update to x.y.z"), else this version.
fn canned_release() -> String {
    std::env::var("FASTIOS_LATEST_VERSION")
        .ok()
        .map(|v| v.trim_start_matches('v').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// What a fixture's update check finds.
fn fixture_update(world: &Mutex<World>) -> UpdateInfo {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let latest = FixtureSource::lock(world).release.clone();
    UpdateInfo { available: latest != current, current, latest, installed_with: InstallMethod::App }
}

/// Changes one simulator, recomputes the saved figure and sends both, the
/// way the daemon reports a change.
fn change_sim(world: &Mutex<World>, udid: &str, change: impl FnOnce(&mut Simulator)) {
    let mut w = FixtureSource::lock(world);
    let Some(sim) = w.snapshot.simulators.iter_mut().find(|s| s.udid == udid) else { return };
    change(sim);
    let sim = sim.clone();
    let source = w.snapshot.savings.map(|s| s.source).unwrap_or(BaselineSource::Estimated);
    w.snapshot.savings = savings_for(&w.snapshot.simulators, source);
    let savings = w.snapshot.savings;
    let sink = w.sink.clone();
    drop(w);
    if let Some(sink) = sink {
        sink.send(BarEvent::Simulator(Box::new(sim)));
        sink.send(BarEvent::Savings(savings));
    }
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::*;
    use crate::source::channel;

    #[test]
    fn names_round_trip() {
        for f in Fixture::ALL {
            assert_eq!(Fixture::from_name(f.name()), Some(f));
        }
        assert_eq!(Fixture::from_name("nope"), None);
        assert!(Fixture::ChecksFail.is_onboarding());
        assert!(!Fixture::Sample.is_onboarding());
    }

    #[test]
    fn long_list_scrolls() {
        let long = Fixture::Long.snapshot();
        assert!(long.simulators.len() > 20);
        let mut udids: Vec<_> = long.simulators.iter().map(|s| s.udid.clone()).collect();
        udids.sort();
        udids.dedup();
        assert_eq!(udids.len(), long.simulators.len(), "unique ids");
    }

    #[test]
    fn swift_fixtures_keep_their_states() {
        assert_eq!(Fixture::Loading.snapshot().load, LoadState::Loading);
        let empty = Fixture::Empty.snapshot();
        assert_eq!(empty.load, LoadState::Loaded);
        assert!(empty.simulators.is_empty());
        match Fixture::Error.snapshot().load {
            LoadState::Failed(message) => assert!(message.contains("simctl")),
            other => panic!("unexpected {other:?}"),
        }
        assert!(Fixture::Banner.banner().is_some());
        assert!(Fixture::Sample.banner().is_none());
    }

    #[test]
    fn sample_savings_add_up() {
        let s = Fixture::Sample.snapshot();
        let savings = s.savings.expect("savings");
        assert_eq!(savings.count, 2);
        assert_eq!(savings.current, LIGHT_BYTES + 912 * MB);
        assert_eq!(savings.full, 2 * FULL_BYTES);
        assert_eq!(savings.saved, savings.full - savings.current);
        assert!(!savings.settling);
        assert!(Fixture::Settling.snapshot().savings.unwrap().settling);
        assert!(Fixture::Measuring.snapshot().savings.is_none());
    }

    #[test]
    fn turning_fixtures() {
        let s = Fixture::TurningFull.snapshot();
        assert!(!s.helper.as_ref().unwrap().is_on);
        assert!(s.simulators.iter().any(|s| s.light == LightStatus::LightUntilRestart));
        assert!(s.simulators.iter().filter(|s| !s.is_booted()).all(|s| s.light == LightStatus::Full));
        let s = Fixture::TurningLight.snapshot();
        assert!(s.simulators.iter().any(|s| s.light == LightStatus::FullUntilRestart));
        assert!(Fixture::Conflict.snapshot().helper.unwrap().conflict.is_some());
        assert!(Fixture::Paused.snapshot().helper.unwrap().is_paused());
    }

    #[test]
    fn checks() {
        assert!(Fixture::ChecksFail.checks().iter().any(|c| c.status == CheckStatus::Fail));
        assert!(Fixture::Finished.checks().iter().all(|c| c.status == CheckStatus::Ok));
        assert!(checking_checks().iter().all(|c| c.status == CheckStatus::Checking));
    }

    fn drain_until_finished(rx: &mut crate::source::EventStream, id: ActionId) -> Vec<BarEvent> {
        let mut seen = Vec::new();
        futures::executor::block_on(async {
            while let Some(e) = rx.next().await {
                let done = matches!(&e, BarEvent::ActionFinished { id: i, .. } if *i == id);
                seen.push(e);
                if done {
                    break;
                }
            }
        });
        seen
    }

    #[test]
    fn start_sends_connection_then_snapshot() {
        let source = FixtureSource::with_delay(Fixture::Sample, Duration::ZERO);
        let (sink, mut rx) = channel();
        source.start(sink);
        let first = futures::executor::block_on(rx.next()).unwrap();
        assert_eq!(first, BarEvent::Connection(Connection::Connected));
        let second = futures::executor::block_on(rx.next()).unwrap();
        assert!(matches!(second, BarEvent::Snapshot(_)));
    }

    #[test]
    fn offline_reports_unavailable() {
        let source = FixtureSource::with_delay(Fixture::Offline, Duration::ZERO);
        let (sink, mut rx) = channel();
        source.start(sink);
        let first = futures::executor::block_on(rx.next()).unwrap();
        assert!(matches!(first, BarEvent::Connection(Connection::Unavailable(_))));
    }

    #[test]
    fn make_full_changes_the_simulator_then_finishes() {
        let source = FixtureSource::with_delay(Fixture::Sample, Duration::ZERO);
        let (sink, mut rx) = channel();
        source.start(sink);
        let udid = Fixture::Sample.snapshot().simulators[0].udid.clone();
        source.perform(ActionId(7), BarAction::MakeFull { udid: udid.clone() });
        let events = drain_until_finished(&mut rx, ActionId(7));
        let changed = events.iter().find_map(|e| match e {
            BarEvent::Simulator(s) if s.udid == udid => Some(s.clone()),
            _ => None,
        });
        assert_eq!(changed.unwrap().light, LightStatus::Full);
        assert!(matches!(events.last(), Some(BarEvent::ActionFinished { outcome: Ok(()), .. })));
    }

    #[test]
    fn helper_off_turns_stopped_simulators_full() {
        let source = FixtureSource::with_delay(Fixture::Sample, Duration::ZERO);
        let (sink, mut rx) = channel();
        source.start(sink);
        source.perform(ActionId(1), BarAction::SetHelper { on: false });
        let events = drain_until_finished(&mut rx, ActionId(1));
        let snapshot = events
            .iter()
            .rev()
            .find_map(|e| match e {
                BarEvent::Snapshot(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap();
        assert!(!snapshot.helper.unwrap().is_on);
        assert!(snapshot.simulators.iter().filter(|s| !s.is_booted()).all(|s| s.light == LightStatus::Full));
        assert!(snapshot.simulators.iter().any(|s| s.light == LightStatus::LightUntilRestart));
    }

    #[test]
    fn conflict_refuses_turning_on() {
        let source = FixtureSource::with_delay(Fixture::Conflict, Duration::ZERO);
        let (sink, mut rx) = channel();
        source.start(sink);
        source.perform(ActionId(2), BarAction::SetHelper { on: true });
        let events = drain_until_finished(&mut rx, ActionId(2));
        match events.last() {
            Some(BarEvent::ActionFinished { outcome: Err(e), .. }) => assert!(e.next_step.is_some()),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn connect_claude_reports_progress() {
        let source = FixtureSource::with_delay(Fixture::Sample, Duration::ZERO);
        let (sink, mut rx) = channel();
        source.start(sink);
        source.perform(ActionId(3), BarAction::ConnectClaude);
        let events = drain_until_finished(&mut rx, ActionId(3));
        assert!(events.iter().any(|e| matches!(e, BarEvent::ActionProgress { .. })));
        assert!(events.contains(&BarEvent::Claude(ClaudeStatus::Connected)));
    }

    #[test]
    fn light_for_app_remembers_the_profile() {
        let source = FixtureSource::with_delay(Fixture::Sample, Duration::ZERO);
        let (sink, mut rx) = channel();
        source.start(sink);
        let udid = Fixture::Sample.snapshot().simulators[3].udid.clone();
        let path = std::path::PathBuf::from("/tmp/Other.app");
        source.perform(ActionId(4), BarAction::MakeLight { udid, profile: ProfileChoice::ForApp(path) });
        let events = drain_until_finished(&mut rx, ActionId(4));
        let profile = events.iter().find_map(|e| match e {
            BarEvent::DefaultProfile(p) => p.clone(),
            _ => None,
        });
        assert_eq!(profile.unwrap().name, "auto: Other.app");
    }
}
