//! Direct mode: no daemon. The bar reads and changes simulators with the
//! engine crates in this process, exactly as the Swift app's `BarModel` did
//! through FastIOSCore: `simctl list` every 5 seconds, state.json, the
//! overrides on disk, each running simulator's own launchd list, memory and
//! boot age, savings from the stock baselines, leases.json and
//! repairs.jsonl. Actions run `slim`, `off`, boot and shut down in-process
//! and read the list again before they report the end, so a row never shows
//! the state from before the action.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fios_core::model::{Lease, LeaseState, SimDevice, SlimProfile};
use fios_core::{FiosError, catalog};
use fios_daemon::client::{Client, ClientOptions};
use fios_host::shell::Spawner;
use fios_proto::event::RepairOutcome;
use fios_sim::savings::{self, Observation};
use fios_sim::{measure, pending_light, simctl, slimmer, state_store};
use serde::Deserialize;

use super::rows;
use super::worker::{Command, Commands, Worker, spawn_task, wait_for_start};
use super::{ActionError, ActionId, BarAction, BarEvent, BarSource, Connection, EventSink, ProfileChoice, local};
use crate::model::{
    ClaudeStatus, DeviceKind, HelperStatus, LeaseInfo, LightStatus, LoadState, Memory, Repair, SimState, Simulator,
    Snapshot,
};

/// How often the list is read (Swift's poller).
pub const POLL: Duration = Duration::from_secs(5);
/// How long the helper's status is reused between reads.
const HELPER_TTL: Duration = Duration::from_secs(30);

/// A [`BarSource`] that works without the daemon.
pub struct DirectSource {
    worker: Worker,
}

impl DirectSource {
    pub fn new() -> Self {
        Self::with_spawner(None)
    }

    /// Direct mode with `spawner` answering every tool (tests pass a fake).
    pub fn with_spawner(spawner: Option<Arc<dyn Spawner>>) -> Self {
        Self {
            worker: Worker::spawn("fast-ios-direct", spawner, |mut commands| async move {
                let Some(sink) = wait_for_start(&mut commands).await else { return };
                let _ = run(&sink, &mut commands, None).await;
            }),
        }
    }
}

impl Default for DirectSource {
    fn default() -> Self {
        Self::new()
    }
}

impl BarSource for DirectSource {
    fn name(&self) -> &'static str {
        "direct"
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

/// How direct mode ended.
pub(crate) enum DirectEnd {
    Stop,
    /// The daemon answered (only when probing).
    Daemon(Client),
}

/// Reads the helper's status, reusing the last read for a while.
#[derive(Default)]
struct HelperCache(Option<(Instant, HelperStatus)>);

impl HelperCache {
    async fn get(&mut self, fresh: bool) -> HelperStatus {
        match &self.0 {
            Some((at, s)) if !fresh && at.elapsed() < HELPER_TTL => s.clone(),
            _ => {
                let s = local::helper_status().await;
                self.0 = Some((Instant::now(), s.clone()));
                s
            }
        }
    }
}

/// Direct mode's loop. With `probe`, it also tries the daemon every poll
/// and returns its client once it answers and no action is running.
pub(crate) async fn run(sink: &EventSink, commands: &mut Commands, probe: Option<&ClientOptions>) -> DirectEnd {
    sink.send(BarEvent::Connection(Connection::Direct));
    let in_flight = Rc::new(Cell::new(0usize));
    let mut helper = HelperCache::default();
    let mut next = tokio::time::Instant::now();
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(next) => {
                next = tokio::time::Instant::now() + POLL;
                if let Some(opts) = probe
                    && in_flight.get() == 0
                    && let Ok(client) = Client::connect(opts).await
                {
                    return DirectEnd::Daemon(client);
                }
                let h = helper.get(false).await;
                publish(sink, h).await;
            }
            command = commands.recv() => match command {
                Some(Command::Perform(id, action)) if local::handles(&action) => {
                    spawn_task(local::perform(sink.clone(), id, action));
                }
                Some(Command::Perform(id, BarAction::Refresh)) => {
                    let h = helper.get(true).await;
                    publish(sink, h).await;
                    sink.send(BarEvent::ActionFinished { id, outcome: Ok(()) });
                }
                Some(Command::Perform(id, action)) => {
                    let sink = sink.clone();
                    let counter = in_flight.clone();
                    let h = helper.get(false).await;
                    counter.set(counter.get() + 1);
                    spawn_task(async move {
                        let outcome = perform(&sink, id, action).await.map_err(|e| error(&e));
                        // Read the list again before clearing the spinner.
                        publish(&sink, h).await;
                        sink.send(BarEvent::ActionFinished { id, outcome });
                        counter.set(counter.get() - 1);
                    });
                }
                Some(Command::Start(_)) => {}
                Some(Command::Stop) | None => return DirectEnd::Stop,
            },
        }
    }
}

fn error(e: &FiosError) -> ActionError {
    let body = fios_proto::ErrorBody::from(e);
    ActionError { message: body.message.clone(), next_step: body.next_step().map(String::from) }
}

/// Reads everything and sends it; a failed simctl becomes `LoadFailed`.
async fn publish(sink: &EventSink, helper: HelperStatus) {
    match read(helper).await {
        Ok(snapshot) => {
            sink.send(BarEvent::Snapshot(Box::new(snapshot)));
        }
        Err(e) => {
            sink.send(BarEvent::LoadFailed(e.to_string()));
        }
    }
}

/// One `repairs.jsonl` line (a `heal --json` event), read leniently.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HealLine {
    event: String,
    #[serde(default)]
    time: Option<String>,
    udid: String,
    #[serde(default)]
    bundle_identifier: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    evidence: Option<String>,
    #[serde(default)]
    repair_ms: Option<u64>,
}

/// The latest repair per simulator from the last 200 lines.
fn latest_repairs() -> BTreeMap<String, Repair> {
    let text = std::fs::read_to_string(fios_host::paths::state_file("repairs.jsonl")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let mut out = BTreeMap::new();
    for line in &lines[lines.len().saturating_sub(200)..] {
        let Ok(h) = serde_json::from_str::<HealLine>(line) else { continue };
        let outcome = match h.event.as_str() {
            "repaired" => RepairOutcome::Repaired,
            "repair-failed" => RepairOutcome::RepairFailed,
            _ => continue,
        };
        let at = h.time.as_deref().and_then(fios_core::json::date::parse);
        if let Some(r) =
            rows::repair(outcome, &h.bundle_identifier, h.label.as_deref(), h.repair_ms, at, h.evidence.as_deref())
        {
            out.insert(h.udid, r);
        }
    }
    out
}

/// Who holds which simulator, and the simulators agents can lease.
fn leases() -> (BTreeMap<String, LeaseInfo>, BTreeSet<String>) {
    std::fs::read(fios_host::paths::state_file("leases.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<LeaseState>(&b).ok())
        .map(|s| {
            let info = |l: Lease| LeaseInfo { owner: l.owner, since: l.leased_at, expires_at: l.expires_at };
            (s.leases.into_iter().map(|(u, l)| (u, info(l))).collect(), s.pool.into_keys().collect())
        })
        .unwrap_or_default()
}

fn slimmable(labels: &BTreeSet<String>) -> BTreeSet<String> {
    labels.iter().filter(|l| catalog::is_slimmable(l)).cloned().collect()
}

/// Everything, as Swift's `BarModel.refresh` read it.
pub async fn read(helper: HelperStatus) -> Result<Snapshot, FiosError> {
    let devices: Vec<SimDevice> = simctl::list_devices().await?.into_iter().filter(|d| d.is_available).collect();
    simctl::load_device_type_names().await;
    let state = state_store::load();
    let (leases, pool) = leases();
    let pending = pending_light::load();
    let repairs = latest_repairs();
    let booted: Vec<String> = devices.iter().filter(|d| d.is_booted()).map(|d| d.udid.clone()).collect();
    let (memory, ages, live) = futures::join!(
        measure::many(&booted),
        measure::boot_age(&booted),
        futures::future::join_all(booted.iter().map(|u| async move { (u.clone(), simctl::live_disabled(u).await) })),
    );
    let live: BTreeMap<String, BTreeSet<String>> = live.into_iter().filter_map(|(u, s)| s.map(|s| (u, s))).collect();
    let now = fios_host::clock::now();

    let mut observations: Vec<Observation> = Vec::new();
    let mut rows_out = Vec::new();
    for d in &devices {
        let disk_all = fios_sim::disabled_store::disabled_labels(&d.udid);
        let on_disk = slimmable(&disk_all);
        let running = live.get(&d.udid).map(slimmable);
        let light = if d.is_booted() {
            let o = Observation::new(
                d,
                disk_all.clone(),
                live.get(&d.udid).cloned(),
                memory.get(&d.udid).cloned(),
                ages.get(&d.udid).copied(),
                &state,
            );
            let status = match &running {
                Some(r) if !r.is_empty() => LightStatus::Light,
                _ if o.started_before_made_full(now) => {
                    // `off` allowed its services while it ran; they start only
                    // at its next start. Pending again: it stays light.
                    if pending.contains(&d.udid) { LightStatus::Light } else { LightStatus::LightUntilRestart }
                }
                // Its launchd did not answer: what it started with.
                None if !on_disk.is_empty() => LightStatus::Light,
                _ if pending.contains(&d.udid) || !on_disk.is_empty() => LightStatus::FullUntilRestart,
                _ => LightStatus::Full,
            };
            observations.push(o);
            status
        } else if on_disk.is_empty() {
            LightStatus::Full
        } else {
            LightStatus::Light
        };
        let disabled = running.unwrap_or(on_disk);
        let last_repair = repairs.get(&d.udid).cloned();
        rows_out.push(Simulator {
            udid: d.udid.clone(),
            name: d.name.clone(),
            model: d.device_type_identifier.as_deref().map(simctl::device_type_name),
            runtime: d.runtime_name(),
            kind: DeviceKind::from_device_type(d.device_type_identifier.as_deref()),
            state: SimState::from_simctl(&d.state),
            light,
            disabled_count: disabled.len() as u32,
            profile: rows::profile_info(&d.udid, None, &state),
            memory: memory.get(&d.udid).map(|m| Memory { bytes: m.bytes.max(0) as u64, processes: m.processes as u32 }),
            boot_age_secs: ages.get(&d.udid).map(|a| *a as u64),
            lease: leases.get(&d.udid).cloned(),
            from_pool: leases.contains_key(&d.udid) || pool.contains(&d.udid),
            repair_still_on: last_repair.as_ref().is_some_and(|r| rows::repair_still_on(r, &disabled)),
            last_repair,
            off_groups: rows::off_groups(&disabled),
            kept: rows::kept(&disabled),
        });
    }
    // A simulator that is really full is measured on the way, so its own
    // full size replaces the estimate (fios-core decides what counts).
    let store = savings::record(&observations);
    let each: Vec<_> = observations.iter().filter_map(|o| savings::saving_for(o, &store, now)).collect();
    Ok(Snapshot {
        load: LoadState::Loaded,
        simulators: rows_out,
        savings: rows::savings_from_summary(&savings::summarize_measured(
            &booted,
            &memory,
            savings::total(&each),
            &fios_lane::running(),
        )),
        helper: Some(helper),
        default_profile: rows::default_profile(&state),
        device_set: simctl::device_set().map(Into::into),
        claude: ClaudeStatus::Checking,
        slimmable_total: catalog::slimmable().len() as u32,
    })
}

/// The busy note for Make Light once the set is known (Swift updated it
/// after reading an app).
fn light_note(device: &SimDevice, profile: &SlimProfile) -> String {
    if !device.is_booted() {
        return "Making it light.".into();
    }
    let now = fios_sim::disabled_store::disabled_labels(&device.udid);
    if slimmable(&now).is_subset(&profile.disable_set()) {
        "Making it light while it runs. No restart.".into()
    } else {
        "Making it light. The simulator restarts.".into()
    }
}

/// Runs one simulator action in-process.
async fn perform(sink: &EventSink, id: ActionId, action: BarAction) -> Result<(), FiosError> {
    let log = |line: &str| tracing::debug!("{line}");
    match action {
        BarAction::MakeLight { udid, profile } => {
            let device = simctl::resolve(&udid).await?;
            let profile = match profile {
                ProfileChoice::Last => fios_sim::commands::resolve_profile(None, &[], false, false)?.0,
                ProfileChoice::EverythingOff => fios_core::profile::full(&[]),
                ProfileChoice::ForApp(path) => {
                    let path = path.to_string_lossy().into_owned();
                    let (profile, _) = fios_sim::commands::resolve_profile(Some(&path), &[], false, false)?;
                    let saved = profile.clone();
                    state_store::update(move |s| s.default_profile = Some(saved))?;
                    sink.send(BarEvent::ActionProgress { id, note: light_note(&device, &profile) });
                    profile
                }
            };
            slimmer::slim(&device, &profile, false, &log).await?;
        }
        BarAction::MakeFull { udid } => {
            let device = simctl::resolve(&udid).await?;
            slimmer::restore(&device, false, &log).await?;
        }
        BarAction::Boot { udid } => simctl::boot_and_wait(&udid).await?,
        BarAction::ShutDown { udid } => simctl::shutdown_and_wait(&udid).await?,
        BarAction::Delete { udid } => simctl::delete_device(&udid).await?,
        other => return Err(FiosError::internal(format!("{other:?} is not a simulator action"))),
    }
    Ok(())
}
