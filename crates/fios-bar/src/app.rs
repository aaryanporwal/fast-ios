//! Startup, the shared [`Bar`] handle, and the event pump.
//!
//! GPUI owns the main thread. The [`BarSource`] works on threads of its own
//! and pushes [`BarEvent`]s into a channel; one `cx.spawn` task drains it on
//! the main thread and applies each event to the entities in [`Bar`]. Views
//! call [`Bar`]'s methods for actions, which mark the entity busy and hand
//! the action to the source. Nothing here blocks GPUI.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use gpui::{App, AppContext as _, ClipboardItem, Entity, Global, PathPromptOptions, QuitMode};

use crate::model::{SetupCheck, Simulator};
use crate::options::{Appearance, LaunchOptions};
use crate::settings::{self, Settings};
use crate::source::auto::AutoSource;
use crate::source::fixture::FixtureSource;
use crate::source::{ActionId, BarAction, BarEvent, BarSource, ProfileChoice, channel};
use crate::sparkle::{self, Sparkle};
use crate::state::{Banner, BarModel, ClaudeConnect, KeepLight, Prefs, Updates};
use crate::{assets, notify, onboarding, self_test, simulator_notice, status, theme, update_notice};

/// The Mac check's rows, for the onboarding.
#[derive(Debug, Clone, Default)]
pub struct Checks(pub Vec<SetupCheck>);

/// Everything the views share: the state entities and the source. Cheap to
/// clone; read it with [`Bar::get`].
#[derive(Clone)]
pub struct Bar {
    /// Simulators, savings, actions in flight.
    pub model: Entity<BarModel>,
    /// The helper switch.
    pub keep_light: Entity<KeepLight>,
    /// Connect Claude Code.
    pub claude: Entity<ClaudeConnect>,
    /// Updating from the menu bar.
    pub updates: Entity<Updates>,
    /// Stored settings.
    pub prefs: Entity<Prefs>,
    /// The Mac check.
    pub checks: Entity<Checks>,
    /// Launch flags.
    pub options: Rc<LaunchOptions>,
    source: Arc<dyn BarSource>,
    /// Sparkle, when this copy of the app has it.
    sparkle: Option<Rc<Sparkle>>,
    /// Asking macOS to allow notifications, or it said no.
    pub(crate) notices_held: Rc<Cell<bool>>,
    next_id: Rc<Cell<u64>>,
    quitting: Rc<Cell<bool>>,
}

impl Global for Bar {}

impl Bar {
    /// The app's handle.
    pub fn get(cx: &App) -> Bar {
        cx.global::<Bar>().clone()
    }

    fn next_id(&self) -> ActionId {
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        ActionId(id)
    }

    fn perform(&self, id: ActionId, action: BarAction) {
        tracing::debug!(source = self.source.name(), ?id, ?action, "action");
        self.source.perform(id, action);
    }

    /// Runs a row action unless the row is busy.
    fn row_action(&self, cx: &mut App, udid: &str, note: String, failure: String, action: BarAction) {
        let id = self.next_id();
        let started = self.model.update(cx, |m, cx| {
            let ok = m.begin(id, udid, note, failure);
            cx.notify();
            ok
        });
        if started {
            self.perform(id, action);
        }
    }

    fn with_row<R>(&self, cx: &App, udid: &str, f: impl FnOnce(&BarModel, &Simulator) -> R) -> Option<R> {
        let model = self.model.read(cx);
        model.row(udid).map(|row| f(model, row))
    }

    /// Make Light with `choice`.
    pub fn make_light(&self, cx: &mut App, udid: &str, choice: ProfileChoice) {
        let Some((note, name)) = self.with_row(cx, udid, |m, row| (m.make_light_note(row, &choice), row.name.clone()))
        else {
            return;
        };
        let failure = if matches!(choice, ProfileChoice::ForApp(_)) {
            format!("Could not make {name} light for that app")
        } else {
            format!("Could not make {name} light")
        };
        self.row_action(cx, udid, note, failure, BarAction::MakeLight { udid: udid.into(), profile: choice });
    }

    /// "Light for an App…": asks for an app or folder, then makes the row
    /// light for it. The popup stays open while the file dialog is in front.
    pub fn make_light_for_chosen_app(&self, cx: &mut App, udid: &str) {
        let picked = std::env::var("FASTIOSBAR_PICK").ok().filter(|p| !p.is_empty());
        if let Some(path) = picked {
            // Scripts and screenshots: skip the dialog.
            self.make_light(cx, udid, ProfileChoice::ForApp(PathBuf::from(path)));
            return;
        }
        status::hold_open(cx, true);
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Make Light".into()),
        });
        let bar = self.clone();
        let udid = udid.to_string();
        cx.spawn(async move |cx| {
            let result = receiver.await;
            cx.update(|cx| {
                status::hold_open(cx, false);
                if let Ok(Ok(Some(paths))) = result
                    && let Some(path) = paths.into_iter().next()
                {
                    bar.make_light(cx, &udid, ProfileChoice::ForApp(path));
                }
            });
        })
        .detach();
    }

    /// Make Full.
    pub fn make_full(&self, cx: &mut App, udid: &str) {
        let Some((note, name)) = self.with_row(cx, udid, |_, row| (BarModel::make_full_note(row), row.name.clone()))
        else {
            return;
        };
        self.row_action(
            cx,
            udid,
            note,
            format!("Could not make {name} full"),
            BarAction::MakeFull { udid: udid.into() },
        );
    }

    /// Start.
    pub fn boot(&self, cx: &mut App, udid: &str) {
        let Some((note, name)) = self.with_row(cx, udid, |_, row| (BarModel::boot_note(row), row.name.clone())) else {
            return;
        };
        self.row_action(cx, udid, note, format!("Could not start {name}"), BarAction::Boot { udid: udid.into() });
    }

    /// Stop.
    pub fn shut_down(&self, cx: &mut App, udid: &str) {
        let Some(name) = self.with_row(cx, udid, |_, row| row.name.clone()) else { return };
        self.row_action(
            cx,
            udid,
            "Stopping.".into(),
            format!("Could not stop {name}"),
            BarAction::ShutDown { udid: udid.into() },
        );
    }

    /// "Delete…" in a row's More menu: asks in the row first.
    pub fn ask_delete(&self, cx: &mut App, udid: &str) {
        self.model.update(cx, |m, cx| {
            m.ask_delete(udid);
            cx.notify();
        });
    }

    /// "Delete…" beside the leftover lease simulators: asks first.
    pub fn ask_delete_leftovers(&self, cx: &mut App) {
        self.model.update(cx, |m, cx| {
            m.ask_delete_leftovers();
            cx.notify();
        });
    }

    /// "Cancel" on a delete question.
    pub fn cancel_delete(&self, cx: &mut App) {
        self.model.update(cx, |m, cx| {
            m.confirm_delete = None;
            cx.notify();
        });
    }

    /// "Delete" on a delete question: deletes what it asked about.
    pub fn confirm_delete(&self, cx: &mut App) {
        let udids = self.model.update(cx, |m, cx| {
            let udids = m.take_delete();
            cx.notify();
            udids
        });
        if !udids.is_empty() {
            let mut props = serde_json::Map::new();
            props.insert("count".into(), udids.len().into());
            fios_analytics::capture("simulators_deleted", props);
        }
        for udid in udids {
            let Some((note, name)) = self.with_row(cx, &udid, |_, row| {
                (if row.is_booted() { "Stopping and deleting." } else { "Deleting." }.to_string(), row.name.clone())
            }) else {
                continue;
            };
            self.row_action(
                cx,
                &udid,
                note,
                format!("Could not delete {name}"),
                BarAction::Delete { udid: udid.clone() },
            );
        }
    }

    /// Copy Simulator ID.
    pub fn copy_udid(&self, cx: &mut App, udid: &str) {
        cx.write_to_clipboard(ClipboardItem::new_string(udid.to_string()));
    }

    /// The helper switch.
    pub fn set_helper(&self, cx: &mut App, on: bool) {
        fios_analytics::capture("keep_light_changed", usage_props([("on", on)]));
        let id = self.next_id();
        let started = self.keep_light.update(cx, |k, cx| {
            let ok = k.begin(id, on);
            cx.notify();
            ok
        });
        if started {
            self.perform(id, BarAction::SetHelper { on });
        }
    }

    /// Connect Claude Code.
    pub fn connect_claude(&self, cx: &mut App) {
        fios_analytics::capture("claude_code_connect", serde_json::Map::new());
        let id = self.next_id();
        let started = self.claude.update(cx, |c, cx| {
            let ok = c.begin(id);
            cx.notify();
            ok
        });
        if started {
            self.perform(id, BarAction::ConnectClaude);
        }
    }

    /// Reads Claude Code's state again (each time the panel opens).
    pub fn refresh_claude(&self, cx: &App) {
        if self.claude.read(cx).can_refresh() {
            self.perform(self.next_id(), BarAction::RefreshClaude);
        }
    }

    /// Asks whether a newer release is out. `manual` is the menu's
    /// Check for Updates, which shows a failure; the timer's checks only log it.
    pub fn check_for_updates(&self, cx: &mut App, manual: bool) {
        let id = self.next_id();
        let started = self.updates.update(cx, |u, cx| {
            let ok = u.begin_check(id, manual);
            cx.notify();
            ok
        });
        if started {
            match &self.sparkle {
                Some(sparkle) => sparkle.look(id, cx),
                None => self.perform(id, BarAction::CheckForUpdates),
            }
        }
    }

    /// A check nobody asked for (the timer, and each time the panel opens),
    /// unless Check Automatically is off.
    pub fn check_for_updates_automatically(&self, cx: &mut App) {
        if !self.prefs.read(cx).settings.skip_update_checks {
            self.check_for_updates(cx, false);
        }
    }

    /// "Update to x.y.z".
    pub fn install_update(&self, cx: &mut App) {
        let id = self.next_id();
        let started = self.updates.update(cx, |u, cx| {
            let ok = u.begin_install(id);
            cx.notify();
            ok
        });
        if started {
            match &self.sparkle {
                Some(sparkle) => sparkle.update(id, cx),
                None => self.perform(id, BarAction::InstallUpdate),
            }
        }
    }

    /// Runs the Mac check (onboarding).
    pub fn run_checks(&self) {
        self.perform(self.next_id(), BarAction::RunChecks);
    }

    /// Reads everything again ("Try Again", and after the switch changes).
    pub fn refresh(&self) {
        self.perform(self.next_id(), BarAction::Refresh);
    }

    /// Updates go through Sparkle.
    pub fn has_sparkle(&self) -> bool {
        self.sparkle.is_some()
    }

    /// Dismisses the failed-action banner.
    pub fn dismiss_banner(&self, cx: &mut App) {
        self.model.update(cx, |m, cx| {
            m.banner = None;
            cx.notify();
        });
    }

    /// Quits, stopping the source first.
    pub fn quit(&self, cx: &mut App) {
        self.quitting.set(true);
        self.source.stop();
        fios_analytics::flush(std::time::Duration::from_secs(2));
        cx.quit();
    }

    /// [`Bar::quit`] was called; the process ends a moment later.
    pub fn has_quit(&self) -> bool {
        self.quitting.get()
    }
}

/// Boolean event properties, for [`fios_analytics::capture`].
pub fn usage_props<const N: usize>(pairs: [(&str, bool); N]) -> serde_json::Map<String, serde_json::Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), serde_json::Value::Bool(v))).collect()
}

/// Starts sending usage analytics (after the first-launch choice).
pub fn start_usage() {
    fios_analytics::capture("app_opened", serde_json::Map::new());
    fios_analytics::start_periodic_flush(std::time::Duration::from_secs(300));
}

/// Applies one event to every entity that cares.
fn dispatch(bar: &Bar, event: BarEvent, cx: &mut App) {
    if let BarEvent::Checks(checks) = &event {
        let checks = checks.clone();
        bar.checks.update(cx, |c, cx| {
            c.0 = checks;
            cx.notify();
        });
        return;
    }
    bar.model.update(cx, |m, cx| {
        if m.apply(&event) {
            cx.notify();
        }
    });
    let was_working = bar.keep_light.read(cx).is_working();
    bar.keep_light.update(cx, |k, cx| {
        if k.apply(&event) {
            cx.notify();
        }
    });
    if was_working && !bar.keep_light.read(cx).is_working() {
        // The switch changed simulators; read them again.
        bar.refresh();
    }
    bar.claude.update(cx, |c, cx| {
        if c.apply(&event) {
            cx.notify();
        }
    });
    let failure = bar.updates.update(cx, |u, cx| {
        if u.apply(&event) {
            cx.notify();
        }
        u.take_failure()
    });
    if let Some(e) = failure {
        let detail = match e.next_step {
            Some(next) => format!("{} {next}", e.message),
            None => e.message,
        };
        bar.model.update(cx, |m, cx| {
            m.banner = Some(Banner { title: "Could not update fast-ios".into(), detail });
            cx.notify();
        });
    }
    if matches!(event, BarEvent::Update(_)) {
        update_notice::announce(cx);
    }
    if let BarEvent::Relaunch(app) = event {
        relaunch(bar, &app, cx);
    }
}

/// Opens the copy of the app an update installed, once this one has quit:
/// while it runs, macOS would only bring it to the front.
fn relaunch(bar: &Bar, app: &std::path::Path, cx: &mut App) {
    tracing::info!(app = %app.display(), "opening the updated app");
    let spawned = std::process::Command::new("/bin/sh")
        .args(["-c", OPEN_AFTER_EXIT, &app.to_string_lossy(), &std::process::id().to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match spawned {
        Ok(_) => bar.quit(cx),
        Err(e) => tracing::warn!("could not open {}: {e}", app.display()),
    }
}

/// Waits up to 30 s for process $1 to end, then opens $0.
const OPEN_AFTER_EXIT: &str =
    r#"i=0; while kill -0 "$1" 2>/dev/null && [ $i -lt 150 ]; do sleep 0.2; i=$((i+1)); done; exec /usr/bin/open "$0""#;

/// How often the bar looks for a low-memory notice and for alerts to post.
const NOTICE_EVERY: Duration = Duration::from_secs(2);

/// The low-memory notice waiting requests write, while it is live: active
/// and rewritten in the last 20 seconds.
pub fn read_memory_notice() -> Option<Banner> {
    let n: fios_core::model::MemoryNotice =
        fios_host::fsx::read_json(&fios_host::paths::state_file("memory-notice.json"))?;
    let fresh = (chrono::Utc::now() - n.updated_at).num_seconds() <= 20;
    (n.active && fresh).then_some(Banner { title: n.title, detail: n.detail })
}

/// Shows the low-memory notice while agents wait for a simulator, so a
/// slow screenshot is never a mystery, and posts their notifications.
fn schedule_memory_notice(bar: &Bar, cx: &mut App) {
    let bar = bar.clone();
    let mut watch = simulator_notice::Watch::new();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(NOTICE_EVERY).await;
            let notice = read_memory_notice();
            let alert = simulator_notice::read();
            let delete_after = read_delete_after();
            cx.update(|cx| {
                watch.look(alert, notice.is_some(), &bar, cx);
                if bar.model.read(cx).memory_notice != notice {
                    bar.model.update(cx, |m, cx| {
                        m.memory_notice = notice;
                        cx.notify();
                    });
                }
                if bar.model.read(cx).delete_after_days != delete_after {
                    bar.model.update(cx, |m, cx| {
                        m.delete_after_days = delete_after;
                        cx.notify();
                    });
                }
            });
        }
    })
    .detach();
}

/// `deleteAfterDays` in `pool.json` (`fast-ios pool --delete-after`).
fn read_delete_after() -> Option<i64> {
    let config: serde_json::Value = fios_host::fsx::read_json(&fios_host::paths::state_file("pool.json"))?;
    config.get("deleteAfterDays")?.as_i64()
}

/// How long after launch the first update check runs, and how often after.
const FIRST_UPDATE_CHECK: Duration = Duration::from_secs(20);
const UPDATE_CHECK_EVERY: Duration = Duration::from_secs(5 * 60);

/// Checks for updates soon after launch and then every few minutes, unless
/// the person turned it off. Opening the panel checks too.
fn schedule_update_checks(bar: &Bar, cx: &mut App) {
    let bar = bar.clone();
    cx.spawn(async move |cx| {
        let mut wait = FIRST_UPDATE_CHECK;
        loop {
            cx.background_executor().timer(wait).await;
            wait = UPDATE_CHECK_EVERY;
            cx.update(|cx| {
                bar.check_for_updates_automatically(cx);
            });
        }
    })
    .detach();
}

/// Runs the app. Returns when it quits.
pub fn run(options: LaunchOptions) {
    let application = gpui_platform::application().with_assets(assets::BarAssets).with_quit_mode(QuitMode::Explicit);
    application.on_reopen(|cx| {
        if onboarding::bring_to_front(cx) {
            return;
        }
        status::open_anywhere(cx);
    });
    application.run(move |cx| start(options, cx));
}

fn start(options: LaunchOptions, cx: &mut App) {
    let source: Arc<dyn BarSource> = match options.fixture {
        Some(fixture) => Arc::new(FixtureSource::new(fixture)),
        // The daemon when it answers, else direct mode (FASTIOS_DAEMON=off:
        // always direct), switching to the daemon when it appears.
        None => Arc::new(AutoSource::new()),
    };
    let (self_test, self_test_update) = (options.self_test, options.self_test_update);
    start_with(options, source, cx);
    if self_test {
        self_test::run(cx);
    } else if self_test_update {
        self_test::run_update(cx);
    }
}

/// Starts the app on `source`; tests call it with one that answers at once.
pub(crate) fn start_with(options: LaunchOptions, source: Arc<dyn BarSource>, cx: &mut App) {
    gpui_component::init(cx);
    fios_analytics::configure("app", env!("CARGO_PKG_VERSION"));
    if options.fixture.is_some() || options.is_debug_launch() || options.show_onboarding || options.label_dir.is_some()
    {
        // Screenshot and test launches are not real use.
        fios_analytics::suspend();
    }
    cx.set_activation_policy(gpui::ActivationPolicy::Accessory);

    if let Some(appearance) = options.appearance {
        theme::force(cx, appearance == Appearance::Dark);
    } else {
        theme::apply(cx, cx.window_appearance(), Some(theme::Accent::read_system()));
    }

    let (sink, mut events) = channel();
    tracing::info!(source = source.name(), "data source");

    let prefs = if options.fixture.is_some() {
        // Fixtures never write the real settings.
        Prefs { settings: Settings::default(), path: None }
    } else {
        let path = settings::default_path();
        Prefs { settings: Settings::load(&path, Settings::from_swift_defaults), path: Some(path) }
    };
    let mut model = BarModel::default();
    if let Some((title, detail)) = options.fixture.and_then(|f| f.banner()) {
        model.banner = Some(Banner { title, detail });
    }
    let mut claude = ClaudeConnect::default();
    if options.claude_working {
        claude.show_working_fixture();
    }
    // Canned data has canned updates.
    let sparkle =
        if options.fixture.is_none() || options.self_test_update { Sparkle::start(sink.clone()) } else { None };
    if options.fixture.is_none() {
        sparkle::finish_update();
    }
    let bar = Bar {
        model: cx.new(|_| model),
        keep_light: cx.new(|_| KeepLight::default()),
        claude: cx.new(|_| claude),
        updates: cx.new(|_| Updates::default()),
        prefs: cx.new(|_| prefs),
        checks: cx.new(|_| Checks::default()),
        options: Rc::new(options.clone()),
        source: source.clone(),
        sparkle,
        notices_held: Rc::default(),
        next_id: Rc::new(Cell::new(0)),
        quitting: Rc::default(),
    };
    cx.set_global(bar.clone());

    // The pump: source events, applied on the main thread.
    let pump_bar = bar.clone();
    cx.spawn(async move |cx| {
        while let Some(event) = events.next().await {
            cx.update(|cx| dispatch(&pump_bar, event, cx));
        }
        tracing::debug!("event stream ended");
    })
    .detach();
    source.start(sink);
    bar.refresh_claude(cx);
    schedule_update_checks(&bar, cx);
    if options.fixture.is_none() {
        schedule_memory_notice(&bar, cx);
    }

    status::init(cx);
    notify::init(cx);
    update_notice::init(cx);

    let onboarding_done = bar.prefs.read(cx).settings.onboarding_done;
    // Nothing is recorded before the first-launch choice (onboarding has
    // the switch); after it, `start_usage` runs on every launch.
    if onboarding_done {
        start_usage();
    }
    if options.show_onboarding
        || options.fixture.is_some_and(|f| f.is_onboarding())
        || (!onboarding_done && !options.is_debug_launch())
    {
        onboarding::show(cx);
    }
}
