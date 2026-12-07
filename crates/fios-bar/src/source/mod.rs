//! Where the bar's data comes from, and where its actions go.
//!
//! A [`BarSource`] pushes [`BarEvent`]s into an [`EventSink`] from any
//! thread, and takes [`BarAction`]s from the UI. The app drains the matching
//! [`EventStream`] on GPUI's main thread (a `cx.spawn` task) and applies each
//! event to its entities, so a source never touches GPUI and never blocks it.
//!
//! Sources:
//! - [`fixture::FixtureSource`]: canned states for screenshots and tests,
//!   with simulated actions (`--fixture`).
//! - [`daemon::DaemonSource`]: the client of `fiosd` over its Unix socket
//!   (`fios-proto`, through `fios_daemon::client`).
//! - [`direct::DirectSource`]: no daemon; reads and changes simulators with
//!   the engine crates in this process, polling every 5 seconds as the
//!   Swift app did.
//! - [`auto::AutoSource`]: what the app uses. The daemon when it answers,
//!   else direct mode, switching to the daemon as soon as it appears and
//!   back to direct mode when it goes away. `FASTIOS_DAEMON=require` makes
//!   it the daemon alone, as [`daemon::DaemonSource`].
//!
//! The non-fixture sources run on a thread of their own with a
//! current-thread tokio runtime ([`worker`]). What is not simulator work
//! (the helper switch, Claude Code, the Mac check) is the same in every
//! mode and lives in [`local`]; [`rows`] turns engine and protocol data
//! into the view model.

pub mod auto;
pub mod daemon;
pub mod direct;
pub mod fixture;
pub mod local;
pub mod rows;
mod worker;

use std::path::PathBuf;

use futures::channel::mpsc;

use crate::model::{
    ClaudeStatus, HelperStatus, LeaseInfo, Memory, ProfileInfo, Savings, SetupCheck, Simulator, Snapshot, UpdateInfo,
};

/// Identifies one action so its progress and outcome can be matched to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActionId(pub u64);

/// Which set of services "Make Light" applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileChoice {
    /// The set fast-ios last read from an app, else every optional service
    /// off (the Make Light button).
    Last,
    /// Every optional service off.
    EverythingOff,
    /// Read this app (a `.app`, its Build/Products folder or the project
    /// folder), remember its set as the default and apply it.
    ForApp(PathBuf),
}

/// Something the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BarAction {
    /// `fast-ios slim`: turn optional services off.
    MakeLight {
        /// The simulator.
        udid: String,
        /// Which services.
        profile: ProfileChoice,
    },
    /// `fast-ios off <udid>`: every service back on.
    MakeFull {
        /// The simulator.
        udid: String,
    },
    /// Boot and wait until it is up.
    Boot {
        /// The simulator.
        udid: String,
    },
    /// Shut down and wait until it is down.
    ShutDown {
        /// The simulator.
        udid: String,
    },
    /// Delete the simulator with its apps and data (`simctl delete`),
    /// stopping it first when it runs.
    Delete {
        /// The simulator.
        udid: String,
    },
    /// "Keep simulators light": `fast-ios on` / `fast-ios off`.
    SetHelper {
        /// On or off.
        on: bool,
    },
    /// Install the fast-ios plugin into Claude Code.
    ConnectClaude,
    /// Look for Claude Code and the plugin again.
    RefreshClaude,
    /// The onboarding's Mac check (`fast-ios doctor`, first launch checks,
    /// the simulator count).
    RunChecks,
    /// Read everything again now (Try Again, panel opened).
    Refresh,
    /// `fast-ios update --check --json`: is a newer release out?
    CheckForUpdates,
    /// `fast-ios update`, detached from the app: the install script quits
    /// the app and opens the new one; after a Homebrew update the app opens
    /// the new copy itself ([`BarEvent::Relaunch`]).
    InstallUpdate,
}

impl BarAction {
    /// The simulator the action is about, if any.
    pub fn udid(&self) -> Option<&str> {
        match self {
            BarAction::MakeLight { udid, .. }
            | BarAction::MakeFull { udid }
            | BarAction::Boot { udid }
            | BarAction::ShutDown { udid }
            | BarAction::Delete { udid } => Some(udid),
            _ => None,
        }
    }
}

/// Why an action failed, in words for the person reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionError {
    /// What went wrong.
    pub message: String,
    /// What to do about it, when there is something.
    pub next_step: Option<String>,
}

impl ActionError {
    /// An error without a next step.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), next_step: None }
    }
}

/// Whether the source is connected to the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    /// Trying to connect.
    Connecting,
    /// Connected; events flow.
    Connected,
    /// No daemon: the bar reads the simulators itself, as the Swift app did.
    Direct,
    /// The daemon cannot be reached; the text says why.
    Unavailable(String),
}

/// Something that changed. Sources push these; the app applies them.
#[derive(Debug, Clone, PartialEq)]
pub enum BarEvent {
    /// The connection to the daemon changed.
    Connection(Connection),
    /// Everything, at once (on connect, or when many things changed).
    Snapshot(Box<Snapshot>),
    /// One simulator was added or changed (boot, shutdown, slim, repair).
    Simulator(Box<Simulator>),
    /// A simulator was deleted.
    SimulatorRemoved {
        /// The simulator.
        udid: String,
    },
    /// A new memory reading for a running simulator.
    Memory {
        /// The simulator.
        udid: String,
        /// `None` when it stopped or could not be measured.
        memory: Option<Memory>,
        /// Seconds since boot.
        boot_age_secs: Option<u64>,
    },
    /// The saved figure changed.
    Savings(Option<Savings>),
    /// A lease started, ended or was renewed.
    Lease {
        /// The simulator.
        udid: String,
        /// The lease, or `None` when it ended.
        lease: Option<LeaseInfo>,
    },
    /// The helper was turned on or off, paused, or another tool appeared.
    Helper(HelperStatus),
    /// The set Make Light uses changed.
    DefaultProfile(Option<ProfileInfo>),
    /// Claude Code or its plugin changed.
    Claude(ClaudeStatus),
    /// Results of [`BarAction::RunChecks`] (all of them, each time).
    Checks(Vec<SetupCheck>),
    /// An action moved on to its next step ("Reading the app.").
    ActionProgress {
        /// The action.
        id: ActionId,
        /// What it does now.
        note: String,
    },
    /// An action finished. Sources send the changes it made (as
    /// `Simulator`, `Helper`, ... events) before this.
    ActionFinished {
        /// The action.
        id: ActionId,
        /// How it went.
        outcome: Result<(), ActionError>,
    },
    /// Reading the simulators failed (simctl did not answer).
    LoadFailed(String),
    /// What the last update check found.
    Update(UpdateInfo),
    /// The update installed a new copy of the app here: open it and quit.
    Relaunch(PathBuf),
}

/// The sending half of the event channel. Cheap to clone, `Send`.
#[derive(Debug, Clone)]
pub struct EventSink(mpsc::UnboundedSender<BarEvent>);

impl EventSink {
    /// Sends an event. Returns false once the app has gone away.
    pub fn send(&self, event: BarEvent) -> bool {
        self.0.unbounded_send(event).is_ok()
    }

    /// True once the receiving side was dropped.
    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// The receiving half: a `futures::Stream` of events.
pub type EventStream = mpsc::UnboundedReceiver<BarEvent>;

/// A new event channel.
pub fn channel() -> (EventSink, EventStream) {
    let (tx, rx) = mpsc::unbounded();
    (EventSink(tx), rx)
}

/// The bar's data source and action target.
///
/// Implementations must not block the caller: `start` and `perform` are
/// called on GPUI's main thread. Do the work on a thread of your own and
/// report through the sink.
pub trait BarSource: Send + Sync + 'static {
    /// A short name for logs ("fixture", "fiosd").
    fn name(&self) -> &'static str;

    /// Begins pushing events into `sink`. Called once.
    fn start(&self, sink: EventSink);

    /// Starts an action. Report its steps with `ActionProgress` and its end
    /// with exactly one `ActionFinished` carrying the same `id`.
    fn perform(&self, id: ActionId, action: BarAction);

    /// Stops background work (the app is quitting). Optional.
    fn stop(&self) {}
}
