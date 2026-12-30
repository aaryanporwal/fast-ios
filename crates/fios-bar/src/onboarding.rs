//! First launch: what fast-ios does with a check of the Mac, the setup
//! choices, and what happened (Swift: `Onboarding.swift`).
//!
//! The Swift flow had four pages; this one has three with the same
//! outcomes. The Mac check sits under the welcome text, and Connect Claude
//! Code is one of the setup choices instead of a page of its own.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, FontWeight, Global, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowBounds,
    WindowHandle, WindowOptions, div, point, prelude::FluentBuilder as _, px, size,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Root, Sizable as _, h_flex, v_flex};

use crate::app::Bar;
use crate::app_setup::{self, LoginItemState, login_item};
use crate::assets::IconName;
use crate::events::redraw_on_change;
use crate::fit::Tip as _;
use crate::intro;
use crate::model::{CheckStatus, ClaudeStatus, SetupAction, SetupCheck};
use crate::self_test::mark;
use crate::source::fixture::Fixture;
use crate::state::{BarModel, HelperPhase, KeepLight};
use crate::status;
use crate::theme::{BarThemeExt as _, Palette, text};
use crate::widgets::{self, secondary};

/// The last page.
pub const DONE_PAGE: usize = 2;

/// How a choice turned out, on the done page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Done as chosen.
    Done,
    /// Left off.
    Off,
    /// Needs the person.
    Problem,
}

/// The onboarding's choices and results, without a window.
#[derive(Debug, Clone, PartialEq)]
pub struct OnboardingState {
    /// 0 welcome and check, 1 set up, 2 done.
    pub page: usize,
    /// "Keep simulators light".
    pub keep_light_choice: bool,
    /// "Install the command line tool".
    pub install_cli: bool,
    /// "Open at login"; off by default, the person opts in.
    pub open_at_login: bool,
    /// "Connect Claude Code".
    pub connect_claude: bool,
    /// "Share anonymous usage data"; on by default, the person can opt out.
    pub share_usage: bool,
    /// Where `fast-ios` already is, if anywhere: nothing to install then.
    pub cli_already_at: Option<PathBuf>,
    /// Finish pressed, choices running.
    pub applying: bool,
    /// The choices ran.
    pub applied: bool,
    /// What installing the tool said.
    pub cli_result: Option<String>,
    /// Installing the tool failed.
    pub cli_failed: bool,
    /// The login item after Finish.
    pub login_state: LoginItemState,
    /// The Claude Code choice was offered (Claude Code was found without the
    /// plugin).
    pub offered_claude: bool,
    /// Canned results (`checks-fail`, `login-approval`, `finished`).
    pub fixture: Option<Fixture>,
}

impl OnboardingState {
    /// A fresh onboarding at `page` (`--onboarding-page`; the Swift app's
    /// pages 2 and 3 are this one's page 1).
    pub fn new(fixture: Option<Fixture>, page: usize, cli_already_at: Option<PathBuf>) -> Self {
        let mut state = Self {
            page: page.min(DONE_PAGE),
            keep_light_choice: true,
            install_cli: cli_already_at.is_none(),
            open_at_login: false,
            connect_claude: true,
            share_usage: true,
            cli_already_at,
            applying: false,
            applied: false,
            cli_result: None,
            cli_failed: false,
            login_state: LoginItemState::Off,
            offered_claude: false,
            fixture,
        };
        if page >= 3 {
            state.page = 1;
            state.offered_claude = true;
        }
        if matches!(fixture, Some(Fixture::LoginApproval | Fixture::Finished)) {
            state.applied = true;
            state.page = DONE_PAGE;
            state.open_at_login = true;
            state.offered_claude = true;
            state.cli_result = Some("Installed at /opt/homebrew/bin/fast-ios.".into());
            state.login_state = if fixture == Some(Fixture::LoginApproval) {
                LoginItemState::NeedsApproval
            } else {
                LoginItemState::On
            };
        }
        state
    }

    /// A check failed.
    pub fn has_blocker(checks: &[SetupCheck]) -> bool {
        checks.iter().any(|c| c.status == CheckStatus::Fail)
    }

    /// A check is still running.
    pub fn checking(checks: &[SetupCheck]) -> bool {
        checks.iter().any(|c| c.status == CheckStatus::Checking)
    }

    /// "Check Again" makes sense: done, and something is not fine.
    pub fn can_recheck(checks: &[SetupCheck]) -> bool {
        !checks.is_empty() && !Self::checking(checks) && checks.iter().any(|c| c.status != CheckStatus::Ok)
    }

    /// The done page's line for the switch.
    pub fn keep_light_result(keep_light: &KeepLight, model: &BarModel) -> (Outcome, String) {
        if let HelperPhase::Failed { message, next_step } = &keep_light.phase {
            return (Outcome::Problem, format!("{message} {next_step}").trim().to_string());
        }
        if !keep_light.is_on() {
            return (Outcome::Off, "Off. Turn it on from the menu bar.".into());
        }
        (Outcome::Done, model.keep_light_summary(true))
    }

    /// The done page's line for the command line tool.
    pub fn cli_outcome(&self) -> (Outcome, String) {
        if let Some(path) = &self.cli_already_at {
            return (Outcome::Done, format!("Installed at {}.", path.display()));
        }
        if !self.install_cli {
            return (Outcome::Off, "Not installed.".into());
        }
        let outcome = if self.cli_failed { Outcome::Problem } else { Outcome::Done };
        (outcome, self.cli_result.clone().unwrap_or_else(|| "Installed.".into()))
    }

    /// The done page's line for the login item.
    pub fn login_outcome(&self) -> (Outcome, String) {
        if !self.open_at_login {
            return (Outcome::Off, "Off.".into());
        }
        match self.login_state {
            LoginItemState::On => (Outcome::Done, "On.".into()),
            LoginItemState::NeedsApproval => {
                (Outcome::Problem, "Allow it in System Settings > General > Login Items.".into())
            }
            LoginItemState::Off | LoginItemState::Unavailable => {
                (Outcome::Problem, "Not added. Move fast-ios to Applications, then try again.".into())
            }
        }
    }

    /// The done page's line for Claude Code.
    pub fn claude_outcome(status: ClaudeStatus) -> (Outcome, String) {
        if status == ClaudeStatus::Connected {
            (Outcome::Done, "Connected. Start a new Claude Code session.".into())
        } else {
            (Outcome::Off, "Not connected. You can connect it from the menu bar.".into())
        }
    }

    /// "Installed as …", from an install.
    pub fn install_message(installed: &app_setup::Installed) -> String {
        if installed.on_path {
            format!("Installed at {}.", installed.link.display())
        } else {
            let dir = installed.link.parent().map(|d| d.display().to_string()).unwrap_or_default();
            format!("Installed at {}. Add {dir} to your PATH.", installed.link.display())
        }
    }
}

struct OnboardingWindow(Option<WindowHandle<Root>>);

impl Global for OnboardingWindow {}

/// Shows the onboarding window.
pub fn show(cx: &mut App) {
    if bring_to_front(cx) {
        return;
    }
    let bar = Bar::get(cx);
    let page = bar.options.onboarding_page;
    let fixture = bar.options.fixture.filter(|f| f.is_onboarding());
    let bounds = match cx.primary_display() {
        Some(display) => Bounds::centered_at(display.bounds().center(), size(px(560.), px(600.))),
        None => Bounds { origin: point(px(160.), px(120.)), size: size(px(560.), px(600.)) },
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("Welcome to fast-ios".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        is_resizable: false,
        focus: true,
        show: true,
        app_id: Some("dev.fast-ios.app".into()),
        ..WindowOptions::default()
    };
    let intro = intro::plays(&bar.options);
    let opened = cx.open_window(options, move |window, cx| {
        // Before the first frame, so page 1 never shows ahead of the intro.
        if intro {
            intro::play(window);
        }
        let view = cx.new(|cx| OnboardingView::new(fixture, page, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });
    match opened {
        Ok(handle) => {
            cx.activate(true);
            cx.set_global(OnboardingWindow(Some(handle)));
            bar.run_checks();
            bar.refresh_claude(cx);
            if bar.options.show_onboarding {
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let n = handle.update(cx, |_, window, _| gpui_status_item::window_number(window)).ok().flatten();
                    if let Some(n) = n {
                        status::hook(format!("onboarding-window {n}"));
                    }
                })
                .detach();
            }
        }
        Err(e) => tracing::error!("could not open the onboarding window: {e}"),
    }
}

/// Brings the onboarding to the front if it is open. Returns false if not.
pub fn bring_to_front(cx: &mut App) -> bool {
    let Some(handle) = cx.try_global::<OnboardingWindow>().and_then(|w| w.0) else { return false };
    if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
        cx.activate(true);
        true
    } else {
        cx.set_global(OnboardingWindow(None));
        false
    }
}

fn close(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OnboardingWindow>().and_then(|w| w.0) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    cx.set_global(OnboardingWindow(None));
}

/// The onboarding window is open.
pub(crate) fn is_open(cx: &mut App) -> bool {
    let Some(handle) = cx.try_global::<OnboardingWindow>().and_then(|w| w.0) else { return false };
    handle.update(cx, |_, _, _| ()).is_ok()
}

/// The onboarding window's view.
pub struct OnboardingView {
    state: OnboardingState,
    /// The bubble under the tiger was shown for the last page.
    hint_shown: bool,
    /// The Get Started page shows before the pages: on a real first launch
    /// (or `--onboarding`), not for a fixture or a later page.
    get_started: bool,
    copied: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl OnboardingView {
    fn new(fixture: Option<Fixture>, page: usize, cx: &mut Context<'_, Self>) -> Self {
        let bar = Bar::get(cx);
        let subscriptions = vec![
            redraw_on_change(cx, &bar.checks),
            redraw_on_change(cx, &bar.keep_light),
            redraw_on_change(cx, &bar.claude),
            redraw_on_change(cx, &bar.model),
            // The bubble that points at the tiger goes when the window does.
            cx.on_release(|_, cx| status::hide_hint(cx)),
        ];
        let already = if fixture.is_some() { None } else { app_setup::installed() };
        let get_started = matches!(fixture, None | Some(Fixture::FirstLaunch)) && page == 0;
        Self {
            state: OnboardingState::new(fixture, page, already),
            get_started,
            hint_shown: false,
            copied: None,
            _subscriptions: subscriptions,
        }
    }

    fn go(&mut self, page: usize, cx: &mut Context<'_, Self>) {
        self.state.page = page.min(DONE_PAGE);
        cx.notify();
    }

    /// Applies the choices, then shows what happened.
    fn apply(&mut self, cx: &mut Context<'_, Self>) {
        let bar = Bar::get(cx);
        if self.state.fixture.is_some() {
            self.state.applied = true;
            self.state.page = DONE_PAGE;
            cx.notify();
            return;
        }
        self.state.applying = true;
        if let Err(e) = fios_analytics::set_enabled(self.state.share_usage) {
            tracing::warn!("could not save the usage data choice: {e}");
        }
        crate::app::start_usage();
        fios_analytics::capture(
            "onboarding_finished",
            crate::app::usage_props([
                ("keep_light", self.state.keep_light_choice),
                ("install_cli", self.state.install_cli && self.state.cli_already_at.is_none()),
                ("open_at_login", self.state.open_at_login),
                ("connect_claude", self.state.connect_claude),
            ]),
        );
        if self.state.keep_light_choice && !bar.keep_light.read(cx).is_on() {
            bar.set_helper(cx, true);
        }
        let claude_status = bar.claude.read(cx).status;
        self.state.offered_claude = claude_status == ClaudeStatus::NotConnected;
        if self.state.offered_claude && self.state.connect_claude {
            bar.connect_claude(cx);
        }
        if self.state.install_cli && self.state.cli_already_at.is_none() {
            match app_setup::install_cli() {
                Ok(installed) => self.state.cli_result = Some(OnboardingState::install_message(&installed)),
                Err(e) => {
                    self.state.cli_failed = true;
                    self.state.cli_result = Some(e);
                }
            }
        }
        if self.state.open_at_login
            && let Err(e) = login_item::set(true)
        {
            tracing::warn!("could not add the login item: {e}");
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let done = cx.update(|cx| !bar.keep_light.read(cx).is_working() && !bar.claude.read(cx).is_working());
                if done {
                    break;
                }
            }
            let _ = this.update(cx, |view, cx| {
                view.state.login_state = login_item::state();
                view.state.applying = false;
                view.state.applied = true;
                view.state.page = DONE_PAGE;
                // Closing the window from here on counts as done.
                Bar::get(cx).prefs.update(cx, |p, _| p.update(|s| s.onboarding_done = true));
                cx.notify();
            });
        })
        .detach();
    }

    fn finish(&mut self, in_window: bool, cx: &mut Context<'_, Self>) {
        Bar::get(cx).prefs.update(cx, |p, _| p.update(|s| s.onboarding_done = true));
        cx.defer(move |cx| {
            close(cx);
            if in_window { status::show_window(cx) } else { status::open_menu(cx) }
        });
    }
}

impl Render for OnboardingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = cx.palette();
        if self.get_started {
            return self.get_started_page(&p, window, cx);
        }
        let bar = Bar::get(cx);
        let checks = bar.checks.read(cx).0.clone();
        // On the last page, a bubble under the tiger points at it, once.
        let last = !(self.state.page == 0 || (self.state.page == 1 && !self.state.applied));
        if last && !self.hint_shown {
            self.hint_shown = true;
            // The menu bar may not have placed the tiger yet (a fixture opens
            // on this page at launch): try for a few seconds.
            cx.spawn(async move |this, cx| {
                for _ in 0..20 {
                    if this.upgrade().is_none() || cx.update(status::show_hint) {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                }
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        let page = match self.state.page {
            0 => self.welcome_page(&p, &checks, cx),
            1 if !self.state.applied => self.setup_page(&p, cx),
            _ => self.done_page(&p, cx),
        };
        let footer = self.footer(&p, &checks, cx);
        v_flex()
            .size_full()
            .bg(p.window)
            .text_color(p.text)
            .text_size(text::BODY)
            .line_height(text::LINE_HEIGHT)
            .child(div().id("page").flex_1().min_h_0().overflow_y_scroll().child(page))
            .child(widgets::rule(&p))
            .child(footer)
            .into_any_element()
    }
}

fn page_title(
    p: &Palette,
    title: impl Into<gpui::SharedString>,
    subtitle: impl Into<gpui::SharedString>,
) -> AnyElement {
    v_flex()
        .gap(px(6.))
        .child(widgets::label(p, text::TITLE, FontWeight::BOLD, title))
        .child(secondary(p, text::BODY, subtitle))
        .into_any_element()
}

fn status_icon(p: &Palette, status: CheckStatus) -> AnyElement {
    match status {
        CheckStatus::Checking => Spinner::new().small().into_any_element(),
        CheckStatus::Ok => widgets::icon(IconName::CircleCheck, px(18.), p.green).into_any_element(),
        CheckStatus::Info => widgets::icon(IconName::Info, px(18.), p.blue).into_any_element(),
        CheckStatus::Warn => widgets::icon(IconName::CircleAlert, px(18.), p.orange).into_any_element(),
        CheckStatus::Fail => widgets::icon(IconName::CircleX, px(18.), p.red).into_any_element(),
    }
}

fn outcome_icon(p: &Palette, outcome: Outcome) -> AnyElement {
    match outcome {
        Outcome::Done => widgets::icon(IconName::CircleCheck, px(16.), p.green),
        Outcome::Off => widgets::icon(IconName::CircleMinus, px(16.), p.text_secondary),
        Outcome::Problem => widgets::icon(IconName::CircleAlert, px(16.), p.orange),
    }
    .into_any_element()
}

impl OnboardingView {
    /// The first page: the colour tiger, a title, a line, Continue
    /// and Skip for now. The tiger sits where the intro's hole opens from.
    fn get_started_page(&mut self, p: &Palette, window: &Window, cx: &mut Context<'_, Self>) -> AnyElement {
        let viewport = window.viewport_size();
        let center_y = f32::from(viewport.height) / 2.0 - intro::LOGO_RISE as f32;
        let (logo_w, logo_h) = (intro::PAGE_LOGO_WIDTH as f32, intro::PAGE_LOGO_HEIGHT as f32);
        let logo = gpui::img(intro::logo_image())
            .absolute()
            .left(px((f32::from(viewport.width) - logo_w) / 2.0))
            .top(px(center_y - logo_h / 2.0))
            .w(px(logo_w))
            .h(px(logo_h));
        let text = v_flex()
            .absolute()
            .left_0()
            .right_0()
            .top(px(center_y + logo_h / 2.0 + 26.0))
            .items_center()
            .gap(px(10.))
            .child(widgets::label(p, px(26.), FontWeight::BOLD, "Get Started with fast-ios"))
            .child(div().max_w(px(380.)).text_center().child(secondary(
                p,
                text::TITLE3,
                "Make iOS simulators use less memory. It takes a minute.",
            )))
            .child(div().pt(px(10.)).child(mark(
                "get-started",
                Button::new("get-started").label("Continue \u{2192}").primary().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.get_started = false;
                        cx.notify();
                    },
                )),
            )))
            .child(mark(
                "skip-for-now",
                Button::new("skip-for-now")
                    .label("Skip for now")
                    .ghost()
                    .text_color(p.accent)
                    .on_click(cx.listener(|this, _, _, cx| this.finish(false, cx))),
            ));
        div()
            .id("get-started")
            .size_full()
            .relative()
            .bg(p.window)
            .text_color(p.text)
            .child(logo)
            .child(text)
            .into_any_element()
    }

    fn welcome_page(&mut self, p: &Palette, checks: &[SetupCheck], cx: &mut Context<'_, Self>) -> AnyElement {
        let mark = widgets::tiger_badge(p, true, cx);
        let measurement = |title: &'static str, memory: &'static str, tint| {
            v_flex()
                .flex_1()
                .items_center()
                .gap(px(2.))
                .child(div().text_size(text::CALLOUT).font_weight(FontWeight::MEDIUM).text_color(tint).child(title))
                .child(widgets::label(p, px(22.), FontWeight::SEMIBOLD, memory))
        };
        let subtitle = if OnboardingState::has_blocker(checks) {
            "Fix the red items, then check again."
        } else {
            "You need Xcode and an iOS runtime."
        };
        let rows: Vec<AnyElement> = checks
            .iter()
            .enumerate()
            .map(|(i, check)| {
                let row = self.check_row(p, check, cx);
                if i == 0 {
                    row
                } else {
                    v_flex().child(div().ml(px(44.)).child(widgets::rule(p))).child(row).into_any_element()
                }
            })
            .collect();
        v_flex()
            .gap(px(18.))
            .px(px(40.))
            .pt(px(36.))
            .pb(px(20.))
            .child(h_flex().gap(px(14.)).child(div().flex_none().child(mark)).child(widgets::label(
                p,
                px(26.),
                FontWeight::BOLD,
                "Lighter simulators",
            )))
            .child(secondary(
                p,
                text::TITLE3,
                "fast-ios turns off simulator parts your app does not use. They come back when it needs them.",
            ))
            .child(
                h_flex()
                    .py(px(12.))
                    .rounded(px(12.))
                    .bg(widgets::group_bg(p))
                    .child(measurement("Normal", "2.8 GB", p.text_secondary))
                    .child(div().w(px(1.)).h(px(40.)).bg(p.separator))
                    .child(measurement("With fast-ios", "0.8 GB", p.accent)),
            )
            .child(page_title(p, "Checking your Mac", subtitle))
            .child(v_flex().rounded(px(12.)).bg(widgets::group_bg(p)).children(rows))
            .into_any_element()
    }

    fn check_row(&mut self, p: &Palette, check: &SetupCheck, cx: &mut Context<'_, Self>) -> AnyElement {
        let not_ok = check.status != CheckStatus::Ok;
        let command = check.command.clone().filter(|_| not_ok).map(|command| {
            let copied = self.copied.as_deref() == Some(command.as_str());
            let copy = command.clone();
            h_flex()
                .gap(px(8.))
                .pt(px(2.))
                .child(
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(p.window)
                        .font_family("Menlo")
                        .text_size(text::CALLOUT)
                        .truncate()
                        .min_w_0()
                        .flex_shrink(1.)
                        .child(command.clone()),
                )
                .child(
                    Button::new(gpui::SharedString::from(format!("copy-{}", check.id)))
                        .label(if copied { "Copied" } else { "Copy" })
                        .outline()
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
                            this.copied = Some(copy.clone());
                            cx.notify();
                        })),
                )
        });
        let action = check.action.filter(|_| not_ok).map(|action| {
            h_flex().pt(px(2.)).child(
                Button::new(gpui::SharedString::from(format!("action-{}", check.id)))
                    .label(action.title())
                    .outline()
                    .small()
                    .on_click(move |_, _, cx| perform(action, cx)),
            )
        });
        h_flex()
            .items_start()
            .gap(px(12.))
            .p(px(12.))
            .child(div().size(px(20.)).flex_none().child(status_icon(p, check.status)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(widgets::label(p, text::BODY, FontWeight::MEDIUM, check.title.clone()))
                    .when(not_ok && !check.detail.is_empty(), |this| {
                        this.child(secondary(p, text::CALLOUT, check.detail.clone()))
                    })
                    .children(command)
                    .children(action),
            )
            .into_any_element()
    }

    fn choice_row(
        &self,
        p: &Palette,
        symbol: AnyElement,
        title: &'static str,
        detail: String,
        control: Option<AnyElement>,
    ) -> AnyElement {
        h_flex()
            .items_start()
            .gap(px(12.))
            .p(px(12.))
            .child(div().flex_none().child(symbol))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(widgets::label(p, text::BODY, FontWeight::MEDIUM, title))
                    .child(secondary(p, text::CALLOUT, detail)),
            )
            .children(control.map(|c| div().flex_none().pl(px(8.)).child(c)))
            .into_any_element()
    }

    fn setup_page(&mut self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        let bar = Bar::get(cx);
        let claude = bar.claude.read(cx).clone();
        let locked = self.state.applying;
        let symbol = |name: IconName| {
            div()
                .size(px(28.))
                .rounded_full()
                .bg(p.fill)
                .flex()
                .items_center()
                .justify_center()
                .child(widgets::icon(name, px(14.), p.text.opacity(0.8)))
                .into_any_element()
        };
        let switch = |id: &'static str, on: bool, set: fn(&mut OnboardingState, bool), cx: &mut Context<'_, Self>| {
            Switch::new(id)
                .checked(on)
                .color(p.accent)
                .disabled(locked)
                .on_click(cx.listener(move |this, &checked, _, cx| {
                    set(&mut this.state, checked);
                    cx.notify();
                }))
                .into_any_element()
        };
        let mut rows = vec![self.choice_row(
            p,
            widgets::tiger_badge(p, self.state.keep_light_choice, cx),
            "Keep simulators light",
            "New simulators start light. Parts come back when an app needs them.".into(),
            Some(switch("choice-keep-light", self.state.keep_light_choice, |s, v| s.keep_light_choice = v, cx)),
        )];
        rows.push(match &self.state.cli_already_at {
            Some(path) => self.choice_row(
                p,
                symbol(IconName::Terminal),
                "Command line tool",
                format!("Installed at {}.", path.display()),
                None,
            ),
            None => self.choice_row(
                p,
                symbol(IconName::Terminal),
                "Install the command line tool",
                "Adds the fast-ios command for Terminal and AI agents.".into(),
                Some(switch("choice-cli", self.state.install_cli, |s, v| s.install_cli = v, cx)),
            ),
        });
        rows.push(self.choice_row(
            p,
            symbol(IconName::Power),
            "Open at login",
            "Shows the menu bar icon after a restart.".into(),
            Some(switch("choice-login", self.state.open_at_login, |s, v| s.open_at_login = v, cx)),
        ));
        let claude_row = match claude.status {
            ClaudeStatus::NotConnected | ClaudeStatus::Connected if claude.is_working() || claude.error.is_some() => {
                None
            }
            ClaudeStatus::NotConnected => Some(self.choice_row(
                p,
                symbol(IconName::Sparkles),
                "Connect Claude Code",
                "Claude Code will run your app on light simulators.".into(),
                Some(switch("choice-claude", self.state.connect_claude, |s, v| s.connect_claude = v, cx)),
            )),
            ClaudeStatus::Connected => {
                Some(self.choice_row(p, symbol(IconName::Sparkles), "Claude Code", "Connected.".into(), None))
            }
            ClaudeStatus::Checking | ClaudeStatus::NotFound => None,
        };
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .chain(claude_row)
            .enumerate()
            .map(|(i, row)| {
                if i == 0 {
                    row
                } else {
                    v_flex().child(div().ml(px(52.)).child(widgets::rule(p))).child(row).into_any_element()
                }
            })
            .collect();
        v_flex()
            .gap(px(18.))
            .px(px(40.))
            .pt(px(36.))
            .pb(px(20.))
            .child(page_title(p, "Set up fast-ios", "You can change these later."))
            .child(v_flex().rounded(px(12.)).bg(widgets::group_bg(p)).children(rows))
            .child(
                // Low-key on purpose: a small checkbox under the choices.
                h_flex()
                    .px(px(12.))
                    .gap(px(6.))
                    .child(
                        Checkbox::new("choice-usage")
                            .checked(self.state.share_usage)
                            .disabled(locked)
                            .xsmall()
                            .on_click(cx.listener(|this, &checked, _, cx| {
                                this.state.share_usage = checked;
                                cx.notify();
                            })),
                    )
                    .child(secondary(p, text::CAPTION, "Share anonymous usage data. No code, paths or personal data.")),
            )
            .when(claude.has_status_row(), |this| this.child(crate::panel::claude_status(p, &claude, false)))
            .when(self.state.applying, |this| {
                this.child(h_flex().gap(px(8.)).child(Spinner::new().small()).child(secondary(
                    p,
                    text::BODY,
                    "Setting up",
                )))
            })
            .into_any_element()
    }

    fn done_page(&mut self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        let bar = Bar::get(cx);
        let keep_light = bar.keep_light.read(cx).clone();
        let model = bar.model.read(cx).clone();
        let claude_status = bar.claude.read(cx).status;
        let on = keep_light.is_on();
        let result_row = |title: &'static str, (outcome, detail): (Outcome, String)| {
            h_flex()
                .items_start()
                .gap(px(12.))
                .p(px(12.))
                .child(div().pt(px(1.)).flex_none().child(outcome_icon(p, outcome)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(widgets::label(p, text::BODY, FontWeight::MEDIUM, title))
                        .child(secondary(p, text::CALLOUT, detail)),
                )
                .into_any_element()
        };
        // Only what went wrong gets a row: the choices themselves are on the
        // page before.
        let mut results = vec![
            ("Keep simulators light", OnboardingState::keep_light_result(&keep_light, &model)),
            ("Command line tool", self.state.cli_outcome()),
            ("Open at login", self.state.login_outcome()),
        ];
        if self.state.offered_claude {
            results.push(("Claude Code", OnboardingState::claude_outcome(claude_status)));
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        for (title, result) in results {
            if result.0 != Outcome::Problem {
                continue;
            }
            rows.push(result_row(title, result));
            if title == "Open at login" && self.state.login_state == LoginItemState::NeedsApproval {
                rows.push(
                    h_flex()
                        .pl(px(40.))
                        .pb(px(10.))
                        .child(
                            Button::new("open-login-items")
                                .label("Open Login Items")
                                .outline()
                                .small()
                                .on_click(|_, _, _| login_item::open_settings()),
                        )
                        .into_any_element(),
                );
            }
        }
        let (title, subtitle) = if on {
            ("fast-ios is on", "Keep using Xcode or your AI agent as usual. Simulators now start light.")
        } else {
            ("All set", "Simulators run full. Turn on Keep simulators light from the menu bar.")
        };
        v_flex()
            .gap(px(18.))
            .px(px(40.))
            .pt(px(36.))
            .pb(px(20.))
            .child(page_title(p, title, subtitle))
            .when(!rows.is_empty(), |page| {
                page.child(v_flex().rounded(px(12.)).bg(widgets::group_bg(p)).children(rows))
            })
            .child(
                v_flex()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(p.separator)
                    .child(secondary(
                        p,
                        text::CALLOUT,
                        if status::icon_is_visible(cx) {
                            "fast-ios lives in the menu bar, top right: see the bubble under the tiger."
                        } else {
                            "fast-ios lives in the menu bar, top right. Click the tiger to see your simulators."
                        },
                    ))
                    .child(secondary(p, text::CAPTION, "No tiger there? Open fast-ios from Applications.")),
            )
            .into_any_element()
    }

    fn footer(&mut self, p: &Palette, checks: &[SetupCheck], cx: &mut Context<'_, Self>) -> AnyElement {
        let page = self.state.page;
        let claude_working = Bar::get(cx).claude.read(cx).is_working();
        let dots = h_flex().gap(px(6.)).children(
            (0..=DONE_PAGE)
                .map(|i| div().size(px(7.)).rounded_full().bg(if i == page { p.accent } else { p.fill_strong })),
        );
        let mut buttons = h_flex().gap(px(8.));
        if page == 0 && OnboardingState::can_recheck(checks) {
            buttons = buttons.child(mark(
                "check-again",
                Button::new("check-again")
                    .label("Check Again")
                    .outline()
                    .on_click(|_, _, cx| Bar::get(cx).run_checks()),
            ));
        }
        if page > 0 && !self.state.applied {
            buttons = buttons.child(mark(
                "back",
                Button::new("back")
                    .label("Back")
                    .outline()
                    .disabled(self.state.applying || claude_working)
                    .on_click(cx.listener(move |this, _, _, cx| this.go(page - 1, cx))),
            ));
        }
        buttons = match page {
            0 => buttons.child(mark(
                "continue",
                Button::new("continue")
                    .label(if OnboardingState::has_blocker(checks) { "Continue Anyway" } else { "Continue" })
                    .primary()
                    .disabled(OnboardingState::checking(checks))
                    .on_click(cx.listener(|this, _, _, cx| this.go(1, cx))),
            )),
            1 if !self.state.applied => buttons.child(mark(
                "finish",
                Button::new("finish")
                    .label("Finish")
                    .primary()
                    .loading(self.state.applying)
                    .disabled(self.state.applying || claude_working)
                    .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
            )),
            _ => buttons
                .child(mark(
                    "open-window",
                    Button::new("open-window")
                        .label("Open in a Window")
                        .outline()
                        .tip("For when the menu bar is full and the tiger is hidden")
                        .on_click(cx.listener(|this, _, _, cx| this.finish(true, cx))),
                ))
                .child(mark(
                    "show-menu-bar",
                    Button::new("show-menu-bar")
                        .label("Show Me in the Menu Bar")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.finish(false, cx))),
                )),
        };
        h_flex().px(px(28.)).py(px(16.)).child(dots).child(div().flex_1()).child(buttons).into_any_element()
    }
}

fn perform(action: SetupAction, cx: &mut App) {
    match action {
        SetupAction::GetXcode => cx.open_url("macappstore://apps.apple.com/app/id497799835"),
        SetupAction::OpenXcode => app_setup::open_path(std::path::Path::new("/Applications/Xcode.app")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::HelperStatus;
    use crate::source::{ActionError, ActionId, BarEvent};

    fn check(status: CheckStatus) -> SetupCheck {
        SetupCheck { id: "x".into(), title: "t".into(), detail: String::new(), status, command: None, action: None }
    }

    #[test]
    fn fixtures_open_on_the_done_page() {
        let s = OnboardingState::new(Some(Fixture::LoginApproval), 0, None);
        assert!(s.applied);
        assert_eq!(s.page, DONE_PAGE);
        assert_eq!(s.login_outcome().0, Outcome::Problem);
        let s = OnboardingState::new(Some(Fixture::Finished), 0, None);
        assert_eq!(s.login_outcome(), (Outcome::Done, "On.".into()));
        assert_eq!(s.cli_outcome().0, Outcome::Done);
    }

    #[test]
    fn swift_pages_map_onto_three() {
        assert_eq!(OnboardingState::new(None, 1, None).page, 1);
        assert_eq!(OnboardingState::new(None, 2, None).page, 2);
        let claude = OnboardingState::new(None, 3, None);
        assert_eq!(claude.page, 1);
        assert!(claude.offered_claude);
    }

    #[test]
    fn existing_tool_is_not_installed_again() {
        let s = OnboardingState::new(None, 0, Some(PathBuf::from("/opt/homebrew/bin/fast-ios")));
        assert!(!s.install_cli);
        assert_eq!(s.cli_outcome(), (Outcome::Done, "Installed at /opt/homebrew/bin/fast-ios.".into()));
        let mut s = OnboardingState::new(None, 0, None);
        assert!(s.install_cli);
        s.install_cli = false;
        assert_eq!(s.cli_outcome().0, Outcome::Off);
        assert!(!s.open_at_login, "the login item is opt-in");
        assert_eq!(s.login_outcome().0, Outcome::Off);
    }

    #[test]
    fn check_states() {
        let fail = [check(CheckStatus::Ok), check(CheckStatus::Fail)];
        assert!(OnboardingState::has_blocker(&fail));
        assert!(OnboardingState::can_recheck(&fail));
        let running = [check(CheckStatus::Checking)];
        assert!(OnboardingState::checking(&running));
        assert!(!OnboardingState::can_recheck(&running));
        assert!(!OnboardingState::can_recheck(&[check(CheckStatus::Ok)]));
        assert!(!OnboardingState::can_recheck(&[]));
    }

    #[test]
    fn keep_light_results() {
        let model = BarModel::default();
        let mut kl = KeepLight::default();
        assert_eq!(OnboardingState::keep_light_result(&kl, &model).0, Outcome::Off);
        kl.apply(&BarEvent::Helper(HelperStatus {
            is_on: true,
            agent_installed: true,
            agent_loaded: true,
            conflict: None,
        }));
        assert_eq!(
            OnboardingState::keep_light_result(&kl, &model),
            (Outcome::Done, "On. The next simulator you create starts light.".into())
        );
        kl.begin(ActionId(1), false);
        kl.apply(&BarEvent::ActionFinished {
            id: ActionId(1),
            outcome: Err(ActionError { message: "No.".into(), next_step: Some("Try later.".into()) }),
        });
        assert_eq!(OnboardingState::keep_light_result(&kl, &model), (Outcome::Problem, "No. Try later.".into()));
    }

    #[test]
    fn install_messages() {
        let on = app_setup::Installed { link: PathBuf::from("/usr/local/bin/fast-ios"), on_path: true };
        assert_eq!(OnboardingState::install_message(&on), "Installed at /usr/local/bin/fast-ios.");
        let off = app_setup::Installed { link: PathBuf::from("/Users/a/.local/bin/fast-ios"), on_path: false };
        assert!(OnboardingState::install_message(&off).contains("Add /Users/a/.local/bin to your PATH"));
    }
}
