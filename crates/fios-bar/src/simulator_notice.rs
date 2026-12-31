//! Mac notifications about agents waiting for a simulator. The waiting
//! `fast-ios` command writes one to the state folder; the app posts it, so
//! macOS shows the fast-ios name and icon.

use fios_core::Date;
use fios_core::model::{ALERT_FILE, SimulatorAlert};
use gpui::{App, SystemNotification};

use crate::app::Bar;
use crate::notify;

/// A later notification replaces the one before it.
const TAG: &str = "simulator";

/// Seconds after which an alert is old news.
const FRESH_FOR: i64 = 30;

/// The alert last written, if any.
pub fn read() -> Option<SimulatorAlert> {
    fios_host::fsx::read_json(&fios_host::paths::state_file(ALERT_FILE))
}

fn is_fresh(alert: &SimulatorAlert) -> bool {
    (chrono::Utc::now() - alert.at).num_seconds() <= FRESH_FOR
}

/// Posts each alert once, and takes "Waiting" away when nobody waits.
#[derive(Default)]
pub struct Watch {
    seen: Option<Date>,
    waiting_shown: bool,
}

impl Watch {
    /// Alerts from before the app started are not news.
    pub fn new() -> Self {
        Self { seen: Some(chrono::Utc::now()), waiting_shown: false }
    }

    /// Looks at the last alert and at whether anyone still waits.
    pub fn look(&mut self, alert: Option<SimulatorAlert>, anyone_waits: bool, bar: &Bar, cx: &mut App) {
        if let Some(alert) = alert
            && self.seen.is_none_or(|seen| alert.at > seen)
        {
            self.seen = Some(alert.at);
            // Not during the first-launch setup.
            if notify::can_post(bar) && bar.prefs.read(cx).settings.onboarding_done && is_fresh(&alert) {
                self.waiting_shown = alert.waiting;
                notify::when_allowed(bar, cx, move |_, cx| post(alert, cx));
                return;
            }
        }
        if self.waiting_shown && !anyone_waits {
            self.waiting_shown = false;
            cx.dismiss_system_notification(TAG).detach();
        }
    }
}

/// The answer to macOS's question can take hours, so looks at the time again.
fn post(alert: SimulatorAlert, cx: &mut App) {
    if is_fresh(&alert) {
        cx.show_system_notification(SystemNotification {
            tag: TAG.into(),
            title: alert.title.into(),
            body: alert.body.into(),
            actions: Vec::new(),
        });
    }
}
