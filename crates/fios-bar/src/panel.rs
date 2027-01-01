//! The menu bar window: the switch, the saved figure, then every simulator
//! (Swift: `PanelView`, `KeepLightRow`, `SavingsHeader`, `UsageBar`,
//! `SimulatorList`, the empty, error and loading states, `BannerView`,
//! `ClaudeConnectStatus` and `Footer`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, FocusHandle, Focusable, FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::PopupMenuItem;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::skeleton::Skeleton;
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};

use crate::app::Bar;
use crate::assets::{IconName, symbols};
use crate::bytes;
use crate::events::{on_change, redraw_on_change};
use crate::fit::{self, PanelMenu as _, Tip as _};
use crate::label::LabelMode;
use crate::model::{ClaudeStatus, LoadState, Savings, Usage};
use crate::quit_flow::{self, Choice};
use crate::self_test::mark;
use crate::sim_row;
use crate::state::{BarModel, ClaudeConnect, DeleteAsk, HelperPhase, KeepLight, Updates};
use crate::theme::{self, BarThemeExt as _, Palette, text};
use crate::widgets::{self, OnClick, divider, notice, secondary};

/// The panel's width, as in the Swift app.
pub const WIDTH: f32 = 360.;
/// The list scrolls beyond this height.
pub const LIST_MAX_HEIGHT: f32 = 470.;
/// The popup's corner radius.
pub const CORNER_RADIUS: f32 = 12.;
/// The Options button's gear.
pub const GEAR_ICON_SIZE: f32 = 14.;

/// The panel's view state. Everything shown comes from the entities in
/// [`Bar`]; this holds only what is local to one open panel.
pub struct PanelView {
    in_window: bool,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// "Measured"/"Estimate" pressed: the basis sentence shows.
    show_basis: bool,
    /// The information button beside "Reserved" pressed: its text shows.
    show_reserved_info: bool,
    /// Rows whose "What's turned off" is open.
    pub(crate) show_off: HashSet<String>,
    /// The quit question is showing in the footer.
    asking_quit: bool,
    /// Quitting after turning the helper off.
    quitting: bool,
    /// Row id -> child index in the scroll list, for keyboard scrolling.
    row_index: HashMap<String, usize>,
    _subscriptions: Vec<Subscription>,
}

impl PanelView {
    /// A panel for the popup (`in_window` false) or the normal window.
    pub fn new(in_window: bool, window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let bar = Bar::get(cx);
        let view = cx.weak_entity();
        let subscriptions = vec![
            on_change(cx, &bar.model, move |model, cx| {
                let selected = model.read(cx).selected.clone();
                let _ = view.update(cx, |this, cx| {
                    // Follow the keyboard selection.
                    if let Some(ix) = selected.and_then(|s| this.row_index.get(&s)) {
                        this.scroll.scroll_to_item(*ix);
                    }
                    cx.notify();
                });
            }),
            redraw_on_change(cx, &bar.keep_light),
            redraw_on_change(cx, &bar.claude),
            redraw_on_change(cx, &bar.updates),
            redraw_on_change(cx, &bar.prefs),
            window.observe_window_appearance(|window, cx| {
                if Bar::get(cx).options.appearance.is_none() {
                    theme::apply(cx, window.appearance(), None);
                }
            }),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            in_window,
            focus,
            scroll: ScrollHandle::new(),
            show_basis: false,
            show_reserved_info: false,
            show_off: HashSet::new(),
            asking_quit: false,
            quitting: false,
            row_index: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<'_, Self>) {
        let key = event.keystroke.key.as_str();
        let bar = Bar::get(cx);
        if event.keystroke.modifiers.platform && key == "q" {
            self.quit(cx);
            cx.stop_propagation();
            return;
        }
        let step = match key {
            "down" => 1,
            "up" => -1,
            "enter" | "space" => 0,
            _ => return,
        };
        bar.model.update(cx, |m, cx| {
            if step == 0 {
                m.toggle_selected()
            } else {
                m.move_selection(step)
            }
            cx.notify();
        });
        cx.stop_propagation();
    }

    fn quit(&mut self, cx: &mut Context<'_, Self>) {
        if quit_flow::quit(cx) {
            self.asking_quit = true;
            cx.notify();
        }
    }
}

impl Focusable for PanelView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let _ = window;
        let p = cx.palette();
        let bar = Bar::get(cx);
        let model = bar.model.read(cx).clone();
        let keep_light = bar.keep_light.read(cx).clone();
        let claude = bar.claude.read(cx).clone();
        let mode = bar.prefs.read(cx).settings.menu_bar_shows;

        let switch_row = keep_light_row(&p, &keep_light, &model, cx);
        let mut body = v_flex().w(px(WIDTH)).child(switch_row).child(divider(&p));
        if let Some(n) = &model.memory_notice {
            body =
                body.child(div().px(px(12.)).py(px(8.)).child(notice_view(&p, &n.title, &n.detail))).child(divider(&p));
        }
        match &model.load {
            LoadState::Loading => {
                body = body.child(loading_header()).child(divider(&p)).child(loading_list(&p));
            }
            LoadState::Failed(message) => body = body.child(error_state(&p, message)),
            LoadState::Unavailable(reason) => body = body.child(unavailable_state(&p, reason)),
            LoadState::Loaded if model.rows.is_empty() => body = body.child(empty_state(&p, keep_light.is_on())),
            LoadState::Loaded => {
                body = body.child(self.savings_header(&p, &model, cx));
                if let Some(banner) = &model.banner {
                    body =
                        body.child(div().px(px(12.)).pb(px(8.)).child(banner_view(&p, &banner.title, &banner.detail)));
                }
                body = body.child(divider(&p)).child(self.list(&p, &model, cx));
            }
        }
        if claude.has_status_row() {
            body = body.child(divider(&p)).child(div().px(px(12.)).py(px(8.)).child(claude_status(&p, &claude, false)));
        }
        body = body.child(divider(&p)).child(self.footer(&p, &model, &keep_light, &claude, mode, cx));

        let surface = body
            .bg(if self.in_window { p.window } else { p.panel_material })
            .text_color(p.text)
            .text_size(text::BODY)
            // Elements without a line height of their own get SF's, unrounded.
            .line_height(relative(text::SF_LINE))
            .when(!self.in_window, |this| this.rounded(px(CORNER_RADIUS)).border_1().border_color(p.panel_border));

        let root = v_flex().id("panel").size_full().track_focus(&self.focus).on_key_down(cx.listener(Self::on_key));
        if self.in_window {
            // A normal window: fixed size, the content scrolls.
            root.bg(p.window).overflow_y_scroll().child(surface).into_any_element()
        } else {
            // The popup follows its content's height.
            root.child(
                div()
                    .relative()
                    .flex_none()
                    .w(px(WIDTH))
                    .child(surface)
                    .child(gpui_status_item::content_height_probe()),
            )
            .into_any_element()
        }
    }
}

// MARK: Switch

fn keep_light_row(p: &Palette, keep_light: &KeepLight, model: &BarModel, cx: &mut App) -> AnyElement {
    let on = keep_light.is_on();
    let badge = widgets::tiger_badge(p, on, cx);
    let control = if keep_light.is_working() {
        Spinner::new().small().into_any_element()
    } else {
        mark(
            "keep-light",
            Switch::new("keep-light")
                .checked(on)
                .color(p.accent)
                .disabled(keep_light.conflict().is_some() || !keep_light.is_known())
                .tip(if on { "Turn off: simulators become full" } else { "Turn on: simulators become light" })
                .on_click(|&checked, _, cx| Bar::get(cx).set_helper(cx, checked)),
        )
    };
    let note = match (&keep_light.phase, keep_light.conflict()) {
        (HelperPhase::Failed { message, next_step }, _) => {
            let retry: OnClick = Rc::new(move |_, _, cx| {
                let bar = Bar::get(cx);
                let on = bar.keep_light.read(cx).is_on();
                bar.set_helper(cx, !on);
            });
            Some(notice(
                p,
                IconName::TriangleAlert,
                p.orange,
                message.clone(),
                next_step.clone(),
                Some(("helper-retry", "Try Again".into(), retry)),
            ))
        }
        (_, Some(conflict)) => {
            let command = format!("launchctl bootout gui/$(id -u)/{}", conflict.label);
            let copy: OnClick =
                Rc::new(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.clone())));
            Some(notice(
                p,
                IconName::RefreshCw,
                p.orange,
                "Another tool already keeps simulators light",
                format!(
                    "{} changes the same simulators, so the two would undo each other. Stop it first; fast-ios can then take over.",
                    conflict.label
                ),
                Some(("helper-conflict", "Copy Stop Command".into(), copy)),
            ))
        }
        _ if on && keep_light.helper_paused() => {
            let open: OnClick = Rc::new(|_, _, _| crate::app_setup::login_item::open_settings());
            Some(notice(
                p,
                IconName::CirclePause,
                p.orange,
                "macOS paused the background helper",
                "New simulators stay full until you allow fast-ios under Login Items & Extensions.",
                Some(("helper-paused", "Open Login Items".into(), open)),
            ))
        }
        _ => None,
    };
    v_flex()
        .gap(px(8.))
        .px(px(16.))
        .py(px(12.))
        .child(
            h_flex()
                .gap(px(10.))
                .child(badge)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        // `.body.weight(.medium)`.
                        .child(widgets::label(p, text::BODY, FontWeight::MEDIUM, "Keep simulators light"))
                        .child(secondary(p, text::CAPTION, keep_light.subtitle(model))),
                )
                .child(div().flex_none().pl(px(8.)).child(control)),
        )
        .children(note)
        .into_any_element()
}

// MARK: Header

impl PanelView {
    fn savings_header(&mut self, p: &Palette, model: &BarModel, cx: &mut Context<'_, Self>) -> AnyElement {
        let content = match (model.savings, model.in_use_only()) {
            (Some(s), _) => {
                let basis_label = if s.is_estimate() { "Estimate" } else { "Measured" };
                let toggle = cx.listener(|this, _, _, cx| {
                    this.show_basis = !this.show_basis;
                    cx.notify();
                });
                v_flex()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .items_end()
                            .gap(px(6.))
                            .child(widgets::label(p, text::HERO, FontWeight::SEMIBOLD, bytes::short(s.saved)))
                            .child(div().pb(px(4.)).child(secondary(p, text::TITLE3, "saved")))
                            .child(div().flex_1())
                            .child(
                                h_flex()
                                    .id("basis")
                                    .gap(px(3.))
                                    .px(px(7.))
                                    .py(px(3.))
                                    .rounded_full()
                                    .bg(p.fill)
                                    .cursor_pointer()
                                    .hover(|this| this.bg(p.fill_strong))
                                    .on_click(toggle)
                                    .child(secondary(p, text::CAPTION, basis_label))
                                    .child(widgets::icon(IconName::Info, px(11.), p.text_secondary)),
                            ),
                    )
                    .child(usage_bar(p, &s, model.using_now()))
                    .child(secondary(p, text::CALLOUT, BarModel::savings_summary(&s)))
                    .children(model.changing_note().map(|n| secondary(p, text::CAPTION, n)))
                    .when(self.show_basis, |this| {
                        this.child(
                            secondary(p, text::CAPTION, BarModel::basis_text(&s))
                                .p(px(10.))
                                .rounded(px(8.))
                                .bg(widgets::group_bg(p)),
                        )
                    })
                    .when(s.settling, |this| {
                        this.child(
                            h_flex()
                                .items_start()
                                .gap(px(4.))
                                .child(widgets::icon(IconName::Clock, px(11.), p.text_secondary))
                                .child(
                                    secondary(
                                        p,
                                        text::CAPTION,
                                        "Settling after boot. Memory climbs for about 3 minutes, so saved will shrink a little.",
                                    )
                                    .flex_1()
                                    .min_w_0(),
                                ),
                        )
                    })
            }
            // Light, but no full size known on this Mac to compare with:
            // show what is in use, not "0 MB saved".
            (None, Some(using)) => v_flex()
                .gap(px(10.))
                .child(
                    h_flex()
                        .items_end()
                        .gap(px(6.))
                        .child(widgets::label(p, text::HERO, FontWeight::SEMIBOLD, bytes::short(using)))
                        .child(div().pb(px(4.)).child(secondary(p, text::TITLE3, "in use"))),
                )
                .child(secondary(p, text::CALLOUT, model.in_use_detail())),
            (None, None) => v_flex()
                .gap(px(10.))
                .child(widgets::label(p, text::TITLE3, FontWeight::SEMIBOLD, model.idle_title()))
                .child(secondary(p, text::CALLOUT, model.idle_detail())),
        };
        div().px(px(16.)).pt(px(14.)).pb(px(12.)).child(content).into_any_element()
    }
}

/// What the running simulators use now against what they would use
/// without fast-ios, as one bar, labelled at both ends. Before every
/// simulator is measured: the light ones against full.
fn usage_bar(p: &Palette, s: &Savings, using: Option<u64>) -> AnyElement {
    let (fraction, left, right) = match using {
        Some(using) => {
            let without = using + s.saved;
            let f = if without == 0 { 1.0 } else { (using as f64 / without as f64).min(1.0) as f32 };
            (f, format!("Using {}", bytes::short(using)), format!("Without fast-ios {}", bytes::short(without)))
        }
        None => (s.fraction_in_use(), format!("Using {}", bytes::mb(s.current)), format!("Full {}", bytes::mb(s.full))),
    };
    v_flex()
        .gap(px(4.))
        .child(
            div()
                .h(px(6.))
                .w_full()
                .rounded_full()
                .bg(p.fill)
                .child(div().h_full().min_w(px(6.)).w(relative(fraction)).rounded_full().bg(p.accent)),
        )
        .child(
            h_flex()
                .child(h_flex().gap(px(4.)).child(div().size(px(6.)).rounded_full().bg(p.accent)).child(secondary(
                    p,
                    text::CAPTION,
                    left,
                )))
                .child(div().flex_1())
                .child(secondary(p, text::CAPTION, right)),
        )
        .into_any_element()
}

/// One redacted line of text, as SwiftUI's `.redacted(reason:
/// .placeholder)` draws it: the line keeps the text's height (SwiftUI's
/// line height for `size`) and shows a rounded bar about as wide as the
/// text instead of the words.
fn placeholder_line(size: gpui::Pixels, width: f32) -> AnyElement {
    let line = text::line(size);
    let bar = line - px(3.);
    div().h(line).flex().items_center().child(Skeleton::new().w(px(width)).h(bar).rounded(px(3.))).into_any_element()
}

/// The idle header redacted, as the Swift app drew `SavingsHeader` while
/// loading: "No simulators running" (`.title3` semibold) over its two-line
/// `.callout` sentence, as bars of the same size, with the same paddings.
fn loading_header() -> AnyElement {
    v_flex()
        .gap(px(10.))
        .px(px(16.))
        .pt(px(14.))
        .pb(px(12.))
        .child(placeholder_line(text::TITLE3, 160.))
        .child(v_flex().child(placeholder_line(text::CALLOUT, 300.)).child(placeholder_line(text::CALLOUT, 92.)))
        .into_any_element()
}

/// "In use, 2".
fn section_title(p: &Palette, usage: Usage, count: usize) -> gpui::Div {
    h_flex()
        .gap(px(2.))
        .px(px(10.))
        .pt(px(6.))
        .pb(px(3.))
        .text_size(text::SUBHEADLINE)
        .line_height(text::line(text::SUBHEADLINE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text_secondary)
        .child(format!("{}, {count}", usage.title()))
}

/// "Stopped, 41" with a chevron: opens and closes the section. The line
/// under it says what these are.
fn stopped_title(p: &Palette, count: usize, open: bool) -> AnyElement {
    let row = v_flex()
        .id("stopped")
        .px(px(10.))
        .pt(px(6.))
        .pb(px(5.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|this| this.bg(p.hover))
        .on_click(|_, _, cx| {
            Bar::get(cx).model.update(cx, |m, cx| {
                m.toggle_stopped();
                cx.notify();
            });
        })
        .child(
            h_flex()
                .child(
                    div()
                        .flex_1()
                        .text_size(text::SUBHEADLINE)
                        .line_height(text::line(text::SUBHEADLINE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_secondary)
                        .child(format!("{}, {count}", Usage::Stopped.title())),
                )
                .child(widgets::icon(
                    if open { IconName::ChevronDown } else { IconName::ChevronRight },
                    px(12.),
                    p.text_tertiary,
                )),
        )
        .child(secondary(p, text::CAPTION, "Not running. They use disk space, not memory."));
    mark("stopped", row)
}

/// Swift `LoadingList`: a section title and three rows, all redacted,
/// so no words show, only bars where the text would be. The rows are the
/// Swift rows' size: a 28 pt circle, the name (`.body` medium) and a
/// caption 4 pt apart, and the memory figure.
fn loading_list(p: &Palette) -> AnyElement {
    v_flex()
        .gap(px(1.))
        .px(px(6.))
        .py(px(6.))
        .child(div().px(px(10.)).pt(px(6.)).pb(px(3.)).child(placeholder_line(text::SUBHEADLINE, 46.)))
        .children((0..3).map(|_| {
            h_flex()
                .gap(px(10.))
                .px(px(10.))
                .py(px(6.))
                .child(div().size(px(28.)).flex_none().rounded_full().bg(p.fill))
                .child(
                    v_flex()
                        .flex_1()
                        .gap(px(4.))
                        .child(placeholder_line(text::BODY, 88.))
                        .child(placeholder_line(text::CAPTION, 122.)),
                )
                .child(placeholder_line(text::BODY, 50.))
        }))
        .into_any_element()
}

// MARK: List

impl PanelView {
    fn list(&mut self, p: &Palette, model: &BarModel, cx: &mut Context<'_, Self>) -> AnyElement {
        let mut children: Vec<AnyElement> = Vec::new();
        self.row_index.clear();
        let sections = model.sections();
        let none_free = !sections.iter().any(|(usage, _)| *usage == Usage::Free);
        let last_leased =
            sections.iter().map(|(usage, _)| *usage).rfind(|u| matches!(u, Usage::InUse | Usage::Reserved));
        for (usage, rows) in sections {
            let title = section_title(p, usage, rows.len());
            match usage.explanation(model.helper_runs()) {
                _ if usage == Usage::Stopped => {
                    children.push(stopped_title(p, rows.len(), model.stopped_open));
                }
                Some(explanation) => {
                    let about = Button::new("about-reserved")
                        .icon(IconName::Info)
                        .ghost()
                        .xsmall()
                        .tip(format!("What \"{}\" means", usage.title()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_reserved_info = !this.show_reserved_info;
                            cx.notify();
                        }));
                    children.push(title.child(mark("about-reserved", about)).into_any_element());
                    if self.show_reserved_info {
                        let helper_on = Bar::get(cx).keep_light.read(cx).is_on();
                        let text = match model.deletion_note(helper_on) {
                            Some(note) => format!("{explanation} {note}"),
                            None => explanation.to_string(),
                        };
                        let info = secondary(p, text::CAPTION, text).px(px(10.)).pb(px(4.));
                        children.push(mark("reserved-info", info));
                    }
                }
                None => children.push(title.into_any_element()),
            }
            for row in rows.into_iter().filter(|_| model.shows_rows(usage)) {
                self.row_index.insert(row.udid.clone(), children.len());
                let show_off = self.show_off.contains(&row.udid);
                children.push(sim_row::render(p, row, usage, model, show_off, cx));
            }
            // Agents have simulators and none is left: say so, rather than
            // leave the section out.
            if Some(usage) == last_leased && none_free {
                children.push(section_title(p, Usage::Free, 0).into_any_element());
                children.push(secondary(p, text::CAPTION, "None right now.").px(px(10.)).pb(px(4.)).into_any_element());
            }
        }
        let leftovers = model.leftover_lease_sims().len();
        if leftovers > 0 && model.shows_rows(Usage::Stopped) {
            let helper_on = Bar::get(cx).keep_light.read(cx).is_on();
            children.push(leftovers_line(p, model, leftovers, helper_on));
        }
        // An overlay scrollbar, shown while the list scrolls, as a SwiftUI
        // ScrollView has.
        div()
            .relative()
            .child(
                div()
                    .id("simulators")
                    .max_h(px(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(v_flex().gap(px(1.)).px(px(6.)).py(px(6.)).children(children)),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }
}

/// Under the list: the leftover lease simulators, with Delete… (or the
/// question once it was pressed).
fn leftovers_line(p: &Palette, model: &BarModel, count: usize, helper_on: bool) -> AnyElement {
    let body = if model.confirm_delete == Some(DeleteAsk::Leftovers) {
        let (title, detail) = BarModel::leftovers_question(count);
        sim_row::delete_question(p, "delete-leftovers", title, detail)
    } else {
        h_flex()
            .gap(px(8.))
            .child(secondary(p, text::CAPTION, model.leftovers_line(count, helper_on)).flex_1().min_w_0().truncate())
            .child(
                Button::new("delete-leftovers")
                    .label("Delete…")
                    .ghost()
                    .small()
                    .tip("Delete the stopped simulators fast-ios made for leases that have ended.")
                    .on_click(|_, _, cx| Bar::get(cx).ask_delete_leftovers(cx)),
            )
            .into_any_element()
    };
    div().px(px(10.)).pt(px(6.)).pb(px(4.)).child(body).into_any_element()
}

// MARK: States

/// The height of an SF Symbol's frame at a light-weight point size, as the
/// Swift app's empty and error states laid it out: 30 pt `iphone.slash` is
/// 33 pt tall, 28 pt `exclamationmark.triangle` 30.5 pt.
pub fn symbol_frame_height(size: f32) -> f32 {
    (size * 1.087 * 2.).ceil() / 2.
}

fn centered_state(
    p: &Palette,
    symbol: impl Into<Icon>,
    size: f32,
    tint: gpui::Hsla,
    title: &'static str,
    detail: String,
) -> gpui::Stateful<gpui::Div> {
    v_flex()
        .id("state")
        .items_center()
        .gap(px(10.))
        .px(px(24.))
        .py(px(22.))
        .w_full()
        .child(widgets::symbol_frame(Icon::new(symbol).size(px(size)).text_color(tint), symbol_frame_height(size)))
        // `.headline`, which is bold on macOS.
        .child(widgets::label(p, text::HEADLINE, FontWeight::BOLD, title))
        .child(secondary(p, text::CALLOUT, detail).text_center())
}

fn empty_state(p: &Palette, keep_light_on: bool) -> AnyElement {
    let detail = if keep_light_on {
        "Create one in Xcode under Window > Devices and Simulators. It appears here and starts light."
    } else {
        "Create one in Xcode under Window > Devices and Simulators. It appears here. Turn on the switch above to make it light before it starts."
    };
    centered_state(p, symbols::iphone_slash(), 30., p.text_secondary, "No simulators yet", detail.into())
        .px(px(28.))
        .py(px(26.))
        .when_some(crate::app_setup::simulator_app(), |this, app| {
            this.child(
                h_flex().pt(px(2.)).child(
                    widgets::push_button("open-simulator", "Open Simulator")
                        .secondary()
                        .on_click(move |_, _, _| crate::app_setup::open_path(&app)),
                ),
            )
        })
        .into_any_element()
}

fn error_state(p: &Palette, message: &str) -> AnyElement {
    let copy = message.to_string();
    centered_state(
        p,
        symbols::triangle_light(),
        28.,
        p.orange,
        "Can't read your simulators",
        "fast-ios gets the list from Xcode, and Xcode did not answer. Check that Xcode is installed and chosen in Xcode > Settings > Locations, then try again.".into(),
    )
    .child(
        div()
            .w_full()
            .p(px(8.))
            .rounded(px(6.))
            .bg(widgets::group_bg(p))
            // `.caption.monospaced()`: 10 pt, on the caption's line height.
            .text_size(text::CAPTION)
            .line_height(text::line(text::CAPTION))
            .font_family("Menlo")
            .text_color(p.text.opacity(0.75))
            .line_clamp(3)
            .child(message.to_string()),
    )
    .child(
        h_flex()
            .gap(px(8.))
            .pt(px(2.))
            // Regular push buttons, the second the default (accent) one.
            .child(widgets::push_button("copy-details", "Copy Details").secondary().on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
            }))
            .child(widgets::push_button("retry", "Try Again").primary().on_click(|_, _, cx| Bar::get(cx).refresh())),
    )
    .into_any_element()
}

/// The daemon is not running (the Swift app read simctl itself and had no
/// such state).
fn unavailable_state(p: &Palette, reason: &str) -> AnyElement {
    centered_state(
        p,
        IconName::CircleMinus,
        28.,
        p.text_secondary,
        "fast-ios is not running",
        format!("{reason} Run `fast-ios on` in Terminal; this window updates by itself once it starts."),
    )
    .into_any_element()
}

/// Why agents are waiting for a simulator, and what fast-ios is doing.
fn notice_view(p: &Palette, title: &str, detail: &str) -> AnyElement {
    h_flex()
        .items_start()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(p.orange.opacity(0.10))
        .child(div().pt(px(1.)).child(symbols::alert_circle_fill().size(px(14.)).text_color(p.orange)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(widgets::label(p, text::CALLOUT, FontWeight::MEDIUM, title.to_string()))
                .child(secondary(p, text::CAPTION, detail.to_string()).line_clamp(4)),
        )
        .into_any_element()
}

fn banner_view(p: &Palette, title: &str, detail: &str) -> AnyElement {
    h_flex()
        .items_start()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(p.red.opacity(0.08))
        .child(div().pt(px(1.)).child(symbols::alert_circle_fill().size(px(14.)).text_color(p.red)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                // `.callout.weight(.medium)`.
                .child(widgets::label(p, text::CALLOUT, FontWeight::MEDIUM, title.to_string()))
                .child(secondary(p, text::CAPTION, detail.to_string()).line_clamp(3)),
        )
        .child(
            Button::new("dismiss-banner")
                .icon(IconName::X)
                .ghost()
                .xsmall()
                .tip("Dismiss")
                .on_click(|_, _, cx| Bar::get(cx).dismiss_banner(cx)),
        )
        .into_any_element()
}

/// Connect Claude Code's progress, error, or done; with a Connect button in
/// the onboarding (`large`).
pub fn claude_status(p: &Palette, claude: &ClaudeConnect, large: bool) -> AnyElement {
    let size = if large { text::BODY } else { text::CALLOUT };
    let mut col = v_flex().gap(px(10.));
    if let Some(step) = &claude.working {
        col = col.child(h_flex().gap(px(8.)).child(Spinner::new().small()).child(secondary(p, size, step.clone())));
    } else if claude.status == ClaudeStatus::Connected {
        col = col.child(notice(
            p,
            IconName::CircleCheck,
            p.green,
            "Claude Code is connected",
            "Start a new Claude Code session to use it. Ask it to run your app, and it uses a light simulator.",
            None,
        ));
    } else if let Some(error) = &claude.error {
        let copy = error.clone();
        let on_copy: OnClick =
            Rc::new(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone())));
        col = col.child(notice(
            p,
            IconName::TriangleAlert,
            p.orange,
            "Could not connect Claude Code",
            error.clone(),
            Some(("claude-copy-error", "Copy Error".into(), on_copy)),
        ));
    }
    if large && claude.status == ClaudeStatus::NotConnected && !claude.is_working() {
        let title = if claude.error.is_none() { "Connect Claude Code" } else { "Try Again" };
        col = col.child(h_flex().child(
            Button::new("claude-connect").label(title).primary().on_click(|_, _, cx| Bar::get(cx).connect_claude(cx)),
        ));
    }
    col.into_any_element()
}

// MARK: Footer

impl PanelView {
    fn footer(
        &mut self,
        p: &Palette,
        model: &BarModel,
        keep_light: &KeepLight,
        claude: &ClaudeConnect,
        mode: LabelMode,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        if self.asking_quit {
            return self.quit_question(p, keep_light, cx);
        }
        let (claude_working, claude_state) = (claude.is_working(), claude.status);
        let share_usage = fios_analytics::status().is_on();
        let bar = Bar::get(cx);
        let updates = bar.updates.read(cx).clone();
        let auto_updates = !bar.prefs.read(cx).settings.skip_update_checks;
        let notices = !bar.prefs.read(cx).settings.skip_update_notices;
        let menu_updates = updates.clone();
        // `gearshape` at the body size, as a borderless menu button draws it:
        // the SF Symbol's gear is about 12 pt across, which the Lucide cog
        // (drawn inside a 24-unit grid with a 2-unit margin) reaches at 14.
        let options = mark(
            "options",
            Button::new("options")
                .child(widgets::icon(IconName::Settings, px(GEAR_ICON_SIZE), p.text))
                .ghost()
                .small()
                .tip("Options")
                .panel_menu(gpui::Anchor::BottomLeft, move |menu, _, _| {
                    let mut menu = menu.label("Menu Bar Shows");
                    for m in LabelMode::ALL {
                        menu = menu.item(PopupMenuItem::new(m.title()).checked(m == mode).on_click(move |_, _, cx| {
                            let bar = Bar::get(cx);
                            bar.prefs.update(cx, |prefs, cx| {
                                prefs.update(|s| s.menu_bar_shows = m);
                                cx.notify();
                            });
                        }));
                    }
                    menu = menu.separator().label("Claude Code").item(claude_menu_item(claude_working, claude_state));
                    let mut menu = menu.separator().label("Updates");
                    for item in update_menu_items(&menu_updates) {
                        menu = menu.item(item);
                    }
                    menu.item(PopupMenuItem::new("Check Automatically").checked(auto_updates).on_click(
                        move |_, _, cx| {
                            let bar = Bar::get(cx);
                            bar.prefs.update(cx, |prefs, cx| {
                                prefs.update(|s| s.skip_update_checks = auto_updates);
                                cx.notify();
                            });
                        },
                    ))
                    .item(
                        PopupMenuItem::new("Notify Me About New Versions")
                            .checked(notices)
                            .disabled(!auto_updates)
                            .on_click(move |_, _, cx| {
                                let bar = Bar::get(cx);
                                bar.prefs.update(cx, |prefs, cx| {
                                    prefs.update(|s| s.skip_update_notices = notices);
                                    cx.notify();
                                });
                            }),
                    )
                    .separator()
                    .item(
                        // The same switch as onboarding and `fast-ios analytics on|off`.
                        PopupMenuItem::new("Share Anonymous Usage Data").checked(share_usage).on_click(
                            move |_, _, _| {
                                if let Err(e) = fios_analytics::set_enabled(!share_usage) {
                                    tracing::warn!("could not save the usage data choice: {e}");
                                }
                            },
                        ),
                    )
                }),
        );
        // "Update to x.y.z" beside Quit, or the update's progress.
        let update_control = if let Some(note) = &updates.installing {
            Some(
                h_flex()
                    .gap(px(6.))
                    .min_w_0()
                    .child(Spinner::new().small())
                    .child(secondary(p, text::CAPTION, note.clone()).truncate())
                    .into_any_element(),
            )
        } else {
            updates.offer().map(|latest| {
                mark(
                    "update",
                    Button::new("update")
                        .label(format!("Update to {latest}"))
                        .primary()
                        .small()
                        .tip("Installs it, then reopens fast-ios.")
                        .on_click(|_, _, cx| Bar::get(cx).install_update(cx)),
                )
            })
        };
        let set_caption = model.device_set.as_ref().map(|set| {
            let name =
                set.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| set.display().to_string());
            secondary(p, text::CAPTION, format!("Simulators from {name}")).truncate().min_w_0().flex_shrink(1.)
        });
        h_flex()
            .gap(px(8.))
            .px(px(14.))
            .py(px(9.))
            .child(options)
            .children(set_caption)
            .child(div().flex_1())
            .children(update_control)
            .child(mark(
                "quit",
                Button::new("quit")
                    .label("Quit")
                    .ghost()
                    .small()
                    .text_color(p.text_secondary)
                    .on_click(cx.listener(|this, _, _, cx| this.quit(cx))),
            ))
            .into_any_element()
    }

    fn quit_question(&mut self, p: &Palette, keep_light: &KeepLight, cx: &mut Context<'_, Self>) -> AnyElement {
        if self.quitting {
            return h_flex()
                .gap(px(8.))
                .px(px(14.))
                .py(px(12.))
                .child(Spinner::new().small())
                .child(secondary(p, text::CALLOUT, keep_light.subtitle(&BarModel::default())))
                .into_any_element();
        }
        v_flex()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .child(widgets::label(p, text::CALLOUT, FontWeight::SEMIBOLD, quit_flow::TITLE))
            .child(secondary(p, text::CAPTION, quit_flow::DETAIL))
            .child(
                h_flex()
                    .gap(px(6.))
                    .pt(px(2.))
                    .child(mark(
                        "quit-cancel",
                        Button::new("quit-cancel").label("Cancel").ghost().small().on_click(cx.listener(
                            |this, _, _, cx| {
                                this.asking_quit = false;
                                quit_flow::answer(cx, Choice::Cancel);
                                cx.notify();
                            },
                        )),
                    ))
                    .child(div().flex_1())
                    .child(mark(
                        "quit-turn-off",
                        Button::new("quit-turn-off").label("Turn Off and Quit").outline().small().on_click(
                            cx.listener(|this, _, _, cx| {
                                this.quitting = true;
                                quit_flow::answer(cx, Choice::TurnOff);
                                cx.notify();
                            }),
                        ),
                    ))
                    .child(mark(
                        "quit-keep",
                        Button::new("quit-keep")
                            .label("Quit and Keep Light")
                            .primary()
                            .small()
                            .on_click(|_, _, cx| quit_flow::answer(cx, Choice::KeepLight)),
                    )),
            )
            .into_any_element()
    }
}

/// A sentence in a menu, on as many lines as it needs.
fn note(text: &str) -> impl Iterator<Item = PopupMenuItem> {
    fit::lines(text).into_iter().map(|line| PopupMenuItem::new(line).disabled(true))
}

/// The Options menu's update items: the action, or what the last check found.
fn update_menu_items(updates: &Updates) -> Vec<PopupMenuItem> {
    let mut items = Vec::new();
    if let Some(note) = &updates.installing {
        items.push(PopupMenuItem::new(note.clone()).disabled(true));
        return items;
    }
    match &updates.info {
        Some(info) if info.installable() => {
            let latest = info.latest.clone();
            items.push(
                PopupMenuItem::new(format!("Update to fast-ios {latest}"))
                    .on_click(|_, _, cx| Bar::get(cx).install_update(cx)),
            );
        }
        Some(info) if info.available => {
            // A build from a checkout: `git pull` and build again.
            items.extend(note(&format!("fast-ios {} is out (this copy is a source build)", info.latest)));
        }
        Some(info) if !updates.checking => {
            items.push(PopupMenuItem::new(format!("fast-ios {} is the newest", info.current)).disabled(true));
        }
        _ => {}
    }
    if let Some(error) = &updates.check_error {
        items.extend(note(&format!("Could not check: {error}")));
    }
    items.push(if updates.checking {
        PopupMenuItem::new("Checking for Updates…").disabled(true)
    } else {
        PopupMenuItem::new("Check for Updates").on_click(|_, _, cx| Bar::get(cx).check_for_updates(cx, true))
    });
    items
}

/// One item that is the state and, when not connected, the action.
fn claude_menu_item(working: bool, status: ClaudeStatus) -> PopupMenuItem {
    if working {
        return PopupMenuItem::new("Connecting Claude Code…").disabled(true);
    }
    match status {
        ClaudeStatus::Checking => PopupMenuItem::new("Looking for Claude Code…").disabled(true),
        ClaudeStatus::NotFound => PopupMenuItem::new("Claude Code Not Found").disabled(true),
        ClaudeStatus::Connected => PopupMenuItem::new("Claude Code Connected").checked(true).disabled(true),
        ClaudeStatus::NotConnected => {
            PopupMenuItem::new("Connect Claude Code").on_click(|_, _, cx| Bar::get(cx).connect_claude(cx))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_frames_are_the_swift_heights() {
        // From the 0.4.2 panels: the empty state's 30 pt symbol and the
        // error state's 28 pt one.
        assert_eq!(symbol_frame_height(30.), 33.);
        assert_eq!(symbol_frame_height(28.), 30.5);
    }

    /// The loading state's body (header, divider, list) adds up as the
    /// Swift app's did: 83 + 1 + 169.5 pt.
    #[test]
    fn loading_body_height_matches_swift() {
        let line = |s| text::line(s).as_f32();
        let header = 14. + line(text::TITLE3) + 10. + 2. * line(text::CALLOUT) + 12.;
        let row = 6. + (line(text::BODY) + 4. + line(text::CAPTION)).max(28.) + 6.;
        let list = 6. + (6. + line(text::SUBHEADLINE) + 3.) + 3. * (1. + row) + 6.;
        assert_eq!(header, 83.);
        assert_eq!(row, 44.);
        assert_eq!(list, 169.5);
    }
}
