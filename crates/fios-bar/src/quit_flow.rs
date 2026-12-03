//! Quit says once that the background helper keeps running, and offers to
//! turn it off too. After that first time, Quit just quits.
//!
//! The Swift app asked in an `NSAlert`. Here the question is drawn in the
//! panel's footer, in place of the Quit button, so it stays GPUI.

use std::time::Duration;

use gpui::App;

use crate::app::Bar;

/// What Quit does first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstStep {
    /// Quit now.
    QuitNow,
    /// Ask whether to keep simulators light.
    Ask,
}

/// The answer to the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// "Quit and Keep Light".
    KeepLight,
    /// "Turn Off and Quit".
    TurnOff,
    /// "Cancel".
    Cancel,
}

/// The question's title.
pub const TITLE: &str = "Keep simulators light after you quit?";
/// The question's sentence.
pub const DETAIL: &str = "The menu bar icon goes away, but fast-ios keeps running in the background and new simulators still start light. To make simulators full again, turn it off too.";

/// Ask only while the helper is on and the question was never answered.
pub fn first_step(keep_light_on: bool, explained: bool) -> FirstStep {
    if keep_light_on && !explained { FirstStep::Ask } else { FirstStep::QuitNow }
}

/// Quit pressed. Returns true when the panel should show the question.
pub fn quit(cx: &mut App) -> bool {
    let bar = Bar::get(cx);
    let on = bar.keep_light.read(cx).is_on();
    let explained = bar.prefs.read(cx).settings.quit_explained;
    match first_step(on, explained) {
        FirstStep::QuitNow => {
            bar.quit(cx);
            false
        }
        FirstStep::Ask => true,
    }
}

/// The question answered.
pub fn answer(cx: &mut App, choice: Choice) {
    let bar = Bar::get(cx);
    match choice {
        Choice::Cancel => {}
        Choice::KeepLight => {
            bar.prefs.update(cx, |p, _| p.update(|s| s.quit_explained = true));
            bar.quit(cx);
        }
        Choice::TurnOff => {
            bar.prefs.update(cx, |p, _| p.update(|s| s.quit_explained = true));
            bar.set_helper(cx, false);
            // Quit once the change has finished, whatever its outcome.
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(200)).await;
                    let done = cx.update(|cx| !bar.keep_light.read(cx).is_working());
                    if done {
                        break;
                    }
                }
                cx.update(|cx| bar.quit(cx));
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_once_and_only_while_on() {
        assert_eq!(first_step(true, false), FirstStep::Ask);
        assert_eq!(first_step(true, true), FirstStep::QuitNow);
        assert_eq!(first_step(false, false), FirstStep::QuitNow);
        assert_eq!(first_step(false, true), FirstStep::QuitNow);
    }
}
