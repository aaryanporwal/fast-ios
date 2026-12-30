//! Updates through Sparkle, for the app from the DMG or the install script.
//!
//! Sparkle finds the newest version, quietly, and the panel shows its own
//! "Update to x.y.z" button. The button opens Sparkle's window, which does
//! the rest: download, signature check, quit, replace, reopen, and an error
//! message when one of these fails. A Homebrew or source build has no
//! Sparkle and updates through `fast-ios update` (`source::local`).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use fios_sparkle::{Event, Updater};
use gpui::App;

use crate::model::{InstallMethod, UpdateInfo};
use crate::source::{ActionError, ActionId, BarEvent, EventSink};

/// How long a click on Update waits for a check that is under way.
const BUSY_LIMIT: Duration = Duration::from_secs(60);
const BUSY_POLL: Duration = Duration::from_millis(100);

/// The running Sparkle updater and the check it is busy with.
pub struct Sparkle {
    updater: Updater,
    checking: Rc<Cell<Option<ActionId>>>,
    sink: EventSink,
}

impl Sparkle {
    /// Starts Sparkle when this app has it.
    pub fn start(sink: EventSink) -> Option<Rc<Self>> {
        let checking = Rc::new(Cell::new(None));
        let (events, pending) = (sink.clone(), checking.clone());
        let started = Updater::start(move |event| {
            tracing::info!(?event, "sparkle");
            if event == Event::Relaunching {
                leave_note();
            }
            for e in bar_events(event, &pending) {
                events.send(e);
            }
        })?;
        match started {
            Ok(updater) => Some(Rc::new(Self { updater, checking, sink })),
            Err(e) => {
                tracing::warn!("Sparkle did not start, updating with `fast-ios update` instead: {e}");
                None
            }
        }
    }

    /// Looks for a newer version, showing nothing. Runs after the current
    /// GPUI update: Sparkle can call back into AppKit.
    pub fn look(self: &Rc<Self>, id: ActionId, cx: &App) {
        let this = self.clone();
        cx.spawn(async move |_| {
            this.checking.set(Some(id));
            // Busy: its window is open, or a check is under way.
            if !this.updater.look() {
                this.checking.set(None);
                this.sink.send(BarEvent::ActionFinished { id, outcome: Ok(()) });
            }
        })
        .detach();
    }

    /// Opens Sparkle's window. Opening the panel starts a check, and Sparkle
    /// ignores the click until that has ended, so wait for it.
    pub fn update(self: &Rc<Self>, id: ActionId, cx: &App) {
        let this = self.clone();
        cx.spawn(async move |cx| {
            let mut waited = Duration::ZERO;
            let mut opened = this.updater.update();
            while !opened && waited < BUSY_LIMIT {
                cx.background_executor().timer(BUSY_POLL).await;
                waited += BUSY_POLL;
                opened = this.updater.update();
            }
            let outcome =
                if opened { Ok(()) } else { Err(ActionError::new("The updater is busy. Try again in a minute.")) };
            this.sink.send(BarEvent::ActionFinished { id, outcome });
        })
        .detach();
    }
}

/// What the bar's state hears of a Sparkle event.
fn bar_events(event: Event, checking: &Cell<Option<ActionId>>) -> Vec<BarEvent> {
    let running = env!("CARGO_PKG_VERSION").to_string();
    let found = |latest: String, available: bool| {
        BarEvent::Update(UpdateInfo { current: running.clone(), latest, available, installed_with: InstallMethod::App })
    };
    match event {
        Event::Found(version) => vec![found(version, true)],
        Event::UpToDate => vec![found(running.clone(), false)],
        // Sparkle's own window has shown a failed update; a failed check is
        // for the Updates menu.
        Event::Finished(failure) => checking
            .take()
            .map(|id| BarEvent::ActionFinished { id, outcome: failure.map_or(Ok(()), |e| Err(ActionError::new(e))) })
            .into_iter()
            .collect(),
        Event::Relaunching => Vec::new(),
    }
}

/// Tells the next start that Sparkle has just updated the app.
fn note() -> PathBuf {
    crate::settings::state_dir().join("after-update")
}

fn leave_note() {
    if let Err(e) = std::fs::write(note(), env!("CARGO_PKG_VERSION")) {
        tracing::warn!("{}: {e}", note().display());
    }
}

/// On the first start after a Sparkle update: `fast-ios _after-update`,
/// which restarts the background helper and updates the Claude Code plugin.
pub fn finish_update() {
    if std::fs::remove_file(note()).is_err() {
        return;
    }
    let Some(cli) = crate::source::local::cli() else { return };
    std::thread::spawn(move || {
        let done = std::process::Command::new(cli)
            .arg("_after-update")
            .env("FASTIOS_NO_ANALYTICS", "1")
            .stdin(std::process::Stdio::null())
            .output();
        match done {
            Ok(out) => tracing::info!("after the update: {}", String::from_utf8_lossy(&out.stdout).trim()),
            Err(e) => tracing::warn!("after the update: {e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_ends_once_and_a_window_ends_none() {
        let checking = Cell::new(Some(ActionId(7)));
        let found = bar_events(Event::Found("99.0.0".into()), &checking);
        assert!(matches!(&found[..], [BarEvent::Update(i)] if i.installable() && i.latest == "99.0.0"));
        let end = bar_events(Event::Finished(None), &checking);
        assert!(matches!(&end[..], [BarEvent::ActionFinished { id: ActionId(7), outcome: Ok(()) }]));
        // The update window's end belongs to no check.
        assert!(bar_events(Event::Finished(Some("offline".into())), &checking).is_empty());
        checking.set(Some(ActionId(8)));
        let failed = bar_events(Event::Finished(Some("offline".into())), &checking);
        assert!(matches!(&failed[..], [BarEvent::ActionFinished { outcome: Err(e), .. }] if e.message == "offline"));
        let none = bar_events(Event::UpToDate, &checking);
        assert!(matches!(&none[..], [BarEvent::Update(i)] if !i.available));
    }
}
