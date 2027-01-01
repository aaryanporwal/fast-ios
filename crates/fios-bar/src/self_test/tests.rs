//! The app's windows without a screen: the real startup code, GPUI's test
//! platform, a fake menu bar item and canned data.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::TestAppContext;

use super::*;
use crate::options::LaunchOptions;
use crate::source::fixture::FixtureSource;

/// Starts the app as `FastIOSBar <args>` does.
fn start(cx: &mut TestAppContext, args: &[&str]) -> Arc<FixtureSource> {
    gpui_status_item::fake::install();
    PLACES.with_borrow_mut(|places| *places = Some(Places::new()));
    // The fixture answers from a thread of its own.
    cx.executor().allow_parking();
    let options = LaunchOptions::parse(std::iter::once("FastIOSBar").chain(args.iter().copied()));
    let fixture = options.fixture.expect("tests run on canned data");
    let source = Arc::new(FixtureSource::with_delay(fixture, Duration::ZERO));
    cx.update(|cx| crate::app::start_with(options, source.clone(), cx));
    source
}

/// Runs a script to its end, moving the test clock along.
fn play(cx: &mut TestAppContext, script: impl AsyncFnOnce(&AsyncApp) -> Step + 'static) {
    let result = Rc::new(RefCell::new(None));
    let slot = result.clone();
    cx.spawn(async move |cx| {
        let outcome = script(&cx).await;
        *slot.borrow_mut() = Some(outcome);
    })
    .detach();
    while result.borrow().is_none() {
        cx.executor().advance_clock(POLL);
        cx.run_until_parked();
        // Real time, for the fixture's thread.
        std::thread::sleep(Duration::from_millis(2));
    }
    let outcome = result.borrow_mut().take();
    if let Some(Err(e)) = outcome {
        panic!("{e}");
    }
}

/// The same clicks `cargo xtask smoke` makes in the built app. In 1.1.0 the
/// first click on the tiger aborted.
#[gpui::test]
fn the_release_script(cx: &mut TestAppContext) {
    start(cx, &["--self-test"]);
    play(cx, async |cx| script(cx).await);
}

#[gpui::test]
fn skip_for_now_opens_the_panel(cx: &mut TestAppContext) {
    start(cx, &["--fixture", "first-launch"]);
    play(cx, async |cx| {
        click(cx, "skip-for-now", "the panel", |cx| status::panel_is_open(cx) && !onboarding::is_open(cx)).await
    });
}

/// The last page points at the tiger; opening the panel takes the bubble
/// away. This is the path that aborted in 1.1.0.
#[gpui::test]
fn the_hint_goes_when_the_panel_opens(cx: &mut TestAppContext) {
    start(cx, &["--fixture", "finished"]);
    play(cx, async |cx| {
        until(cx, "the bubble", |cx| status::hint_is_shown(cx)).await?;
        click_tiger(cx, "the panel", |cx| status::panel_is_open(cx) && !status::hint_is_shown(cx)).await
    });
}

#[gpui::test]
fn onboarding_opens_the_window(cx: &mut TestAppContext) {
    start(cx, &["--fixture", "finished"]);
    play(cx, async |cx| {
        click(cx, "open-window", "the window", |cx| {
            status::window_is_open(cx) && !status::panel_is_open(cx) && !onboarding::is_open(cx)
        })
        .await
    });
}

#[gpui::test]
fn the_information_button_explains_reserved(cx: &mut TestAppContext) {
    start(cx, &["--fixture", "in-use", "--open-menu"]);
    play(cx, async |cx| {
        until(cx, "the panel", |cx| status::panel_is_open(cx) && shows("about-reserved")).await?;
        click(cx, "about-reserved", "what Reserved means", |_| shows("reserved-info")).await
    });
}

#[gpui::test]
fn escape_closes_the_panel(cx: &mut TestAppContext) {
    start(cx, &["--fixture", "sample", "--open-menu"]);
    play(cx, async |cx| {
        until(cx, "the panel", |cx| status::panel_is_open(cx) && shows("options")).await?;
        cx.update(|cx| press("escape", cx));
        until(cx, "the panel to close", |cx| !status::panel_is_open(cx)).await
    });
}

#[gpui::test]
fn the_stopped_section_opens_and_closes(cx: &mut TestAppContext) {
    start(cx, &["--fixture", "long", "--open-menu"]);
    play(cx, async |cx| {
        until(cx, "the panel, with Stopped closed", |cx| status::panel_is_open(cx) && shows("stopped")).await?;
        let open = |cx: &mut App| Bar::get(cx).model.read(cx).stopped_open;
        click(cx, "stopped", "its rows", move |cx| open(cx)).await?;
        click(cx, "stopped", "no rows", move |cx| !open(cx)).await
    });
}

/// Every canned state opens under the tiger, closes, and opens in a window.
#[gpui::test]
fn every_fixture_opens_everywhere(cx: &mut TestAppContext) {
    // One app per state: a test context holds one.
    for fixture in Fixture::ALL {
        let mut cx = cx.new_app();
        start(&mut cx, &["--fixture", fixture.name()]);
        play(&mut cx, async |cx| {
            click_tiger(cx, "the panel", |cx| status::panel_is_open(cx) && shows("quit")).await?;
            click_tiger(cx, "the panel to close", |cx| !status::panel_is_open(cx)).await?;
            cx.update(status::show_window);
            until(cx, "the window", |cx| status::window_is_open(cx) && shows("quit")).await
        });
    }
}

/// The functions other code calls while something is being updated: from
/// inside the popup's own update, the strictest place there is.
#[gpui::test]
fn status_functions_are_safe_inside_an_update(cx: &mut TestAppContext) {
    start(cx, &["--fixture", "sample"]);
    for act in
        [status::open_menu as fn(&mut App), status::show_window, status::open_anywhere, status::hide_hint, |cx| {
            status::hold_open(cx, true)
        }]
    {
        cx.update(|cx| status::inside_every_update(cx, act));
        cx.run_until_parked();
    }
}

/// A release published after the check at launch: opening the panel shows
/// Update, long before the timer's next look.
#[gpui::test]
fn opening_the_panel_finds_a_new_release(cx: &mut TestAppContext) {
    let source = start(cx, &["--fixture", "sample"]);
    cx.executor().advance_clock(Duration::from_secs(20));
    play(cx, async |cx| {
        until(cx, "the check at launch", |cx| {
            let updates = Bar::get(cx).updates.read(cx);
            updates.info.is_some() && !updates.checking
        })
        .await
    });
    cx.update(|cx| assert_eq!(Bar::get(cx).updates.read(cx).offer(), None));
    source.publish("999.0.0");
    play(cx, async |cx| click_tiger(cx, "Update beside Quit", |cx| status::panel_is_open(cx) && shows("update")).await);
}

/// Check Automatically off: opening the panel asks nobody.
#[gpui::test]
fn opening_the_panel_respects_check_automatically(cx: &mut TestAppContext) {
    let source = start(cx, &["--fixture", "sample"]);
    source.publish("999.0.0");
    cx.update(|cx| {
        let prefs = Bar::get(cx).prefs.clone();
        prefs.update(cx, |p, _| p.update(|s| s.skip_update_checks = true));
    });
    play(cx, async |cx| click_tiger(cx, "the panel", |cx| status::panel_is_open(cx) && shows("quit")).await);
    cx.run_until_parked();
    cx.update(|cx| assert!(!Bar::get(cx).updates.read(cx).checking && Bar::get(cx).updates.read(cx).info.is_none()));
}

/// Looks for updates as the timer does, and waits for the answer.
fn check(cx: &mut TestAppContext) {
    cx.update(|cx| Bar::get(cx).check_for_updates_automatically(cx));
    play(cx, async |cx| {
        until(cx, "the check", |cx| {
            let updates = Bar::get(cx).updates.read(cx);
            updates.info.is_some() && !updates.checking
        })
        .await
    });
    cx.run_until_parked();
}

fn set_up(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.set_app_identity("dev.fast-ios.app", "fast-ios");
        let prefs = Bar::get(cx).prefs.clone();
        prefs.update(cx, |p, _| p.update(|s| s.onboarding_done = true));
    });
}

/// One notification per version, however often the timer looks; a click
/// opens the panel with its Update button.
#[gpui::test]
fn a_new_version_notifies_once(cx: &mut TestAppContext) {
    let source = start(cx, &["--fixture", "sample"]);
    set_up(cx);
    check(cx);
    assert_eq!(cx.shown_system_notifications(), []);
    source.publish("999.0.0");
    check(cx);
    check(cx);
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "fast-ios 999.0.0 is out");
    source.publish("999.1.0");
    check(cx);
    assert_eq!(cx.shown_system_notifications().len(), 2);

    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: shown[0].tag.clone(),
        action_id: None,
    });
    play(cx, async |cx| until(cx, "the panel", |cx| status::panel_is_open(cx) && shows("update")).await);
}

/// The panel is open and shows Update: a notification would repeat it, now
/// or later.
#[gpui::test]
fn an_open_panel_needs_no_notification(cx: &mut TestAppContext) {
    let source = start(cx, &["--fixture", "sample"]);
    set_up(cx);
    source.publish("999.0.0");
    play(cx, async |cx| {
        click_tiger(cx, "Update beside Quit", |cx| status::panel_is_open(cx) && shows("update")).await?;
        click_tiger(cx, "the panel to close", |cx| !status::panel_is_open(cx)).await
    });
    check(cx);
    assert_eq!(cx.shown_system_notifications(), []);
}

/// A waiting agent's notification is posted once, as fast-ios, and goes
/// away with the wait; "ready" replaces it and stays.
#[gpui::test]
fn a_wait_for_a_simulator_notifies(cx: &mut TestAppContext) {
    use crate::simulator_notice::Watch;
    use fios_core::model::SimulatorAlert;

    start(cx, &["--fixture", "sample"]);
    set_up(cx);
    let mut watch = Watch::new();
    let now = chrono::Utc::now();
    let alert = |waiting, title: &str, secs: i64| {
        Some(SimulatorAlert {
            waiting,
            title: title.into(),
            body: "b".into(),
            at: now + chrono::Duration::seconds(secs),
        })
    };
    let mut look = |alert, anyone_waits, cx: &mut TestAppContext| {
        cx.update(|cx| watch.look(alert, anyone_waits, &Bar::get(cx), cx));
        cx.run_until_parked();
    };
    let delivered = |cx: &TestAppContext| -> Vec<String> {
        cx.delivered_system_notifications().iter().map(|n| n.title.to_string()).collect()
    };

    look(alert(true, "Old", -5), true, cx);
    assert!(delivered(cx).is_empty(), "written before the app started");
    look(alert(true, "Waiting", 1), true, cx);
    look(alert(true, "Waiting", 1), true, cx);
    assert_eq!(cx.shown_system_notifications().len(), 1);
    look(alert(true, "Waiting", 1), false, cx);
    assert!(delivered(cx).is_empty(), "nobody waits any more");

    look(alert(true, "Waiting", 2), true, cx);
    look(alert(false, "Ready", 3), true, cx);
    look(alert(false, "Ready", 3), false, cx);
    assert_eq!(delivered(cx), ["Ready"]);
}
