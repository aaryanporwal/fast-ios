//! What every Mac notification of the app shares: who may post, asking macOS
//! for permission, and clicks.
//!
//! macOS asks the person to allow notifications the first time there is one
//! to show, not at launch. GPUI posts without waiting for that answer, which
//! can lose the first notification, so this asks first and then posts.

use gpui::App;

use crate::app::Bar;
use crate::status;

/// Canned data must not post on a real Mac; tests post to GPUI's fake one.
pub fn can_post(bar: &Bar) -> bool {
    let off = matches!(std::env::var("FASTIOS_NOTIFY").as_deref(), Ok("0" | "false" | "no" | "off"));
    !off && (cfg!(test) || bar.options.fixture.is_none())
}

/// A click on any notification opens the panel.
pub fn init(cx: &mut App) {
    if can_post(&Bar::get(cx)) {
        cx.on_system_notification_response(|_, cx| status::open_anywhere(cx));
    }
}

/// Runs `post` once macOS allows notifications. Drops it while macOS is
/// still asking, and after a no until the app starts again.
pub fn when_allowed(bar: &Bar, cx: &mut App, post: impl FnOnce(&Bar, &mut App) + 'static) {
    if bar.notices_held.replace(true) {
        return;
    }
    let bar = bar.clone();
    let allowed = cx.background_executor().spawn(permission::ask());
    cx.spawn(async move |cx| {
        if allowed.await {
            cx.update(|cx| {
                bar.notices_held.set(false);
                post(&bar, cx);
            });
        }
    })
    .detach();
}

#[cfg(all(target_os = "macos", not(test)))]
mod permission {
    use std::cell::Cell;

    use block2::RcBlock;
    use futures::channel::oneshot;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError};
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};

    /// Whether macOS lets the app notify. Shows its question the first time;
    /// later it answers at once with what the person chose.
    pub async fn ask() -> bool {
        match request() {
            Some(answer) => answer.await.unwrap_or(false),
            None => false,
        }
    }

    fn request() -> Option<oneshot::Receiver<bool>> {
        // The notification center aborts outside an app bundle (`cargo run`).
        NSBundle::mainBundle().bundleIdentifier()?;
        let (sender, answer) = oneshot::channel();
        let sender = Cell::new(Some(sender));
        let done = RcBlock::new(move |granted: Bool, _: *mut NSError| {
            if let Some(sender) = sender.take() {
                let _ = sender.send(granted.as_bool());
            }
        });
        UNUserNotificationCenter::currentNotificationCenter().requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &done,
        );
        Some(answer)
    }
}

#[cfg(any(not(target_os = "macos"), test))]
mod permission {
    pub async fn ask() -> bool {
        true
    }
}
