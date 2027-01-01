//! The client of `fiosd`, the fast-ios daemon, over its Unix socket.
//!
//! It speaks `fios-proto` through `fios_daemon::client::Client`: one
//! connection carries the handshake (`kind: bar`), a subscription to every
//! event (with the world snapshot, so the list draws at once) and the
//! requests for actions. Requests run as local tasks, so a long Start never
//! holds up events.
//!
//! The first `Snapshot` comes from `status` (the CLI's `status --json`) and
//! `savings`, joined with the subscription's world view (light now, leases,
//! memory) and what only this Mac's files say (which labels are off, for
//! "What's turned off"). Events then patch single rows; events that change
//! more than a row can say (a slim, a boot, a lag) also schedule a fresh
//! `status`, debounced, which arrives as a new `Snapshot`.
//!
//! [`DaemonSource`] is the daemon alone (it shows "not running" while there
//! is none); the app uses [`super::auto::AutoSource`], which falls back to
//! direct mode, except under `FASTIOS_DAEMON=require`, where it behaves as
//! [`DaemonSource`].

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use fios_daemon::client::{Backoff, Client, ClientOptions, DaemonPolicy, NoDaemon, Subscription};
use fios_proto::event::{Event, EventEnvelope};
use fios_proto::handshake::{ClientInfo, ClientKind};
use fios_proto::request::*;
use fios_proto::view::SimulatorView;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::rows::{self, DaemonRow, StatusDoc, StatusRow};
use super::worker::{Command, Commands, Worker, spawn_task, wait_for_start};
use super::{ActionError, ActionId, BarAction, BarEvent, BarSource, Connection, EventSink, ProfileChoice, local};
use crate::model::{LeaseInfo, LightStatus, LoadState, Memory, Repair, SimState, Simulator, Snapshot};

/// The daemon's socket: `FASTIOS_SOCKET`, else `fiosd.sock` in the state
/// folder (`FASTIOS_STATE_DIR`, else `~/Library/Application Support/fast-ios`).
pub fn socket_path() -> PathBuf {
    fios_host::paths::daemon_socket()
}

/// How the bar introduces itself.
pub fn client_options(socket: PathBuf) -> ClientOptions {
    let mut client = ClientInfo::new("FastIOSBar", fios_proto::BINARY_VERSION, ClientKind::Bar);
    client.process = Some(fios_host::process::current());
    ClientOptions::new(client).at(socket).policy(DaemonPolicy::Auto)
}

/// A [`BarSource`] backed by `fiosd` only.
pub struct DaemonSource {
    worker: Worker,
}

impl DaemonSource {
    /// The daemon at [`socket_path`].
    pub fn new() -> Self {
        Self::at(socket_path())
    }

    /// The daemon at `socket`.
    pub fn at(socket: PathBuf) -> Self {
        let opts = client_options(socket);
        Self { worker: Worker::spawn("fiosd-client", None, move |commands| run(opts, commands)) }
    }
}

impl Default for DaemonSource {
    fn default() -> Self {
        Self::new()
    }
}

impl BarSource for DaemonSource {
    fn name(&self) -> &'static str {
        "fiosd"
    }

    fn start(&self, sink: EventSink) {
        self.worker.start(sink);
    }

    fn perform(&self, id: ActionId, action: BarAction) {
        self.worker.perform(id, action);
    }

    fn stop(&self) {
        self.worker.stop();
    }
}

/// Connect, run a session, and reconnect with backoff, forever. Never
/// works without the daemon: while it is away the list area says why and
/// simulator actions are refused.
pub(crate) async fn run(opts: ClientOptions, mut commands: Commands) {
    let Some(sink) = wait_for_start(&mut commands).await else { return };
    sink.send(BarEvent::Connection(Connection::Connecting));
    let mut backoff = Backoff::new(Duration::from_millis(500), Duration::from_secs(10));
    loop {
        match Client::connect(&opts).await {
            Ok(client) => {
                backoff.reset();
                match session(client, &sink, &mut commands).await {
                    SessionEnd::Stop => return,
                    SessionEnd::Disconnected(reason) => {
                        tracing::info!("fiosd connection ended: {reason}");
                        sink.send(BarEvent::Connection(Connection::Unavailable(reason)));
                    }
                }
            }
            Err(no) => {
                tracing::debug!("fiosd not reachable: {}", no.detail);
                sink.send(BarEvent::Connection(Connection::Unavailable(unreachable_reason(&no))));
            }
        }
        let wait = tokio::time::sleep(backoff.next_delay());
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                command = commands.recv() => match command {
                    Some(Command::Perform(id, action)) if local::handles(&action) => {
                        spawn_task(local::perform(sink.clone(), id, action));
                    }
                    Some(Command::Perform(id, action)) => refuse(&sink, id, &action),
                    Some(Command::Start(_)) => {}
                    Some(Command::Stop) | None => return,
                },
            }
        }
        if sink.is_closed() {
            return;
        }
    }
}

fn refuse(sink: &EventSink, id: ActionId, action: &BarAction) {
    tracing::debug!("refusing {action:?}: no daemon");
    sink.send(BarEvent::ActionFinished {
        id,
        outcome: Err(ActionError {
            message: "fast-ios is not running.".into(),
            next_step: Some("Run `fast-ios on` in Terminal, then try again.".into()),
        }),
    });
}

/// Why the daemon cannot be used, in words for the list area.
pub fn unreachable_reason(no: &NoDaemon) -> String {
    use fios_daemon::client::NoDaemonReason as R;
    match no.reason {
        R::NotInstalled | R::NotRunning | R::Disabled => {
            "fiosd is not running, so there is nothing to read the simulators from.".into()
        }
        R::Incompatible => format!("This menu bar app and fiosd are different versions: {}", no.detail),
        R::Timeout | R::Failed => format!("Could not reach fiosd: {}", no.detail),
    }
}

/// How a session ended.
pub(crate) enum SessionEnd {
    /// The app asked to stop.
    Stop,
    /// The daemon went away; the text says why.
    Disconnected(String),
}

/// The request an action becomes. None for actions that are not requests.
pub fn request_for(action: &BarAction) -> Option<Request> {
    Some(match action {
        BarAction::MakeLight { udid, profile } => {
            let mut p = SlimParams { simulator: udid.clone(), restart: true, ..Default::default() };
            match profile {
                ProfileChoice::Last => {}
                ProfileChoice::EverythingOff => p.full = true,
                ProfileChoice::ForApp(path) => p.app = Some(path.to_string_lossy().into_owned()),
            }
            Request::Slim(p)
        }
        BarAction::MakeFull { udid } => Request::Off(OffParams { simulator: udid.clone(), ..Default::default() }),
        BarAction::Boot { udid } => Request::Boot(BootParams { simulator: udid.clone(), device_set: None }),
        BarAction::ShutDown { udid } => Request::Shutdown(ShutdownParams { simulator: udid.clone(), device_set: None }),
        _ => return None,
    })
}

/// A failed request, for the banner: the daemon's FiosError body, with its
/// `nextStep`.
pub fn action_error(e: &fios_core::FiosError) -> ActionError {
    let body = fios_proto::ErrorBody::from(e);
    ActionError { message: body.message.clone(), next_step: body.next_step().map(String::from) }
}

/// How long after a structural event the full `status` is read again.
const RESYNC_DEBOUNCE: Duration = Duration::from_millis(250);
/// After an action succeeds, the daemon re-scans; this gives the scan time
/// to land before the list is read again (the spinner stays meanwhile).
const SETTLE_AFTER_ACTION: Duration = Duration::from_millis(300);

/// What the session knows: the last `status`, the world view, and the rows
/// last sent to the app.
#[derive(Default)]
struct Mirror {
    status: Vec<StatusRow>,
    views: HashMap<String, SimulatorView>,
    leases: HashMap<String, LeaseInfo>,
    repairs: HashMap<String, Repair>,
    rows: Vec<Simulator>,
    device_set: Option<String>,
}

impl Mirror {
    fn row_mut(&mut self, udid: &str) -> Option<&mut Simulator> {
        self.rows.iter_mut().find(|r| r.udid.eq_ignore_ascii_case(udid))
    }
}

/// Labels that are off in a simulator's overrides on disk (a file read).
fn disk_labels(udid: &str) -> BTreeSet<String> {
    fios_sim::disabled_store::disabled_labels(udid)
        .into_iter()
        .filter(|l| fios_core::catalog::is_slimmable(l))
        .collect()
}

async fn boot_ages(udids: &[String]) -> HashMap<String, u64> {
    fios_sim::measure::boot_age(udids).await.into_iter().map(|(u, s)| (u, s as u64)).collect()
}

/// A connected session: subscribe, read everything, then follow events
/// and run actions until the daemon goes away or the app stops.
pub(crate) async fn session(client: Client, sink: &EventSink, commands: &mut Commands) -> SessionEnd {
    tracing::info!(connection = client.welcome().connection, version = %client.welcome().daemon_version, "connected to fiosd");
    let mut sub: Subscription = match client.subscribe(SubscribeParams { snapshot: true, ..Default::default() }).await {
        Ok(s) => s,
        Err(e) => return SessionEnd::Disconnected(format!("fiosd refused the event stream: {e}")),
    };
    sink.send(BarEvent::Connection(Connection::Connected));
    let mut mirror = Mirror::default();
    if let Some(world) = sub.info.snapshot.take() {
        mirror.views = world.simulators.into_iter().map(|v| (v.udid.clone(), v)).collect();
        mirror.leases = world.leases.iter().map(|l| (l.lease.udid.clone(), rows::lease_from_view(l))).collect();
    }
    if let Err(e) = resync(&client, &mut mirror, sink).await {
        if client.is_closed() {
            return SessionEnd::Disconnected(e);
        }
        sink.send(BarEvent::LoadFailed(e));
    }

    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<(ActionId, Result<(), ActionError>, bool)>();
    let mut resync_at: Option<Instant> = None;
    loop {
        let wake = resync_at.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Perform(id, action)) => {
                    if local::handles(&action) {
                        spawn_task(local::perform(sink.clone(), id, action));
                    } else if action == BarAction::Refresh {
                        let _ = done_tx.send((id, Ok(()), true));
                    } else if let BarAction::Delete { udid } = action {
                        // fiosd has no delete request: simctl deletes it here,
                        // in the daemon's device set, and the daemon's next
                        // scan drops it.
                        spawn_task(delete_here(mirror.device_set.clone(), done_tx.clone(), id, udid));
                    } else if let Some(request) = request_for(&action) {
                        spawn_task(run_request(client.clone(), sink.clone(), done_tx.clone(), id, request));
                    }
                }
                Some(Command::Start(_)) => {}
                Some(Command::Stop) | None => return SessionEnd::Stop,
            },
            envelope = sub.next() => match envelope {
                Some(env) => {
                    if apply(&env, &mut mirror, sink).await {
                        resync_at = Some(Instant::now() + RESYNC_DEBOUNCE);
                    }
                    if matches!(env.event, Event::MemorySample { .. }) {
                        read_savings(&client, sink).await;
                    }
                }
                None => return SessionEnd::Disconnected("fiosd closed the connection.".into()),
            },
            Some((id, outcome, refresh)) = done_rx.recv() => {
                if refresh {
                    resync_at = None;
                    if let Err(e) = resync(&client, &mut mirror, sink).await {
                        tracing::debug!("resync after an action: {e}");
                    }
                }
                sink.send(BarEvent::ActionFinished { id, outcome });
            },
            _ = tokio::time::sleep_until(wake), if resync_at.is_some() => {
                resync_at = None;
                if let Err(e) = resync(&client, &mut mirror, sink).await {
                    tracing::debug!("resync: {e}");
                }
            },
        }
    }
}

/// Deletes a simulator in this process. The session sends `ActionFinished`
/// (after reading the list again on success).
async fn delete_here(
    device_set: Option<String>,
    done: mpsc::UnboundedSender<(ActionId, Result<(), ActionError>, bool)>,
    id: ActionId,
    udid: String,
) {
    let result = fios_sim::simctl::with_device_set(device_set, fios_sim::simctl::delete_device(&udid)).await;
    match result {
        Ok(()) => {
            tokio::time::sleep(SETTLE_AFTER_ACTION).await;
            let _ = done.send((id, Ok(()), true));
        }
        Err(e) => {
            tracing::info!(%udid, "delete failed: {e}");
            let _ = done.send((id, Err(action_error(&e)), false));
        }
    }
}

/// Runs one request, passing its progress lines on as the busy note. The
/// session sends `ActionFinished` (after reading the list again on success).
async fn run_request(
    client: Client,
    sink: EventSink,
    done: mpsc::UnboundedSender<(ActionId, Result<(), ActionError>, bool)>,
    id: ActionId,
    request: Request,
) {
    let method = request.method();
    let result = client
        .request_with_progress(request, |p| {
            if let Some(note) = p.message.filter(|m| !m.trim().is_empty()) {
                sink.send(BarEvent::ActionProgress { id, note });
            }
        })
        .await;
    match result {
        Ok(_) => {
            tokio::time::sleep(SETTLE_AFTER_ACTION).await;
            let _ = done.send((id, Ok(()), true));
        }
        Err(e) => {
            tracing::info!(method, "request failed: {e}");
            let _ = done.send((id, Err(action_error(&e)), false));
        }
    }
}

/// `status` and `savings`, joined with the world view and this Mac's files,
/// sent as one `Snapshot`.
async fn resync(client: &Client, mirror: &mut Mirror, sink: &EventSink) -> Result<(), String> {
    let output = client.status(StatusParams::default()).await.map_err(|e| e.to_string())?;
    let doc = StatusDoc::parse(&output.0)?;
    let savings = match client.request(Request::Savings(SavingsParams::default())).await {
        Ok(r) => r.output().and_then(|o| rows::savings_from_output(&o.0)),
        Err(e) => {
            tracing::debug!("savings: {e}");
            None
        }
    };
    let state = fios_sim::state_store::load();
    let booted: Vec<String> = doc.simulators.iter().filter(|s| s.state == "Booted").map(|s| s.udid.clone()).collect();
    let ages = boot_ages(&booted).await;
    fios_sim::simctl::load_device_type_names().await;
    mirror.rows = doc
        .simulators
        .iter()
        .map(|s| {
            DaemonRow {
                status: s,
                view: mirror.views.get(&s.udid),
                lease: mirror.leases.get(&s.udid).cloned(),
                labels: disk_labels(&s.udid),
                boot_age_secs: ages.get(&s.udid).copied(),
                last_repair: mirror.repairs.get(&s.udid).cloned(),
                state: &state,
            }
            .build()
        })
        .collect();
    mirror.status = doc.simulators;
    mirror.device_set = doc.device_set;
    let snapshot = Snapshot {
        load: LoadState::Loaded,
        simulators: mirror.rows.clone(),
        savings,
        helper: Some(local::helper_status().await),
        default_profile: rows::default_profile(&state),
        device_set: mirror.device_set.clone().map(PathBuf::from),
        claude: crate::model::ClaudeStatus::Checking,
        slimmable_total: fios_core::catalog::slimmable().len() as u32,
    };
    sink.send(BarEvent::Snapshot(Box::new(snapshot)));
    Ok(())
}

async fn read_savings(client: &Client, sink: &EventSink) {
    match client.request(Request::Savings(SavingsParams::default())).await {
        Ok(r) => {
            sink.send(BarEvent::Savings(r.output().and_then(|o| rows::savings_from_output(&o.0))));
        }
        Err(e) => tracing::debug!("savings: {e}"),
    }
}

/// A row for a simulator only the world view knows yet.
fn row_from_view(v: &SimulatorView, mirror: &Mirror) -> Simulator {
    let status = rows::status_from_view(v);
    let state = fios_sim::state_store::load();
    DaemonRow {
        status: &status,
        view: Some(v),
        lease: mirror.leases.get(&v.udid).cloned(),
        labels: disk_labels(&v.udid),
        boot_age_secs: None,
        last_repair: mirror.repairs.get(&v.udid).cloned(),
        state: &state,
    }
    .build()
}

/// Applies one event: patches the row it is about and tells the app.
/// Returns true when the full list should be read again.
async fn apply(env: &EventEnvelope, mirror: &mut Mirror, sink: &EventSink) -> bool {
    let send_row = |mirror: &mut Mirror, udid: &str| {
        if let Some(row) = mirror.row_mut(udid) {
            sink.send(BarEvent::Simulator(Box::new(row.clone())));
        }
    };
    match &env.event {
        Event::SimulatorAppeared { simulator } | Event::SimulatorChanged { simulator } => {
            mirror.views.insert(simulator.udid.clone(), simulator.clone());
            let fresh = row_from_view(simulator, mirror);
            match mirror.row_mut(&simulator.udid) {
                Some(row) => {
                    // Keep what the view does not carry (profile, repair, boot age).
                    row.name = fresh.name;
                    row.state = fresh.state;
                    row.light = fresh.light;
                    row.from_pool = fresh.from_pool;
                    row.disabled_count = fresh.disabled_count;
                    if fresh.memory.is_some() || !row.is_booted() {
                        row.memory = if row.is_booted() { fresh.memory } else { None };
                    }
                }
                None => mirror.rows.push(fresh),
            }
            send_row(mirror, &simulator.udid);
            true
        }
        Event::SimulatorRemoved { udid, .. } => {
            mirror.views.remove(udid);
            mirror.rows.retain(|r| !r.udid.eq_ignore_ascii_case(udid));
            sink.send(BarEvent::SimulatorRemoved { udid: udid.clone() });
            false
        }
        Event::SimulatorBooted { udid, .. } => {
            if let Some(row) = mirror.row_mut(udid) {
                row.state = SimState::Booted;
                // A fresh start runs with the set it was made to start with.
                row.light = if row.has_light_settings() { LightStatus::Light } else { LightStatus::Full };
                row.boot_age_secs = Some(0);
            }
            send_row(mirror, udid);
            true
        }
        Event::SimulatorShutDown { udid, .. } | Event::SimulatorCrashed { udid, .. } => {
            if let Some(row) = mirror.row_mut(udid) {
                row.state = SimState::Shutdown;
                row.light = if row.has_light_settings() { LightStatus::Light } else { LightStatus::Full };
                row.memory = None;
                row.boot_age_secs = None;
            }
            send_row(mirror, udid);
            true
        }
        Event::SimulatorSlimmed { udid, profile, disabled, live, .. } => {
            if let Some(row) = mirror.row_mut(udid) {
                row.disabled_count = *disabled as u32;
                row.profile = Some(crate::model::ProfileInfo { name: profile.clone(), app_path: None });
                row.light = if !row.is_booted() || *live { LightStatus::Light } else { LightStatus::FullUntilRestart };
            }
            send_row(mirror, udid);
            true
        }
        Event::SimulatorMadeFull { udid, running } => {
            if let Some(row) = mirror.row_mut(udid) {
                row.light = if *running { LightStatus::LightUntilRestart } else { LightStatus::Full };
                if !*running {
                    row.disabled_count = 0;
                    row.off_groups.clear();
                    row.kept.clear();
                }
            }
            send_row(mirror, udid);
            true
        }
        Event::Repair { udid, bundle_identifier, outcome, label, repair_ms, why, .. } => {
            let Some(repair) =
                rows::repair(*outcome, bundle_identifier, label.as_deref(), *repair_ms, Some(env.at), why.as_deref())
            else {
                return false;
            };
            mirror.repairs.insert(udid.clone(), repair.clone());
            let labels = disk_labels(udid);
            if let Some(row) = mirror.row_mut(udid) {
                row.repair_still_on = rows::repair_still_on(&repair, &labels);
                row.last_repair = Some(repair);
            }
            send_row(mirror, udid);
            false
        }
        Event::LeaseAcquired { udid, owner, expires_at, .. } => {
            let lease = LeaseInfo { owner: owner.clone(), since: env.at, expires_at: *expires_at };
            mirror.leases.insert(udid.clone(), lease.clone());
            // Only pool simulators are leased. The view may be older than
            // the lease, and is what the row is built from once it ends.
            if let Some(view) = mirror.views.get_mut(udid) {
                view.from_pool = true;
            }
            if let Some(row) = mirror.row_mut(udid) {
                row.from_pool = true;
                row.lease = Some(lease.clone());
            }
            sink.send(BarEvent::Lease { udid: udid.clone(), lease: Some(lease) });
            false
        }
        Event::LeaseReleased { udid, .. } => {
            mirror.leases.remove(udid);
            if let Some(row) = mirror.row_mut(udid) {
                row.lease = None;
            }
            sink.send(BarEvent::Lease { udid: udid.clone(), lease: None });
            false
        }
        Event::LeaseRenewed { udid, expires_at } => match mirror.leases.get_mut(udid) {
            Some(lease) => {
                lease.expires_at = *expires_at;
                let lease = lease.clone();
                if let Some(row) = mirror.row_mut(udid) {
                    row.lease = Some(lease.clone());
                }
                sink.send(BarEvent::Lease { udid: udid.clone(), lease: Some(lease) });
                false
            }
            // A lease this session never saw start: read everything.
            None => true,
        },
        Event::MemorySample { simulators, .. } => {
            let udids: Vec<String> = simulators.iter().map(|s| s.udid.clone()).collect();
            let ages = boot_ages(&udids).await;
            for s in simulators {
                let memory = Memory { bytes: s.bytes.max(0) as u64, processes: s.processes };
                let age = ages.get(&s.udid).copied();
                if let Some(row) = mirror.row_mut(&s.udid) {
                    row.memory = Some(memory);
                    row.boot_age_secs = age.or(row.boot_age_secs);
                }
                let boot_age_secs = mirror.row_mut(&s.udid).and_then(|r| r.boot_age_secs);
                sink.send(BarEvent::Memory { udid: s.udid.clone(), memory: Some(memory), boot_age_secs });
            }
            false
        }
        Event::Lagged { missed } => {
            tracing::info!(missed, "fell behind fiosd's events; reading everything again");
            true
        }
        // Nothing the bar shows: the pool's settings, queued lease calls,
        // app crashes and the helper's log lines. The world diff reports the
        // simulators a pool change boots or stops.
        Event::PoolChanged { .. }
        | Event::LeaseQueued { .. }
        | Event::AppCrashed { .. }
        | Event::Log { .. }
        | Event::DaemonStarted { .. }
        | Event::DaemonStopping { .. }
        | Event::Unknown => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_become_requests() {
        let u = || "U".to_string();
        let slim = request_for(&BarAction::MakeLight { udid: u(), profile: ProfileChoice::EverythingOff }).unwrap();
        assert!(matches!(slim, Request::Slim(SlimParams { full: true, restart: true, .. })));
        let app = request_for(&BarAction::MakeLight { udid: u(), profile: ProfileChoice::ForApp("/x/My.app".into()) });
        assert!(
            matches!(app, Some(Request::Slim(SlimParams { app: Some(ref a), full: false, .. })) if a == "/x/My.app")
        );
        assert!(matches!(request_for(&BarAction::MakeFull { udid: u() }), Some(Request::Off(_))));
        assert!(matches!(request_for(&BarAction::Boot { udid: u() }), Some(Request::Boot(_))));
        assert!(matches!(request_for(&BarAction::ShutDown { udid: u() }), Some(Request::Shutdown(_))));
        assert!(request_for(&BarAction::Refresh).is_none());
        assert!(request_for(&BarAction::Delete { udid: u() }).is_none());
        assert!(request_for(&BarAction::SetHelper { on: true }).is_none());
    }

    #[test]
    fn errors_keep_the_next_step() {
        let e = fios_core::FiosError::with_next_step("memory_pressure", "No memory", "Stop a simulator");
        let a = action_error(&e);
        assert_eq!(a.message, "No memory");
        assert_eq!(a.next_step.as_deref(), Some("Stop a simulator"));
    }
}
