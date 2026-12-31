//! One Mac notification for each new version, for people who rarely open the
//! panel. Clicking it opens the panel, where the Update button is.

use gpui::{App, SystemNotification};

use crate::app::Bar;
use crate::model::UpdateInfo;
use crate::settings::Settings;
use crate::{model, notify, status};

/// A later notification replaces the one before it.
const TAG: &str = "new-version";

/// Takes away a notification about this version or an older one: the
/// person has updated since.
pub fn init(cx: &mut App) {
    let bar = Bar::get(cx);
    if !notify::can_post(&bar) {
        return;
    }
    let announced = bar.prefs.read(cx).settings.announced_version.clone();
    if announced.is_some_and(|v| !model::is_newer(&v, env!("CARGO_PKG_VERSION"))) {
        cx.dismiss_system_notification(TAG).detach();
    }
}

/// `info` is a version this copy can install and nobody has been told about.
fn is_news(info: &UpdateInfo, settings: &Settings) -> bool {
    settings.onboarding_done
        && !settings.skip_update_notices
        && info.installable()
        && settings.announced_version.as_deref().is_none_or(|told| model::is_newer(&info.latest, told))
}

/// The version to tell about now.
fn news(bar: &Bar, cx: &App) -> Option<String> {
    let info = bar.updates.read(cx).info.as_ref()?;
    is_news(info, &bar.prefs.read(cx).settings).then(|| info.latest.clone())
}

/// After each check: tells about a new version, once.
pub fn announce(cx: &mut App) {
    let bar = Bar::get(cx);
    if !notify::can_post(&bar) || news(&bar, cx).is_none() {
        return;
    }
    if on_screen(cx) {
        post_or_note(&bar, cx);
        return;
    }
    notify::when_allowed(&bar, cx, post_or_note);
}

/// The Update button is in front of the person already.
fn on_screen(cx: &mut App) -> bool {
    status::panel_is_open(cx) || status::window_is_open(cx)
}

/// Posts, unless the panel shows the version, and remembers it either way.
/// Looks again at what is new: the answer to macOS can take hours.
fn post_or_note(bar: &Bar, cx: &mut App) {
    let Some(latest) = news(bar, cx) else { return };
    if !on_screen(cx) {
        cx.show_system_notification(SystemNotification {
            tag: TAG.into(),
            title: format!("fast-ios {latest} is out").into(),
            body: format!("You have {}. Click to open fast-ios and update.", env!("CARGO_PKG_VERSION")).into(),
            actions: Vec::new(),
        });
    }
    bar.prefs.update(cx, |prefs, _| prefs.update(|s| s.announced_version = Some(latest)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::InstallMethod;

    #[test]
    fn each_version_is_news_once() {
        let info = |latest: &str, available, installed_with| UpdateInfo {
            current: "1.0.0".into(),
            latest: latest.into(),
            available,
            installed_with,
        };
        let new = info("1.1.0", true, InstallMethod::App);
        let mut s = Settings { onboarding_done: true, ..Settings::default() };
        assert!(is_news(&new, &s));
        assert!(is_news(&info("1.1.0", true, InstallMethod::Homebrew), &s));
        assert!(!is_news(&info("1.0.0", false, InstallMethod::App), &s), "nothing newer");
        assert!(!is_news(&info("1.1.0", true, InstallMethod::Other), &s), "a checkout cannot install it");
        s.announced_version = Some("1.1.0".into());
        assert!(!is_news(&new, &s), "told already");
        assert!(!is_news(&info("1.0.9", true, InstallMethod::App), &s), "1.1.0 was withdrawn");
        assert!(is_news(&info("1.2.0", true, InstallMethod::App), &s));
        s.skip_update_notices = true;
        assert!(!is_news(&info("1.2.0", true, InstallMethod::App), &s), "turned off");
        let fresh = Settings::default();
        assert!(!is_news(&new, &fresh), "not during the first-launch setup");
    }
}
