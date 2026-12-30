//! `--self-test`: the app clicks through itself, then quits.
//!
//! [`script`] clicks the tiger, goes through onboarding, opens, uses and
//! closes the panel, and quits with the Quit button. It runs in two places:
//!
//! - in the built app, before a release: `cargo xtask smoke` starts
//!   `FastIOSBar --self-test` and fails unless it passes and exits with 0
//!   (a crash is an abort, so it never does);
//! - in the unit tests below, on every `cargo test`, without a screen.
//!
//! The tiger is clicked through its own `NSStatusBarButton`. Buttons in the
//! windows get mouse events at the place they were last drawn, so a click
//! goes through GPUI's hit testing like a real one. [`mark`] records those
//! places, and does nothing outside a self test.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use gpui::{
    AnyElement, AnyWindowHandle, App, AsyncApp, Bounds, IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, PlatformInput, SharedString, Styled as _, canvas, div,
};

use crate::app::Bar;
use crate::source::fixture::Fixture;
use crate::{onboarding, status};

/// Between two looks at the app.
const POLL: Duration = Duration::from_millis(50);
/// How long a step may take.
const TIMEOUT: Duration = Duration::from_secs(20);
/// A click that changed nothing is tried again after this long: the button
/// may have been disabled, or the window still moving.
const CLICK_AGAIN: Duration = Duration::from_secs(2);

/// How long Sparkle may take to download, install and quit this app.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(90);

type Places = HashMap<SharedString, (AnyWindowHandle, Bounds<Pixels>)>;

thread_local! {
    /// Where each marked element was last drawn; `None` outside a self test.
    static PLACES: RefCell<Option<Places>> = const { RefCell::new(None) };
}

/// Lets a self test find and click `element` by `id`. Returns the element
/// unchanged in normal use.
pub fn mark(id: impl Into<SharedString>, element: impl IntoElement) -> AnyElement {
    if PLACES.with_borrow(Option::is_none) {
        return element.into_any_element();
    }
    let id = id.into();
    let probe = canvas(
        move |bounds, window, _| {
            let place = (window.window_handle(), bounds);
            PLACES.with_borrow_mut(|places| places.as_mut().map(|p| p.insert(id, place)));
        },
        |_, _, _, _| {},
    );
    div().relative().child(element).child(probe.absolute().top_0().left_0().size_full()).into_any_element()
}

/// Runs the script in the app and exits with 1 when a step fails. When all
/// pass, the script's last step has quit the app.
pub fn run(cx: &mut App) {
    play(cx, async |cx| script(cx).await);
}

/// Runs [`update_script`]; when all goes well Sparkle ends the app.
pub fn run_update(cx: &mut App) {
    play(cx, async |cx| update_script(cx).await);
}

fn play(cx: &mut App, script: impl AsyncFnOnce(&AsyncApp) -> Step + 'static) {
    PLACES.with_borrow_mut(|places| *places = Some(Places::new()));
    cx.spawn(async move |cx| {
        if let Err(e) = script(cx).await {
            status::hook(format!("self-test failed: {e}"));
            std::process::exit(1);
        }
    })
    .detach();
}

type Step = Result<(), String>;

fn step(name: &str) {
    status::hook(format!("self-test: {name}"));
}

/// Everything a new user does first. Needs [`Fixture::FirstLaunch`].
async fn script(cx: &AsyncApp) -> Step {
    let first = Fixture::FirstLaunch.snapshot().simulators.first().map(|s| s.udid.clone()).unwrap_or_default();
    let has_tiger = cx.update(|cx| status::has_item(cx));
    if cfg!(target_os = "macos") && !has_tiger {
        return Err("there is no menu bar item".into());
    }

    step("onboarding opens");
    until(cx, "the first page", |_| shows("get-started")).await?;

    if has_tiger {
        step("the tiger opens and closes the panel");
        until(cx, "the tiger in the menu bar", |cx| status::item_is_placed(cx)).await?;
        click_tiger(cx, "the panel to open", |cx| status::panel_is_open(cx) && shows("quit")).await?;
        click_tiger(cx, "the panel to close", |cx| !status::panel_is_open(cx)).await?;
    }

    step("onboarding, page by page");
    click(cx, "get-started", "the Mac check", |_| shows("continue")).await?;
    click(cx, "continue", "the setup page", |_| shows("finish")).await?;
    click(cx, "back", "the Mac check again", |_| shows("continue")).await?;
    click(cx, "continue", "the setup page again", |_| shows("finish")).await?;
    click(cx, "finish", "the last page", |_| shows("show-menu-bar")).await?;
    click(cx, "show-menu-bar", "the panel instead of onboarding", move |cx| {
        !onboarding::is_open(cx) && shows("quit") && (status::panel_is_open(cx) || !has_tiger)
    })
    .await?;

    step("a simulator's row and its actions");
    click(cx, format!("row-{first}"), "the row's actions", |_| shows("make-full")).await?;
    click(cx, "make-full", "the simulator to be full", |_| shows("make-light")).await?;
    click(cx, "make-light", "the simulator to be light", |_| shows("make-full")).await?;

    step("the Keep simulators light switch");
    let helper_is = |on: bool| {
        move |cx: &mut App| {
            let keep_light = Bar::get(cx).keep_light.read(cx);
            keep_light.is_on() == on && !keep_light.is_working()
        }
    };
    click(cx, "keep-light", "the switch to be off", helper_is(false)).await?;
    click(cx, "keep-light", "the switch to be on", helper_is(true)).await?;

    step("the Options menu");
    let label_mode = |cx: &mut App| Bar::get(cx).prefs.read(cx).settings.menu_bar_shows;
    let before = cx.update(label_mode);
    click(cx, "options", "the menu to change what the menu bar shows", move |cx| {
        // The menu has the focus once it is open: choose with the keyboard.
        press("down", cx);
        press("down", cx);
        press("enter", cx);
        label_mode(cx) != before
    })
    .await?;

    step("the question Quit asks");
    click(cx, "quit", "the question", |_| shows("quit-keep")).await?;
    click(cx, "quit-cancel", "the question to go away", |_| shows("quit")).await?;

    if has_tiger {
        step("the panel closes and opens again");
        click_tiger(cx, "the panel to close", |cx| !status::panel_is_open(cx)).await?;
        click_tiger(cx, "the panel to open", |cx| status::panel_is_open(cx) && shows("quit")).await?;
    }

    step("the panel in a normal window");
    cx.update(status::show_window);
    until(cx, "the window", |cx| status::window_is_open(cx) && !status::panel_is_open(cx) && shows("quit")).await?;
    // As when fast-ios is opened again from Finder.
    cx.update(status::open_anywhere);
    until(cx, "the panel again", |_| shows("quit")).await?;

    step("quit");
    click(cx, "quit", "the question", |_| shows("quit-keep")).await?;
    status::hook("self-test passed");
    click(cx, "quit-keep", "the app to quit", |cx| Bar::get(cx).has_quit()).await
}

/// A real update, as a person does it: Update in the panel, then Sparkle's
/// Install Update and Install and Relaunch. Ends only when it fails; up to
/// 1.2.0 the old app stayed up and this would have said so.
async fn update_script(cx: &AsyncApp) -> Step {
    if !cx.update(|cx| Bar::get(cx).has_sparkle()) {
        return Err("Sparkle did not start".into());
    }
    step("the panel offers the update");
    until(cx, "the tiger in the menu bar", |cx| status::item_is_placed(cx)).await?;
    click_tiger(cx, "Update beside Quit", |cx| status::panel_is_open(cx) && shows("update")).await?;
    step("Update opens Sparkle's window");
    click(cx, "update", "Sparkle's window", |_| fios_sparkle::has_default_button()).await?;
    step("Sparkle installs it and quits this app");
    let mut waited = Duration::ZERO;
    while waited < UPDATE_TIMEOUT {
        // Outside any GPUI update, as a real click is.
        fios_sparkle::click_default_button();
        cx.background_executor().timer(CLICK_AGAIN).await;
        waited += CLICK_AGAIN;
    }
    Err(format!("the old app still runs after {}s", UPDATE_TIMEOUT.as_secs()))
}

/// The element with this id was drawn in the last frame.
fn shows(id: &str) -> bool {
    PLACES.with_borrow(|places| places.as_ref().is_some_and(|p| p.contains_key(id)))
}

fn place(id: &str) -> Option<(AnyWindowHandle, Bounds<Pixels>)> {
    PLACES.with_borrow(|places| places.as_ref()?.get(id).copied())
}

/// Forgets every place and has the windows draw again, so [`shows`] tells
/// what is on screen now.
async fn look_again(cx: &AsyncApp) {
    PLACES.with_borrow_mut(|places| places.as_mut().map(HashMap::clear));
    cx.refresh();
    cx.background_executor().timer(POLL).await;
}

async fn wait(cx: &AsyncApp, limit: Duration, done: &mut impl FnMut(&mut App) -> bool) -> bool {
    let mut waited = Duration::ZERO;
    while waited < limit {
        look_again(cx).await;
        if cx.update(&mut *done) {
            return true;
        }
        waited += POLL;
    }
    false
}

async fn until(cx: &AsyncApp, what: &str, mut done: impl FnMut(&mut App) -> bool) -> Step {
    if wait(cx, TIMEOUT, &mut done).await { Ok(()) } else { Err(format!("waited {}s for {what}", TIMEOUT.as_secs())) }
}

/// Runs `act` until `done`, a few times if need be.
async fn act_until(
    cx: &AsyncApp,
    what: &str,
    mut act: impl FnMut() -> Step,
    mut done: impl FnMut(&mut App) -> bool,
) -> Step {
    let mut waited = Duration::ZERO;
    let mut last = Ok(());
    while waited < TIMEOUT {
        look_again(cx).await;
        last = act();
        if last.is_ok() && wait(cx, CLICK_AGAIN, &mut done).await {
            return Ok(());
        }
        waited += if last.is_ok() { CLICK_AGAIN } else { POLL };
    }
    last.and_then(|()| Err(format!("waited {}s for {what}", TIMEOUT.as_secs())))
}

async fn click_tiger(cx: &AsyncApp, what: &str, done: impl FnMut(&mut App) -> bool) -> Step {
    let act = || {
        // The click itself runs outside the update, as AppKit's do.
        let click = cx.update(|cx| status::item_clicker(cx)).ok_or("the menu bar item is gone")?;
        click();
        Ok(())
    };
    act_until(cx, &format!("{what} after clicking the tiger"), act, done).await
}

async fn click(cx: &AsyncApp, id: impl Into<SharedString>, what: &str, done: impl FnMut(&mut App) -> bool) -> Step {
    let id = id.into();
    let act = || {
        let (window, bounds) = place(&id).ok_or_else(|| format!("`{id}` is not on screen"))?;
        cx.update(|cx| click_at(window, bounds, cx)).map_err(|e| format!("the window with `{id}` is gone: {e}"))
    };
    act_until(cx, &format!("{what} after clicking `{id}`"), act, done).await
}

fn click_at(window: AnyWindowHandle, bounds: Bounds<Pixels>, cx: &mut App) -> Result<(), String> {
    let (position, button, modifiers) = (bounds.center(), MouseButton::Left, Modifiers::default());
    window
        .update(cx, |_, window, cx| {
            let moved = MouseMoveEvent { position, pressed_button: None, modifiers };
            let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
            let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
            window.dispatch_event(PlatformInput::MouseMove(moved), cx);
            window.dispatch_event(PlatformInput::MouseDown(down), cx);
            window.dispatch_event(PlatformInput::MouseUp(up), cx);
        })
        .map_err(|e| e.to_string())
}

/// Presses a key in the window with the panel.
fn press(key: &'static str, cx: &mut App) {
    let (Some((window, _)), Ok(key)) = (place("options"), Keystroke::parse(key)) else { return };
    let _ = window.update(cx, |_, window, cx| window.dispatch_keystroke(key, cx));
}

#[cfg(test)]
mod tests;
