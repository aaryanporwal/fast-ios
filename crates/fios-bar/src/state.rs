//! The bar's state, as GPUI entities: [`BarModel`] (simulators, savings,
//! actions in flight), [`KeepLight`] (the helper switch), [`ClaudeConnect`]
//! (the Claude Code plugin), [`Updates`] (updating from the menu bar) and
//! [`Prefs`] (stored settings).
//!
//! Each is a plain struct with plain methods, so the logic is tested without
//! a window; the app wraps them with `cx.new(...)` and calls `cx.notify()`
//! after applying an event. Every count in the app comes from [`BarModel`],
//! as it did in Swift.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use chrono::{DateTime, Local};
use fios_core::Date;

use crate::bytes;
use crate::model::{
    BaselineSource, ClaudeStatus, ConflictingAgent, ESTIMATE_DESCRIPTION, HelperStatus, LightStatus, LoadState,
    ProfileInfo, Savings, Simulator, Snapshot, UpdateInfo, Usage,
};
use crate::source::{ActionError, ActionId, BarEvent, Connection, ProfileChoice};

/// A failed action, shown above the list until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    /// "Could not make iPhone 18 Pro light".
    pub title: String,
    /// The error.
    pub detail: String,
}

/// What the panel asks before deleting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteAsk {
    /// One simulator, asked in its row.
    One(String),
    /// Every leftover lease simulator ([`BarModel::leftover_lease_sims`]),
    /// asked under the list.
    Leftovers,
}

/// The names fast-ios gives the simulators it creates for leases
/// (`fios_lease::POOL_PREFIX`).
pub const LEASE_SIM_PREFIX: &str = "fast-ios-lease-";

#[derive(Debug, Clone)]
struct Pending {
    udid: String,
    failure: String,
}

/// The simulators and everything said about them.
#[derive(Debug, Clone, Default)]
pub struct BarModel {
    /// Every available simulator, in the source's order.
    pub rows: Vec<Simulator>,
    /// What the list area shows.
    pub load: LoadState,
    /// Device id -> what is running on it right now, shown in the row.
    pub busy: BTreeMap<String, String>,
    /// The last failed action.
    pub banner: Option<Banner>,
    /// While agents wait for a simulator: why (memory is low) and what
    /// fast-ios is doing about it. Read from `memory-notice.json`.
    pub memory_notice: Option<Banner>,
    /// The row whose details are open.
    pub expanded: Option<String>,
    /// The Stopped section shows its rows. Closed when the panel opens:
    /// it is long, and nothing in it runs.
    pub stopped_open: bool,
    /// Days fast-ios keeps a leftover lease simulator nobody uses, 0 for
    /// ever; None: 1. Read from `pool.json`.
    pub delete_after_days: Option<i64>,
    /// The row the arrow keys have reached.
    pub selected: Option<String>,
    /// Saved across running light simulators.
    pub savings: Option<Savings>,
    /// The set Make Light uses.
    pub default_profile: Option<ProfileInfo>,
    /// Set when fast-ios reads another simulator folder.
    pub device_set: Option<PathBuf>,
    /// Optional services in the catalog.
    pub slimmable_total: u32,
    /// The daemon connection.
    pub connection: Option<Connection>,
    /// A delete waiting for "Delete" or "Cancel".
    pub confirm_delete: Option<DeleteAsk>,
    /// A row keeps its section while an action on it runs (making a running
    /// simulator light restarts it), so it does not jump.
    booted_when_started: HashMap<String, bool>,
    pending: HashMap<ActionId, Pending>,
}

impl BarModel {
    /// Applies an event that concerns the simulator list. Returns true when
    /// something changed (the caller then notifies).
    pub fn apply(&mut self, event: &BarEvent) -> bool {
        match event {
            BarEvent::Connection(connection) => {
                self.connection = Some(connection.clone());
                match connection {
                    // Keep showing the last list if the daemon restarts.
                    Connection::Unavailable(reason) if self.rows.is_empty() => {
                        self.load = LoadState::Unavailable(reason.clone());
                    }
                    Connection::Connected | Connection::Connecting | Connection::Direct
                        if matches!(self.load, LoadState::Unavailable(_)) =>
                    {
                        self.load = LoadState::Loading;
                    }
                    _ => {}
                }
                true
            }
            BarEvent::Snapshot(s) => {
                self.apply_snapshot(s);
                true
            }
            BarEvent::Simulator(sim) => {
                match self.rows.iter_mut().find(|r| r.udid == sim.udid) {
                    Some(row) => *row = (**sim).clone(),
                    None => self.rows.push((**sim).clone()),
                }
                self.load = LoadState::Loaded;
                true
            }
            BarEvent::SimulatorRemoved { udid } => {
                self.rows.retain(|r| &r.udid != udid);
                if self.expanded.as_ref() == Some(udid) {
                    self.expanded = None;
                }
                if self.confirm_delete.as_ref() == Some(&DeleteAsk::One(udid.clone())) {
                    self.confirm_delete = None;
                }
                true
            }
            BarEvent::Memory { udid, memory, boot_age_secs } => {
                let Some(row) = self.rows.iter_mut().find(|r| &r.udid == udid) else { return false };
                row.memory = *memory;
                row.boot_age_secs = *boot_age_secs;
                true
            }
            BarEvent::Savings(savings) => {
                self.savings = *savings;
                true
            }
            BarEvent::Lease { udid, lease } => {
                let Some(row) = self.rows.iter_mut().find(|r| &r.udid == udid) else { return false };
                row.lease = lease.clone();
                // Only pool simulators are leased, and they stay in the pool.
                row.from_pool = true;
                true
            }
            BarEvent::DefaultProfile(profile) => {
                self.default_profile = profile.clone();
                true
            }
            BarEvent::LoadFailed(message) => {
                // An error over a list that was read before keeps the list.
                if self.rows.is_empty() {
                    self.load = LoadState::Failed(message.clone());
                }
                true
            }
            BarEvent::ActionProgress { id, note } => match self.pending.get(id) {
                Some(p) => {
                    self.busy.insert(p.udid.clone(), note.clone());
                    true
                }
                None => false,
            },
            BarEvent::ActionFinished { id, outcome } => self.finish(*id, outcome.clone()),
            BarEvent::Helper(_)
            | BarEvent::Claude(_)
            | BarEvent::Checks(_)
            | BarEvent::Update(_)
            | BarEvent::Relaunch(_) => false,
        }
    }

    fn apply_snapshot(&mut self, s: &Snapshot) {
        self.rows = s.simulators.clone();
        self.load = s.load.clone();
        self.savings = s.savings;
        self.default_profile = s.default_profile.clone();
        self.device_set = s.device_set.clone();
        self.slimmable_total = s.slimmable_total;
        if let Some(id) = &self.expanded
            && !self.rows.iter().any(|r| &r.udid == id)
        {
            self.expanded = None;
        }
        if let Some(DeleteAsk::One(id)) = &self.confirm_delete
            && !self.rows.iter().any(|r| &r.udid == id)
        {
            self.confirm_delete = None;
        }
    }

    /// Marks a row busy for an action. Returns false (and starts nothing)
    /// when the row is busy already.
    pub fn begin(&mut self, id: ActionId, udid: &str, note: String, failure: String) -> bool {
        if self.busy.contains_key(udid) {
            return false;
        }
        let booted = self.row(udid).is_some_and(Simulator::is_booted);
        self.busy.insert(udid.to_string(), note);
        self.booted_when_started.insert(udid.to_string(), booted);
        self.banner = None;
        self.pending.insert(id, Pending { udid: udid.to_string(), failure });
        true
    }

    /// Ends an action: clears the spinner, keeps the section no longer, and
    /// shows a banner on failure. Returns false for an id this model did not
    /// start.
    pub fn finish(&mut self, id: ActionId, outcome: Result<(), ActionError>) -> bool {
        let Some(p) = self.pending.remove(&id) else { return false };
        self.busy.remove(&p.udid);
        self.booted_when_started.remove(&p.udid);
        if let Err(e) = outcome {
            let detail = match e.next_step {
                Some(next) => format!("{} {next}", e.message),
                None => e.message,
            };
            self.banner = Some(Banner { title: p.failure, detail });
        }
        true
    }

    /// The row for `udid`.
    pub fn row(&self, udid: &str) -> Option<&Simulator> {
        self.rows.iter().find(|r| r.udid == udid)
    }

    fn listed_as_running(&self, row: &Simulator) -> bool {
        self.booted_when_started.get(&row.udid).copied().unwrap_or_else(|| row.is_booted())
    }

    /// The background helper (fiosd) answers: it ends the lease of a
    /// simulator that stays off.
    pub fn helper_runs(&self) -> bool {
        self.connection == Some(Connection::Connected)
    }

    /// Which section a row is in. A simulator an action is starting or
    /// stopping stays in its section until the action ends.
    pub fn usage(&self, row: &Simulator) -> Usage {
        if row.lease.is_some() {
            if self.listed_as_running(row) { Usage::InUse } else { Usage::Reserved }
        } else if !self.listed_as_running(row) {
            Usage::Stopped
        } else if row.from_pool {
            Usage::Free
        } else {
            Usage::OpenedByYou
        }
    }

    /// The list: its sections in order, without the empty ones.
    pub fn sections(&self) -> Vec<(Usage, Vec<&Simulator>)> {
        Usage::ALL
            .into_iter()
            .map(|usage| (usage, self.rows.iter().filter(|r| self.usage(r) == usage).collect::<Vec<_>>()))
            .filter(|(_, rows)| !rows.is_empty())
            .collect()
    }

    /// Running, or was when the current action on it started.
    pub fn booted(&self) -> Vec<&Simulator> {
        self.rows.iter().filter(|r| self.listed_as_running(r)).collect()
    }

    /// Every other simulator.
    pub fn shut_down(&self) -> Vec<&Simulator> {
        self.rows.iter().filter(|r| !self.listed_as_running(r)).collect()
    }

    /// Simulators that are light now, running or stopped. The same count as
    /// "Simulators: N, M light" in `fast-ios`.
    pub fn light_count(&self) -> usize {
        self.rows.iter().filter(|r| r.light.is_light_now()).count()
    }

    /// Running and light now.
    pub fn running_light(&self) -> Vec<&Simulator> {
        self.booted().into_iter().filter(|r| r.light.is_light_now()).collect()
    }

    /// Running full now and staying full.
    pub fn running_full(&self) -> Vec<&Simulator> {
        self.booted().into_iter().filter(|r| r.light == LightStatus::Full).collect()
    }

    /// Running full now, light from the next start.
    pub fn turning_light(&self) -> Vec<&Simulator> {
        self.booted().into_iter().filter(|r| r.light == LightStatus::FullUntilRestart).collect()
    }

    /// Running light now, full from the next start.
    pub fn turning_full(&self) -> Vec<&Simulator> {
        self.booted().into_iter().filter(|r| r.light == LightStatus::LightUntilRestart).collect()
    }

    /// Opens or closes a row's details.
    pub fn toggle(&mut self, udid: &str) {
        self.expanded = if self.expanded.as_deref() == Some(udid) { None } else { Some(udid.to_string()) };
        self.selected = Some(udid.to_string());
        if matches!(self.confirm_delete, Some(DeleteAsk::One(_))) {
            self.confirm_delete = None;
        }
    }

    /// The panel opens with every row closed, as a menu does.
    pub fn panel_closed(&mut self) {
        self.expanded = None;
        self.selected = None;
        self.confirm_delete = None;
        self.stopped_open = false;
    }

    /// Opens or closes the Stopped section. Closing it also closes what was
    /// open in it.
    pub fn toggle_stopped(&mut self) {
        self.stopped_open = !self.stopped_open;
        if self.stopped_open {
            return;
        }
        let hidden = |udid: &String| self.row(udid).is_none_or(|r| self.usage(r) == Usage::Stopped);
        let (expanded, selected) =
            (self.expanded.as_ref().is_some_and(hidden), self.selected.as_ref().is_some_and(hidden));
        let asking = match &self.confirm_delete {
            Some(DeleteAsk::One(udid)) => hidden(udid),
            Some(DeleteAsk::Leftovers) => true,
            None => false,
        };
        if expanded {
            self.expanded = None;
        }
        if selected {
            self.selected = None;
        }
        if asking {
            self.confirm_delete = None;
        }
    }

    /// True when the rows of `usage` show in the list.
    pub fn shows_rows(&self, usage: Usage) -> bool {
        usage != Usage::Stopped || self.stopped_open
    }

    // MARK: Delete

    /// Why the row cannot be deleted now, or None when it can. A leased
    /// simulator is someone's run in progress, so it is never deleted from
    /// here; the lease has to end first.
    pub fn delete_blocked(&self, row: &Simulator) -> Option<&'static str> {
        if row.lease.is_some() {
            Some("It is leased. Delete it once the lease ends.")
        } else if self.busy.contains_key(&row.udid) {
            Some("Something is running on it. Wait for it to finish.")
        } else {
            None
        }
    }

    /// Simulators fast-ios made for leases that nobody holds and that are
    /// stopped: left over from runs that ended. Running free ones are the
    /// pool's warm spares, so they stay.
    pub fn leftover_lease_sims(&self) -> Vec<&Simulator> {
        self.rows
            .iter()
            .filter(|r| r.name.starts_with(LEASE_SIM_PREFIX))
            .filter(|r| !r.is_booted() && self.delete_blocked(r).is_none())
            .collect()
    }

    /// "Delete…" chosen for a row: show the question in it.
    pub fn ask_delete(&mut self, udid: &str) {
        let Some(row) = self.row(udid) else { return };
        if self.delete_blocked(row).is_some() {
            return;
        }
        self.expanded = Some(udid.to_string());
        self.confirm_delete = Some(DeleteAsk::One(udid.to_string()));
    }

    /// "Delete…" chosen under the list for the leftover lease simulators.
    pub fn ask_delete_leftovers(&mut self) {
        if !self.leftover_lease_sims().is_empty() {
            self.confirm_delete = Some(DeleteAsk::Leftovers);
        }
    }

    /// The simulators a "Delete" answer deletes now, and forgets the
    /// question. Rows that became blocked since it was asked are left out.
    pub fn take_delete(&mut self) -> Vec<String> {
        let udids = match self.confirm_delete.take() {
            Some(DeleteAsk::One(udid)) => {
                self.row(&udid).filter(|r| self.delete_blocked(r).is_none()).map(|r| vec![r.udid.clone()])
            }
            Some(DeleteAsk::Leftovers) => Some(self.leftover_lease_sims().iter().map(|r| r.udid.clone()).collect()),
            None => None,
        };
        udids.unwrap_or_default()
    }

    /// The question in a row: its title and sentence.
    pub fn delete_question(row: &Simulator) -> (String, String) {
        let stops = if row.is_booted() { "It stops first. " } else { "" };
        (format!("Delete {}?", row.name), format!("{stops}Its apps, data and settings go too. This can't be undone."))
    }

    /// The question under the list.
    pub fn leftovers_question(count: usize) -> (String, String) {
        let title = if count == 1 {
            "Delete 1 leftover lease simulator?".to_string()
        } else {
            format!("Delete {count} leftover lease simulators?")
        };
        (
            title,
            "fast-ios made them for leases that have ended. Nobody holds them and they are stopped. New leases make fresh ones when needed.".into(),
        )
    }

    /// How long fast-ios keeps a leftover before deleting it ("1 day"), or
    /// None when it does not: its helper is off, or the person said never.
    fn deleted_after(&self, helper_on: bool) -> Option<String> {
        match self.delete_after_days.unwrap_or(1) {
            1 if helper_on => Some("1 day".into()),
            n if helper_on && n > 1 => Some(format!("{n} days")),
            _ => None,
        }
    }

    /// What happens to a reserved simulator after its reservation.
    pub fn deletion_note(&self, helper_on: bool) -> Option<String> {
        let after = self.deleted_after(helper_on)?;
        Some(format!("fast-ios deletes the ones it made once nobody has used them for {after}."))
    }

    /// The line under the list that offers to delete them, and when
    /// fast-ios does it by itself. `helper_on`: its helper runs.
    pub fn leftovers_line(&self, count: usize, helper_on: bool) -> String {
        let what = format!("{count} left over from agents");
        match self.deleted_after(helper_on) {
            Some(after) => format!("{what}, deleted after {after} unused"),
            None => what,
        }
    }

    /// Up and down arrows, in the order the list shows the rows.
    pub fn move_selection(&mut self, step: isize) {
        let order: Vec<String> = self
            .sections()
            .into_iter()
            .filter(|(usage, _)| self.shows_rows(*usage))
            .flat_map(|(_, rows)| rows)
            .map(|r| r.udid.clone())
            .collect();
        if order.is_empty() {
            return;
        }
        let current = self.selected.as_ref().and_then(|s| order.iter().position(|u| u == s));
        let next = match current {
            None => {
                if step > 0 {
                    0
                } else {
                    order.len() - 1
                }
            }
            Some(i) => (i as isize + step).clamp(0, order.len() as isize - 1) as usize,
        };
        self.selected = Some(order[next].clone());
    }

    /// Return or Space on the selected row.
    pub fn toggle_selected(&mut self) {
        if let Some(udid) = self.selected.clone()
            && self.row(&udid).is_some()
        {
            self.toggle(&udid);
        }
    }

    // MARK: Words

    /// Changes a running simulator in place when the set only turns
    /// services off: nothing that is off now comes back on. The daemon knows
    /// the labels and may correct the note with `ActionProgress`.
    pub fn makes_light_in_place(&self, row: &Simulator, choice: &ProfileChoice) -> bool {
        if row.disabled_count == 0 {
            return true;
        }
        match choice {
            ProfileChoice::EverythingOff => true,
            ProfileChoice::Last => match (&self.default_profile, &row.profile) {
                (None, _) => true, // the last set is "every optional service off"
                (Some(last), Some(current)) => last.name == current.name,
                (Some(_), None) => false,
            },
            ProfileChoice::ForApp(_) => false,
        }
    }

    /// The busy note for Make Light.
    pub fn make_light_note(&self, row: &Simulator, choice: &ProfileChoice) -> String {
        if matches!(choice, ProfileChoice::ForApp(_)) {
            return "Reading the app.".into();
        }
        if !row.is_booted() {
            "Making it light.".into()
        } else if self.makes_light_in_place(row, choice) {
            "Making it light while it runs. No restart.".into()
        } else {
            "Making it light. The simulator restarts.".into()
        }
    }

    /// The busy note for Make Full.
    pub fn make_full_note(row: &Simulator) -> String {
        if row.is_booted() { "Making it full. The simulator restarts.".into() } else { "Making it full.".into() }
    }

    /// The busy note for Start.
    pub fn boot_note(row: &Simulator) -> String {
        if row.light == LightStatus::Full {
            "Starting. Its memory figure appears once it is up.".into()
        } else {
            "Starting light. Its memory figure appears once it is up.".into()
        }
    }

    /// The switch's state in one or two sentences, with counts from the
    /// list. Also the onboarding's result line.
    pub fn keep_light_summary(&self, on: bool) -> String {
        let total = self.rows.len();
        let mut parts: Vec<String> = Vec::new();
        if on {
            if total == 0 {
                parts.push("On. The next simulator you create starts light.".into());
            } else {
                let light = self.light_count();
                parts.push(if total == 1 {
                    format!("On. {light} of 1 simulator is light.")
                } else {
                    format!("On. {light} of {total} simulators are light.")
                });
            }
            let turning = self.turning_light();
            if let Some(first) = turning.first() {
                let others = turning.len() - 1;
                parts.push(if others == 0 {
                    format!("{} is running full and starts light next time.", first.name)
                } else {
                    format!("{} and {others} more are running full and start light next time.", first.name)
                });
            } else if total > 0 {
                parts.push("New simulators start light.".into());
            }
        } else {
            parts.push("Off. Simulators run full, as Xcode set them up.".into());
            let turning = self.turning_full();
            if let Some(first) = turning.first() {
                let others = turning.len() - 1;
                parts.push(if others == 0 {
                    format!("{} stays light until it restarts.", first.name)
                } else {
                    format!("{} and {others} more stay light until they restart.", first.name)
                });
            }
        }
        parts.join(" ")
    }

    /// "2 light simulators running."
    pub fn savings_summary(s: &Savings) -> String {
        let mut parts = Vec::new();
        match s.count {
            0 => {}
            1 => parts.push("1 light simulator running.".to_string()),
            n => parts.push(format!("{n} light simulators running.")),
        }
        if s.lanes.simulators_avoided > 0 {
            let n = s.lanes.simulators_avoided;
            parts.push(format!(
                "{} lanes share a simulator: {n} fewer simulator{} running.",
                s.lanes.lanes,
                if n == 1 { "" } else { "s" }
            ));
        }
        parts.join(" ")
    }

    /// Every running simulator's memory now, lanes included; None until one
    /// is measured.
    pub fn using_now(&self) -> Option<u64> {
        let measured: Vec<u64> = self.booted().iter().filter_map(|r| r.memory.map(|m| m.bytes)).collect();
        (!measured.is_empty()).then(|| measured.iter().sum())
    }

    /// Running simulators whose state changes at their next start.
    pub fn changing_note(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(row) = self.turning_full().first() {
            parts.push(format!("{} runs light until it restarts, then full.", row.name));
        }
        if let Some(row) = self.running_full().first() {
            parts.push(format!("{} is running full.", row.name));
        }
        if let Some(row) = self.turning_light().first() {
            parts.push(format!("{} runs full until it restarts, then light.", row.name));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }

    /// How the saved figure is worked out.
    pub fn basis_text(s: &Savings) -> String {
        const LANES: &str = "Lanes: every lane after the first in a simulator counts as one simulator not started, at the size the shared simulator uses now without its lanes.";
        if s.count == 0 {
            return LANES.into();
        }
        let light = Self::light_basis_text(s);
        if s.lanes.saved > 0 { format!("{light} {LANES}") } else { light }
    }

    fn light_basis_text(s: &Savings) -> String {
        match s.source {
            BaselineSource::Measured(date) => format!(
                "Saved is full minus now. The full figure was measured on this simulator while it ran full, {}. The fast-ios command uses the same figure.",
                format_date_time(date)
            ),
            BaselineSource::SameModel(_) => "Saved is full minus now. The full figure was measured on another simulator of the same model and iOS version while it ran full. The fast-ios command uses the same figure.".into(),
            BaselineSource::Estimated => format!(
                "Saved is full minus now. Full is {ESTIMATE_DESCRIPTION}. To measure your own, make a simulator full, restart it and leave it running for 3 minutes. The fast-ios command uses the same figure."
            ),
        }
    }

    /// The header's title when nothing is saved.
    pub fn idle_title(&self) -> &'static str {
        if self.booted().is_empty() { "No simulators running" } else { "Nothing saved yet" }
    }

    /// The header's sentence when nothing is saved.
    pub fn idle_detail(&self) -> String {
        if let Some((udid, note)) = self.busy.iter().next()
            && let Some(row) = self.row(udid)
        {
            return format!("{}: {note}", row.name);
        }
        if self.booted().is_empty() {
            let reserved = self.rows.iter().filter(|r| self.usage(r) == Usage::Reserved).count();
            return match reserved {
                0 => "Start one below or from Xcode. Light simulators need far less memory.".into(),
                1 => "1 is reserved by an agent but not running, so it uses no memory.".into(),
                n => format!("{n} are reserved by agents but not running, so they use no memory."),
            };
        }
        let reason = self.idle_reason();
        match (self.using_now(), reason) {
            (Some(b), Some(r)) => format!("Simulators use {} now. {r}", bytes::short(b)),
            (Some(b), None) => format!("Simulators use {} now. Working out the saving.", bytes::short(b)),
            (None, Some(r)) => r,
            (None, None) => "Measuring memory. This takes a few seconds after boot.".into(),
        }
    }

    /// Light simulators run and are measured, but nothing is saved: their
    /// full size is not known on this Mac (the built-in estimate is smaller
    /// than what they use now), so the header shows only what they use.
    /// None while anything else needs saying (a simulator running full, an
    /// action in progress, memory not read yet).
    pub fn in_use_only(&self) -> Option<u64> {
        let light = self.running_light();
        let quiet = self.busy.is_empty() && self.running_full().is_empty() && self.turning_light().is_empty();
        if !quiet || light.is_empty() || light.iter().all(|r| r.memory.is_none()) {
            return None;
        }
        self.using_now()
    }

    /// "1 light simulator running.": the line under the in-use figure.
    pub fn in_use_detail(&self) -> String {
        match self.running_light().len() {
            1 => "1 light simulator running.".into(),
            n => format!("{n} light simulators running."),
        }
    }

    fn idle_reason(&self) -> Option<String> {
        if let Some(row) = self.turning_light().first() {
            return Some(format!(
                "{} runs full until it restarts, then light. Make it light now; it keeps running.",
                row.name
            ));
        }
        match self.running_full().len() {
            0 => None,
            1 => Some("1 simulator is running full. Make it light to free memory.".into()),
            full => Some(format!("{full} simulators are running full. Make them light to free memory.")),
        }
    }

    /// "Light for MyApp" or "Light with the Last Set": the More menu's first
    /// item.
    pub fn last_profile_title(&self) -> Option<String> {
        self.default_profile.as_ref().map(|p| match p.app_name() {
            Some(app) => format!("Light for {app}"),
            None => "Light with the Last Set".into(),
        })
    }

    /// The Make Light button's tooltip.
    pub fn make_light_help(&self, running: bool) -> String {
        let what = match self.default_profile.as_ref().and_then(|p| p.app_path.as_deref()) {
            Some(path) => format!("keeps what {} needs", crate::model::file_name(path)),
            None => "turns off every optional service".into(),
        };
        if running {
            format!("Makes this simulator light while it runs, with no restart: {what}.")
        } else {
            format!("Makes this simulator light: {what}.")
        }
    }
}

/// "Dec 1, 2026 at 10:41 AM", in local time.
pub fn format_date_time(date: Date) -> String {
    let local: DateTime<Local> = date.with_timezone(&Local);
    local.format("%b %-d, %Y at %-I:%M %p").to_string()
}

/// "10:41 AM", in local time.
pub fn format_time(date: Date) -> String {
    let local: DateTime<Local> = date.with_timezone(&Local);
    local.format("%-I:%M %p").to_string()
}

/// "42 minutes ago", "yesterday": a past moment relative to `now`.
pub fn relative_time(date: Date, now: Date) -> String {
    let secs = (now - date).num_seconds();
    if secs < 0 {
        return "in the future".into();
    }
    let plural = |n: i64, unit: &str| if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") };
    match secs {
        0..=59 => "now".into(),
        60..=3599 => plural(secs / 60, "minute"),
        3600..=86_399 => plural(secs / 3600, "hour"),
        86_400..=172_799 => "yesterday".into(),
        _ if secs < 7 * 86_400 => plural(secs / 86_400, "day"),
        _ => plural(secs / (7 * 86_400), "week"),
    }
}

/// "Photos & Media Analysis switched on for MyApp, in 1.6 s, 42 minutes
/// ago." The latest self-repair on a simulator.
pub fn repair_text(repair: &crate::model::Repair, now: Date) -> String {
    let feature = repair.feature.clone().or_else(|| repair.label.clone()).unwrap_or_else(|| "A service".into());
    let when = repair.at.map(|at| format!(", {}", relative_time(at, now))).unwrap_or_default();
    if repair.failed {
        return format!("Could not switch on {feature} for {}{when}.", repair.app());
    }
    let took = repair.repair_ms.map(|ms| format!(", in {} s", bytes::seconds_one_decimal(ms))).unwrap_or_default();
    format!("{feature} switched on for {}{took}{when}.", repair.app())
}

/// The helper switch's progress.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HelperPhase {
    /// Nothing running.
    #[default]
    Idle,
    /// Turning on or off.
    Working {
        /// The direction.
        turning_on: bool,
    },
    /// The last change failed.
    Failed {
        /// What went wrong.
        message: String,
        /// What to do.
        next_step: String,
    },
}

/// "Keep simulators light", the app's one switch. Same as the CLI's
/// "Automatic: on/off".
#[derive(Debug, Clone, Default)]
pub struct KeepLight {
    /// The helper; `None` until the first read.
    pub status: Option<HelperStatus>,
    /// A change in flight or its failure.
    pub phase: HelperPhase,
    pending: Option<ActionId>,
}

impl KeepLight {
    /// On now.
    pub fn is_on(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.is_on)
    }

    /// The first status read has come back.
    pub fn is_known(&self) -> bool {
        self.status.is_some()
    }

    /// macOS paused it under Login Items.
    pub fn helper_paused(&self) -> bool {
        self.status.as_ref().is_some_and(HelperStatus::is_paused)
    }

    /// Another tool watches the same simulators and turning on would be
    /// refused.
    pub fn conflict(&self) -> Option<&ConflictingAgent> {
        self.status.as_ref().filter(|s| !s.is_on).and_then(|s| s.conflict.as_ref())
    }

    /// A change is running.
    pub fn is_working(&self) -> bool {
        matches!(self.phase, HelperPhase::Working { .. })
    }

    /// Starts a change. Returns false when one is running already.
    pub fn begin(&mut self, id: ActionId, on: bool) -> bool {
        if self.is_working() {
            return false;
        }
        self.phase = HelperPhase::Working { turning_on: on };
        self.pending = Some(id);
        true
    }

    /// Applies a helper event or the end of its action.
    pub fn apply(&mut self, event: &BarEvent) -> bool {
        match event {
            BarEvent::Helper(status) => {
                self.status = Some(status.clone());
                true
            }
            BarEvent::Snapshot(s) => {
                if s.helper.is_some() {
                    self.status = s.helper.clone();
                }
                true
            }
            BarEvent::ActionFinished { id, outcome } if self.pending == Some(*id) => {
                self.pending = None;
                self.phase = match outcome {
                    Ok(()) => HelperPhase::Idle,
                    Err(e) => HelperPhase::Failed {
                        message: e.message.clone(),
                        next_step: e.next_step.clone().unwrap_or_default(),
                    },
                };
                true
            }
            _ => false,
        }
    }

    /// The switch row's subtitle.
    pub fn subtitle(&self, model: &BarModel) -> String {
        match self.phase {
            HelperPhase::Working { turning_on: true } => "Turning on. Stopped simulators become light now.".into(),
            HelperPhase::Working { turning_on: false } => "Turning off. Stopped simulators become full now.".into(),
            // Not read yet: saying "Off" here would be a guess.
            _ if !self.is_known() => "Checking the helper.".into(),
            _ => model.keep_light_summary(self.is_on()),
        }
    }
}

/// "Connect Claude Code": installs the fast-ios plugin into Claude Code.
/// One instance, shared by the onboarding and the Options menu.
#[derive(Debug, Clone, Default)]
pub struct ClaudeConnect {
    /// Found, connected or not.
    pub status: ClaudeStatus,
    /// The step running now.
    pub working: Option<String>,
    /// The failed step and what it printed.
    pub error: Option<String>,
    /// Connect finished in this run of the app.
    pub just_connected: bool,
    /// `--claude-working` is showing: nothing runs.
    fixed: bool,
    pending: Option<ActionId>,
}

impl ClaudeConnect {
    /// A step is running.
    pub fn is_working(&self) -> bool {
        self.working.is_some()
    }

    /// `--claude-working`: the progress row, which a real Connect shows for
    /// only a second or two.
    pub fn show_working_fixture(&mut self) {
        self.fixed = true;
        self.status = ClaudeStatus::NotConnected;
        self.working = Some("Installing the fast-ios plugin".into());
    }

    /// Starts Connect. Returns false while one runs (or in the fixture).
    pub fn begin(&mut self, id: ActionId) -> bool {
        if self.working.is_some() || self.fixed {
            return false;
        }
        self.error = None;
        self.working = Some("Looking for Claude Code".into());
        self.pending = Some(id);
        true
    }

    /// May a refresh run now (not while connecting or in the fixture).
    pub fn can_refresh(&self) -> bool {
        self.working.is_none() && !self.fixed
    }

    /// Applies a Claude event or the end of Connect.
    pub fn apply(&mut self, event: &BarEvent) -> bool {
        if self.fixed {
            return false;
        }
        match event {
            BarEvent::Claude(status) => {
                self.status = *status;
                true
            }
            // Sources that do not look for Claude Code themselves send
            // `Checking`; that keeps what the last look found.
            BarEvent::Snapshot(s) => {
                if self.working.is_none() && s.claude != ClaudeStatus::Checking {
                    self.status = s.claude;
                }
                true
            }
            BarEvent::ActionProgress { id, note } if self.pending == Some(*id) => {
                self.working = Some(note.clone());
                true
            }
            BarEvent::ActionFinished { id, outcome } if self.pending == Some(*id) => {
                self.pending = None;
                self.working = None;
                match outcome {
                    Ok(()) if self.status == ClaudeStatus::Connected => self.just_connected = true,
                    Ok(()) => {
                        self.error = Some(
                            "The commands finished, but `claude plugin list` does not show fast-ios as on.".into(),
                        );
                    }
                    Err(e) => self.error = Some(e.message.clone()),
                }
                true
            }
            _ => false,
        }
    }

    /// The status row shows (progress, an error, or just connected).
    pub fn has_status_row(&self) -> bool {
        self.is_working() || self.error.is_some() || self.just_connected
    }
}

/// Updates from the menu bar: the last check and an update in progress.
#[derive(Debug, Clone, Default)]
pub struct Updates {
    /// What the last check found.
    pub info: Option<UpdateInfo>,
    /// A check is running.
    pub checking: bool,
    /// The step of the update running now.
    pub installing: Option<String>,
    /// Why the last check the person asked for failed.
    pub check_error: Option<String>,
    /// Why the last update failed, for the banner (taken once).
    failure: Option<ActionError>,
    pending_check: Option<(ActionId, bool)>,
    pending_install: Option<ActionId>,
}

impl Updates {
    /// Starts a check. `manual` checks report a failure in the menu;
    /// automatic ones only log it. Returns false while one runs.
    pub fn begin_check(&mut self, id: ActionId, manual: bool) -> bool {
        if self.checking || self.installing.is_some() {
            return false;
        }
        self.checking = true;
        self.check_error = None;
        self.pending_check = Some((id, manual));
        true
    }

    /// Starts the update. Returns false when there is nothing this copy can
    /// install, or one already runs.
    pub fn begin_install(&mut self, id: ActionId) -> bool {
        let Some(info) = self.info.as_ref().filter(|i| i.installable()) else { return false };
        if self.installing.is_some() {
            return false;
        }
        self.installing = Some(format!("Updating to {}…", info.latest));
        self.pending_install = Some(id);
        true
    }

    /// The menu bar can offer "Update to x.y.z" now.
    pub fn offer(&self) -> Option<&str> {
        self.info.as_ref().filter(|i| i.installable() && self.installing.is_none()).map(|i| i.latest.as_str())
    }

    /// Why the update failed, once.
    pub fn take_failure(&mut self) -> Option<ActionError> {
        self.failure.take()
    }

    /// Applies an update event or the end of a check or an update.
    pub fn apply(&mut self, event: &BarEvent) -> bool {
        match event {
            BarEvent::Update(info) => {
                self.info = Some(info.clone());
                true
            }
            BarEvent::ActionProgress { id, note } if self.pending_install == Some(*id) => {
                self.installing = Some(note.clone());
                true
            }
            BarEvent::ActionFinished { id, outcome } if self.pending_check.is_some_and(|(p, _)| p == *id) => {
                let manual = self.pending_check.take().is_some_and(|(_, m)| m);
                self.checking = false;
                if let Err(e) = outcome {
                    tracing::info!("update check failed: {}", e.message);
                    if manual {
                        self.check_error = Some(e.message.clone());
                    }
                }
                true
            }
            BarEvent::ActionFinished { id, outcome } if self.pending_install == Some(*id) => {
                self.pending_install = None;
                self.installing = None;
                if let Err(e) = outcome {
                    self.failure = Some(e.clone());
                }
                true
            }
            _ => false,
        }
    }
}

/// Stored settings as an entity, so the label follows a change at once.
#[derive(Debug, Clone, Default)]
pub struct Prefs {
    /// The values.
    pub settings: crate::settings::Settings,
    /// Where they live; `None` in fixtures and tests (nothing is written).
    pub path: Option<PathBuf>,
}

impl Prefs {
    /// Changes the settings and writes them.
    pub fn update(&mut self, change: impl FnOnce(&mut crate::settings::Settings)) {
        change(&mut self.settings);
        if let Some(path) = &self.path
            && let Err(e) = self.settings.save(path)
        {
            tracing::warn!("could not save {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::model::{Memory, Repair, SimState};
    use crate::source::fixture::Fixture;

    fn model(fixture: Fixture) -> BarModel {
        let mut m = BarModel::default();
        m.apply(&BarEvent::Snapshot(Box::new(fixture.snapshot())));
        m
    }

    /// Sample plus three lease simulators: stopped and free, running and
    /// free, stopped and leased.
    fn with_lease_sims() -> BarModel {
        let mut m = model(Fixture::Sample);
        let base = m.shut_down()[0].clone();
        let lease_sim = |udid: &str, state: SimState, leased: bool| {
            let mut s = base.clone();
            s.udid = udid.into();
            s.name = format!("{LEASE_SIM_PREFIX}{}", udid.to_lowercase());
            s.state = state;
            s.lease = leased.then(|| crate::model::LeaseInfo {
                owner: "claude".into(),
                since: chrono::Utc::now(),
                expires_at: chrono::Utc::now() + chrono::Duration::minutes(10),
            });
            s
        };
        for sim in [
            lease_sim("AAAA", SimState::Shutdown, false),
            lease_sim("BBBB", SimState::Booted, false),
            lease_sim("CCCC", SimState::Shutdown, true),
        ] {
            m.apply(&BarEvent::Simulator(Box::new(sim)));
        }
        m
    }

    #[test]
    fn leased_simulators_cannot_be_deleted() {
        let mut m = with_lease_sims();
        let leased = m.row("CCCC").unwrap().clone();
        assert!(m.delete_blocked(&leased).is_some());
        m.ask_delete("CCCC");
        assert_eq!(m.confirm_delete, None);
        assert!(m.take_delete().is_empty());
    }

    #[test]
    fn deleting_one_asks_first_and_skips_rows_that_became_leased() {
        let mut m = model(Fixture::Sample);
        let udid = m.shut_down()[0].udid.clone();
        m.ask_delete(&udid);
        assert_eq!(m.confirm_delete, Some(DeleteAsk::One(udid.clone())));
        assert_eq!(m.expanded.as_deref(), Some(udid.as_str()));
        assert_eq!(m.take_delete(), vec![udid.clone()]);
        assert_eq!(m.confirm_delete, None);

        // A lease starts while the question shows: nothing is deleted.
        m.ask_delete(&udid);
        let lease =
            crate::model::LeaseInfo { owner: "ci".into(), since: chrono::Utc::now(), expires_at: chrono::Utc::now() };
        m.apply(&BarEvent::Lease { udid: udid.clone(), lease: Some(lease) });
        assert!(m.take_delete().is_empty());
    }

    #[test]
    fn question_goes_away_with_its_row() {
        let mut m = model(Fixture::Sample);
        let udid = m.shut_down()[0].udid.clone();
        m.ask_delete(&udid);
        m.apply(&BarEvent::SimulatorRemoved { udid: udid.clone() });
        assert_eq!(m.confirm_delete, None);
        // Opening another row closes the question too.
        let other = m.shut_down()[0].udid.clone();
        m.ask_delete(&other);
        m.toggle(&m.booted()[0].udid.clone());
        assert_eq!(m.confirm_delete, None);
    }

    #[test]
    fn leftovers_are_stopped_unleased_lease_simulators() {
        let mut m = with_lease_sims();
        let left: Vec<_> = m.leftover_lease_sims().iter().map(|r| r.udid.clone()).collect();
        assert_eq!(left, vec!["AAAA".to_string()], "running spares and leased ones stay");
        m.ask_delete_leftovers();
        assert_eq!(m.confirm_delete, Some(DeleteAsk::Leftovers));
        assert_eq!(m.take_delete(), vec!["AAAA".to_string()]);
        // None left over: nothing to ask.
        let mut plain = model(Fixture::Sample);
        plain.ask_delete_leftovers();
        assert_eq!(plain.confirm_delete, None);
    }

    #[test]
    fn delete_words() {
        let mut m = model(Fixture::Sample);
        let running = m.booted()[0].clone();
        let (title, detail) = BarModel::delete_question(&running);
        assert_eq!(title, format!("Delete {}?", running.name));
        assert!(detail.starts_with("It stops first."));
        let stopped = m.shut_down()[0].clone();
        assert!(!BarModel::delete_question(&stopped).1.contains("stops"));
        assert_eq!(BarModel::leftovers_question(1).0, "Delete 1 leftover lease simulator?");
        assert_eq!(m.leftovers_line(3, true), "3 left over from agents, deleted after 1 day unused");
        assert_eq!(m.leftovers_line(3, false), "3 left over from agents");
        assert_eq!(
            m.deletion_note(true).as_deref(),
            Some("fast-ios deletes the ones it made once nobody has used them for 1 day.")
        );
        assert_eq!(m.deletion_note(false), None);
        m.delete_after_days = Some(7);
        assert_eq!(m.leftovers_line(1, true), "1 left over from agents, deleted after 7 days unused");
        m.delete_after_days = Some(0);
        assert_eq!(m.leftovers_line(1, true), "1 left over from agents");
        m.panel_closed();
        assert_eq!(m.confirm_delete, None);
    }

    #[test]
    fn snapshot_fills_sections() {
        let m = model(Fixture::Sample);
        assert_eq!(m.load, LoadState::Loaded);
        assert_eq!(m.booted().len(), 2);
        assert_eq!(m.shut_down().len(), 2);
        assert_eq!(m.light_count(), 3);
        assert_eq!(m.running_light().len(), 2);
        assert!(m.running_full().is_empty());
        assert_eq!(m.slimmable_total, 173);
    }

    #[test]
    fn busy_row_keeps_its_section_and_failure_shows_a_banner() {
        let mut m = model(Fixture::Sample);
        let udid = m.booted()[0].udid.clone();
        assert!(m.begin(ActionId(1), &udid, "Making it full.".into(), "Could not make it full".into()));
        // A second action on the same row is refused while it runs.
        assert!(!m.begin(ActionId(2), &udid, "x".into(), "y".into()));
        // The simulator restarts: it is shut down for a moment.
        let mut stopped = m.row(&udid).unwrap().clone();
        stopped.state = SimState::Shutdown;
        m.apply(&BarEvent::Simulator(Box::new(stopped)));
        assert!(m.booted().iter().any(|r| r.udid == udid), "stays with the running ones while busy");
        m.apply(&BarEvent::ActionFinished {
            id: ActionId(1),
            outcome: Err(ActionError { message: "simctl failed.".into(), next_step: Some("Try again.".into()) }),
        });
        assert!(m.busy.is_empty());
        assert!(m.shut_down().iter().any(|r| r.udid == udid));
        let banner = m.banner.clone().unwrap();
        assert_eq!(banner.title, "Could not make it full");
        assert_eq!(banner.detail, "simctl failed. Try again.");
        // A new action clears the banner.
        assert!(m.begin(ActionId(3), &udid, "n".into(), "f".into()));
        assert!(m.banner.is_none());
    }

    #[test]
    fn progress_updates_the_note() {
        let mut m = model(Fixture::Sample);
        let udid = m.rows[0].udid.clone();
        m.begin(ActionId(5), &udid, "Reading the app.".into(), "f".into());
        m.apply(&BarEvent::ActionProgress { id: ActionId(5), note: "Making it light.".into() });
        assert_eq!(m.busy[&udid], "Making it light.");
        assert!(!m.apply(&BarEvent::ActionProgress { id: ActionId(99), note: "x".into() }));
        assert!(!m.finish(ActionId(99), Ok(())));
    }

    #[test]
    fn live_memory_and_leases() {
        let mut m = model(Fixture::Sample);
        let udid = m.rows[0].udid.clone();
        let memory = Some(Memory { bytes: 1, processes: 2 });
        assert!(m.apply(&BarEvent::Memory { udid: udid.clone(), memory, boot_age_secs: Some(5) }));
        assert_eq!(m.row(&udid).unwrap().memory, memory);
        assert!(m.row(&udid).unwrap().is_settling());
        assert!(m.apply(&BarEvent::Lease { udid: udid.clone(), lease: None }));
        assert!(!m.apply(&BarEvent::Memory { udid: "nope".into(), memory: None, boot_age_secs: None }));
        assert!(m.apply(&BarEvent::SimulatorRemoved { udid: udid.clone() }));
        assert!(m.row(&udid).is_none());
    }

    #[test]
    fn unavailable_daemon() {
        let mut m = BarModel::default();
        m.apply(&BarEvent::Connection(Connection::Unavailable("down".into())));
        assert_eq!(m.load, LoadState::Unavailable("down".into()));
        m.apply(&BarEvent::Connection(Connection::Connected));
        assert_eq!(m.load, LoadState::Loading);
        // With a list on screen, a dropped connection keeps the list.
        let mut m = model(Fixture::Sample);
        m.apply(&BarEvent::Connection(Connection::Unavailable("down".into())));
        assert_eq!(m.load, LoadState::Loaded);
        m.apply(&BarEvent::LoadFailed("simctl".into()));
        assert_eq!(m.load, LoadState::Loaded);
    }

    #[test]
    fn sections_say_what_is_in_use() {
        let mut m = model(Fixture::InUse);
        let shown = |m: &BarModel| -> Vec<(Usage, Vec<String>)> {
            m.sections().into_iter().map(|(u, rows)| (u, rows.iter().map(|r| r.name.clone()).collect())).collect()
        };
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let stopped = (Usage::Stopped, list(&["iPhone 17e", "iPhone Air"]));
        assert_eq!(
            shown(&m),
            vec![
                (Usage::InUse, list(&["iPad Pro 13-inch (M5)", "iPhone 18 Pro Max"])),
                (Usage::Reserved, list(&["fast-ios-lease-2954debe"])),
                (Usage::Free, list(&["iPhone 18"])),
                (Usage::OpenedByYou, list(&["iPhone 18 Pro"])),
                stopped.clone(),
            ]
        );
        // The lease ends: it is free, not opened by you.
        let udid = m.sections()[0].1[0].udid.clone();
        m.apply(&BarEvent::Lease { udid, lease: None });
        assert_eq!(shown(&m)[2], (Usage::Free, list(&["iPad Pro 13-inch (M5)", "iPhone 18"])));

        // A lease on a stopped simulator: taken, but not in use.
        let mut m = with_lease_sims();
        assert_eq!(m.usage(m.row("CCCC").unwrap()), Usage::Reserved);
        m.rows.retain(|r| !r.is_booted());
        assert_eq!(m.idle_title(), "No simulators running");
        assert_eq!(m.idle_detail(), "1 is reserved by an agent but not running, so it uses no memory.");
        assert!(m.sections().iter().all(|(usage, _)| *usage != Usage::InUse));
    }

    #[test]
    fn the_stopped_section_starts_closed_and_the_arrow_keys_skip_it() {
        let mut m = model(Fixture::Sample);
        let (running, stopped) = (m.booted()[1].udid.clone(), m.shut_down()[0].udid.clone());
        assert!(!m.shows_rows(Usage::Stopped) && m.shows_rows(Usage::Free));
        m.move_selection(10);
        assert_eq!(m.selected.as_ref(), Some(&running), "stops at the last row shown");

        m.toggle_stopped();
        m.ask_delete(&stopped);
        m.move_selection(10);
        m.toggle_stopped();
        assert_eq!((&m.expanded, &m.selected, &m.confirm_delete), (&None, &None, &None));

        // What is open in another section stays open.
        m.toggle(&running);
        m.toggle_stopped();
        m.toggle_stopped();
        assert_eq!(m.expanded.as_ref(), Some(&running));

        m.toggle_stopped();
        m.panel_closed();
        assert!(!m.stopped_open);
    }

    #[test]
    fn selection_moves_in_list_order() {
        let mut m = model(Fixture::Sample);
        m.toggle_stopped();
        let order: Vec<String> = m.sections().into_iter().flat_map(|(_, r)| r).map(|r| r.udid.clone()).collect();
        m.move_selection(1);
        assert_eq!(m.selected.as_ref(), Some(&order[0]));
        m.move_selection(1);
        m.move_selection(1);
        m.move_selection(1);
        m.move_selection(1);
        assert_eq!(m.selected.as_ref(), Some(&order[3]), "stops at the end");
        m.move_selection(-10);
        assert_eq!(m.selected.as_ref(), Some(&order[0]));
        m.toggle_selected();
        assert_eq!(m.expanded.as_ref(), Some(&order[0]));
        m.toggle_selected();
        assert_eq!(m.expanded, None);
        m.panel_closed();
        assert_eq!(m.selected, None);
        let mut up = model(Fixture::Sample);
        up.toggle_stopped();
        up.move_selection(-1);
        assert_eq!(up.selected.as_ref(), Some(&order[3]));
    }

    #[test]
    fn keep_light_summaries() {
        let m = model(Fixture::Sample);
        assert_eq!(m.keep_light_summary(true), "On. 3 of 4 simulators are light. New simulators start light.");
        let m = model(Fixture::TurningLight);
        assert_eq!(
            m.keep_light_summary(true),
            "On. 2 of 4 simulators are light. iPad Pro 13-inch (M5) is running full and starts light next time."
        );
        let m = model(Fixture::TurningFull);
        assert_eq!(
            m.keep_light_summary(false),
            "Off. Simulators run full, as Xcode set them up. iPhone 18 Pro stays light until it restarts."
        );
        let m = model(Fixture::Empty);
        assert_eq!(m.keep_light_summary(true), "On. The next simulator you create starts light.");
    }

    #[test]
    fn header_words() {
        let m = model(Fixture::Sample);
        assert_eq!(m.changing_note(), None);
        assert_eq!(BarModel::savings_summary(m.savings.as_ref().unwrap()), "2 light simulators running.");
        let m = model(Fixture::TurningFull);
        assert_eq!(
            m.changing_note().unwrap(),
            "iPhone 18 Pro runs light until it restarts, then full. iPad Pro 13-inch (M5) is running full."
        );
        let m = model(Fixture::Empty);
        assert_eq!(m.idle_title(), "No simulators running");
        let m = model(Fixture::Measuring);
        assert_eq!(m.idle_title(), "Nothing saved yet");
        assert_eq!(m.idle_detail(), "Measuring memory. This takes a few seconds after boot.");
        let mut m = model(Fixture::Measuring);
        let udid = m.rows[0].udid.clone();
        m.begin(ActionId(1), &udid, "Stopping.".into(), "f".into());
        assert_eq!(m.idle_detail(), "iPhone 18 Pro: Stopping.");
    }

    #[test]
    fn light_without_a_full_size_shows_what_is_in_use() {
        let mut m = model(Fixture::Sample);
        m.savings = None;
        let light: Vec<String> = m.running_light().iter().map(|r| r.udid.clone()).collect();
        m.rows.retain(|r| !r.is_booted() || light.contains(&r.udid));
        m.booted_when_started.clear();
        assert!(!light.is_empty());
        assert_eq!(m.in_use_only(), m.using_now());
        assert!(m.in_use_only().is_some());
        assert!(m.in_use_detail().contains("light simulator"));
        // Measuring, or a simulator running full, still says so instead.
        assert_eq!(model(Fixture::Measuring).in_use_only(), None);
        assert_eq!(model(Fixture::TurningFull).in_use_only(), None);
    }

    #[test]
    fn basis_words() {
        let mut s = Fixture::Sample.snapshot().savings.unwrap();
        s.source = BaselineSource::Estimated;
        assert!(BarModel::basis_text(&s).contains("2,845 MB"));
        s.source = BaselineSource::SameModel(fios_core::json::date::now());
        assert!(BarModel::basis_text(&s).contains("same model"));
        s.source = BaselineSource::Measured(fios_core::json::date::now());
        assert!(BarModel::basis_text(&s).contains("measured on this simulator"));
    }

    #[test]
    fn action_notes() {
        let m = model(Fixture::Sample);
        let running_light = m.rows[0].clone();
        let stopped_full = m.rows[3].clone();
        assert_eq!(m.make_light_note(&stopped_full, &ProfileChoice::Last), "Making it light.");
        assert_eq!(
            m.make_light_note(&running_light, &ProfileChoice::Last),
            "Making it light while it runs. No restart."
        );
        let pad = m.rows[1].clone(); // light with the general set; last set is the app's
        assert_eq!(m.make_light_note(&pad, &ProfileChoice::Last), "Making it light. The simulator restarts.");
        assert_eq!(
            m.make_light_note(&pad, &ProfileChoice::EverythingOff),
            "Making it light while it runs. No restart."
        );
        assert_eq!(m.make_light_note(&pad, &ProfileChoice::ForApp("/x.app".into())), "Reading the app.");
        assert_eq!(BarModel::make_full_note(&running_light), "Making it full. The simulator restarts.");
        assert_eq!(BarModel::make_full_note(&stopped_full), "Making it full.");
        assert_eq!(BarModel::boot_note(&stopped_full), "Starting. Its memory figure appears once it is up.");
        assert_eq!(m.last_profile_title().unwrap(), "Light for MyApp");
        assert!(m.make_light_help(true).contains("keeps what MyApp.app needs"));
    }

    #[test]
    fn keep_light_phases() {
        let mut k = KeepLight::default();
        assert!(!k.is_known());
        k.apply(&BarEvent::Snapshot(Box::new(Fixture::Conflict.snapshot())));
        assert!(k.is_known());
        assert!(k.conflict().is_some());
        assert!(k.begin(ActionId(1), true));
        assert!(!k.begin(ActionId(2), true));
        let m = BarModel::default();
        assert_eq!(k.subtitle(&m), "Turning on. Stopped simulators become light now.");
        k.apply(&BarEvent::ActionFinished {
            id: ActionId(1),
            outcome: Err(ActionError { message: "No.".into(), next_step: Some("Stop it.".into()) }),
        });
        assert_eq!(k.phase, HelperPhase::Failed { message: "No.".into(), next_step: "Stop it.".into() });
        k.apply(&BarEvent::Helper(HelperStatus {
            is_on: true,
            agent_installed: true,
            agent_loaded: false,
            conflict: None,
        }));
        assert!(k.is_on());
        assert!(k.helper_paused());
        assert!(k.conflict().is_none());
    }

    #[test]
    fn claude_connect_flow() {
        let mut c = ClaudeConnect::default();
        assert!(c.begin(ActionId(4)));
        assert!(!c.begin(ActionId(5)));
        c.apply(&BarEvent::ActionProgress { id: ActionId(4), note: "Installing".into() });
        assert_eq!(c.working.as_deref(), Some("Installing"));
        c.apply(&BarEvent::Claude(ClaudeStatus::Connected));
        c.apply(&BarEvent::ActionFinished { id: ActionId(4), outcome: Ok(()) });
        assert!(c.just_connected);
        assert!(!c.is_working());
        assert!(c.has_status_row());

        let mut c = ClaudeConnect::default();
        c.begin(ActionId(6));
        c.apply(&BarEvent::ActionFinished { id: ActionId(6), outcome: Ok(()) });
        assert!(c.error.is_some(), "finished but not connected");

        let mut c = ClaudeConnect::default();
        c.show_working_fixture();
        assert!(!c.begin(ActionId(7)));
        assert!(!c.apply(&BarEvent::Claude(ClaudeStatus::Connected)));
        assert!(c.is_working());
    }

    #[test]
    fn relative_times() {
        let now = Local.with_ymd_and_hms(2026, 12, 3, 12, 0, 0).unwrap().with_timezone(&chrono::Utc);
        let ago = |s: i64| relative_time(now - chrono::Duration::seconds(s), now);
        assert_eq!(ago(10), "now");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(42 * 60), "42 minutes ago");
        assert_eq!(ago(2 * 3600 + 5), "2 hours ago");
        assert_eq!(ago(30 * 3600), "yesterday");
        assert_eq!(ago(3 * 86_400), "3 days ago");
        assert_eq!(ago(15 * 86_400), "2 weeks ago");
        assert_eq!(ago(-5), "in the future");
    }

    #[test]
    fn repair_words() {
        let now = fios_core::json::date::now();
        let mut r = Repair {
            failed: false,
            label: Some("com.apple.photoanalysisd".into()),
            feature: Some("Photos & Media Analysis".into()),
            bundle_identifier: "com.example.MyApp".into(),
            repair_ms: Some(1600),
            at: Some(now - chrono::Duration::minutes(42)),
            evidence: None,
        };
        assert_eq!(repair_text(&r, now), "Photos & Media Analysis switched on for MyApp, in 1.6 s, 42 minutes ago.");
        r.failed = true;
        assert_eq!(repair_text(&r, now), "Could not switch on Photos & Media Analysis for MyApp, 42 minutes ago.");
        r.feature = None;
        r.label = None;
        r.at = None;
        assert_eq!(repair_text(&r, now), "Could not switch on A service for MyApp.");
    }

    #[test]
    fn date_formats() {
        let d = Local.with_ymd_and_hms(2026, 12, 1, 22, 41, 0).unwrap().with_timezone(&chrono::Utc);
        assert_eq!(format_date_time(d), "Dec 1, 2026 at 10:41 PM");
        assert_eq!(format_time(d), "10:41 PM");
    }

    /// A check stores what it found; "Update to" shows only for copies
    /// that can update themselves; a failed update reaches the banner once.
    #[test]
    fn updates_from_the_menu_bar() {
        let json = br#"{"schemaVersion":1,"current":"1.0.0","latest":"1.1.0","updateAvailable":true,"installedWith":"app","updated":false,"version":"1.0.0"}"#;
        let info = UpdateInfo::from_json(json).unwrap();
        assert_eq!(info.installed_with, crate::model::InstallMethod::App);
        assert!(info.installable());
        assert!(UpdateInfo::from_json(b"nope").is_none());

        // 1.2.0 on disk, 1.1.1 still running: the button stays until it is gone.
        let on_disk = UpdateInfo { current: "1.2.0".into(), latest: "1.2.0".into(), available: false, ..info.clone() };
        assert!(on_disk.clone().for_running("1.1.1").installable());
        assert!(!on_disk.for_running("1.2.0").installable());
        assert!(crate::model::is_newer("1.10.0", "1.9.9") && !crate::model::is_newer("nope", "1.0.0"));

        let mut u = Updates::default();
        assert!(!u.begin_install(ActionId(1)), "nothing to install before a check");
        assert!(u.begin_check(ActionId(2), true));
        assert!(!u.begin_check(ActionId(3), false), "one check at a time");
        u.apply(&BarEvent::Update(info.clone()));
        u.apply(&BarEvent::ActionFinished { id: ActionId(2), outcome: Ok(()) });
        assert!(!u.checking);
        assert_eq!(u.offer(), Some("1.1.0"));

        assert!(u.begin_install(ActionId(4)));
        assert_eq!(u.offer(), None, "no second button while it runs");
        u.apply(&BarEvent::ActionProgress { id: ActionId(4), note: "Downloading".into() });
        assert_eq!(u.installing.as_deref(), Some("Downloading"));
        u.apply(&BarEvent::ActionFinished { id: ActionId(4), outcome: Err(ActionError::new("no network")) });
        assert!(u.installing.is_none());
        assert_eq!(u.take_failure().map(|e| e.message), Some("no network".into()));
        assert!(u.take_failure().is_none());

        let source_build = UpdateInfo { installed_with: crate::model::InstallMethod::Other, ..info };
        u.apply(&BarEvent::Update(source_build));
        assert_eq!(u.offer(), None);

        assert!(u.begin_check(ActionId(5), true));
        u.apply(&BarEvent::ActionFinished { id: ActionId(5), outcome: Err(ActionError::new("offline")) });
        assert_eq!(u.check_error.as_deref(), Some("offline"));
    }
}
