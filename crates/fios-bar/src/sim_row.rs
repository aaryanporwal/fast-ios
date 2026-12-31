//! One simulator. Click to show its actions and what is turned off
//! (Swift: `SimRowView`, `DeviceBadge`, `RowDetail`, `RepairLine`).

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};

use crate::app::Bar;
use crate::assets::IconName;
use crate::bytes;
use crate::fit::{PanelMenu as _, Tip as _};
use crate::model::{LightStatus, Simulator, Usage};
use crate::panel::PanelView;
use crate::self_test::mark;
use crate::source::ProfileChoice;
use crate::state::{self, BarModel, DeleteAsk};
use crate::theme::{Palette, text};
use crate::widgets::{self, secondary};

/// The row for `row`, with its details when it is the expanded one.
pub fn render(
    p: &Palette,
    row: &Simulator,
    usage: Usage,
    model: &BarModel,
    show_off: bool,
    cx: &mut Context<'_, PanelView>,
) -> AnyElement {
    let udid = row.udid.clone();
    let expanded = model.expanded.as_deref() == Some(udid.as_str());
    let selected = model.selected.as_deref() == Some(udid.as_str());
    let busy_note = model.busy.get(&udid).cloned();

    let trailing: Option<AnyElement> = if busy_note.is_some() {
        Some(Spinner::new().small().into_any_element())
    } else if let Some(lease) = &row.lease {
        Some(
            v_flex()
                .items_end()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(text::CALLOUT)
                        .line_height(text::line(text::CALLOUT))
                        .text_color(p.text)
                        .child(lease.held(chrono::Utc::now())),
                )
                .children(row.memory.map(|m| secondary(p, text::CAPTION, bytes::mb(m.bytes))))
                .into_any_element(),
        )
    } else if let Some(m) = row.memory {
        Some(
            v_flex()
                .items_end()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(text::CALLOUT)
                        .line_height(text::line(text::CALLOUT))
                        .text_color(p.text)
                        .child(bytes::mb(m.bytes)),
                )
                .child(secondary(p, text::CAPTION, format!("{} processes", m.processes)))
                .into_any_element(),
        )
    } else if row.is_booted() {
        Some(secondary(p, text::CAPTION, "Measuring").into_any_element())
    } else {
        None
    };

    let toggle_id = udid.clone();
    let summary = h_flex()
        .id(SharedString::from(format!("row-{udid}")))
        .gap(px(10.))
        .px(px(10.))
        .py(px(7.))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            let bar = Bar::get(cx);
            bar.model.update(cx, |m, cx| {
                m.toggle(&toggle_id);
                cx.notify();
            });
        })
        .child(widgets::device_badge(p, row.kind, usage))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                // `.body.weight(.medium)`.
                .child(widgets::label(p, text::BODY, FontWeight::MEDIUM, row.name.clone()).truncate())
                .child(
                    secondary(p, text::CAPTION, busy_note.clone().unwrap_or_else(|| row.subtitle(usage)))
                        .when(usage == Usage::InUse && busy_note.is_none(), |this| this.text_color(p.accent))
                        .truncate(),
                ),
        )
        .children(trailing.map(|t| div().pl(px(8.)).child(t)))
        .child(widgets::icon(
            if expanded { IconName::ChevronDown } else { IconName::ChevronRight },
            px(12.),
            p.text_tertiary,
        ));

    let background = if expanded {
        Some(p.fill_strong)
    } else if selected {
        Some(p.hover)
    } else {
        None
    };
    let copy_id = udid.clone();
    v_flex()
        .id(SharedString::from(format!("sim-{udid}")))
        .rounded(px(8.))
        .when_some(background, |this, bg| this.bg(bg))
        .when(!expanded, |this| this.hover(|this| this.bg(p.hover)))
        .child(mark(format!("row-{udid}"), summary))
        .when(expanded, |this| this.child(detail(p, row, model, show_off, busy_note.is_some(), cx)))
        .context_menu(move |menu, _, _| {
            let udid = copy_id.clone();
            menu.item(PopupMenuItem::new("Copy UDID").on_click(move |_, _, cx| Bar::get(cx).copy_udid(cx, &udid)))
        })
        .into_any_element()
}

/// Actions, the profile and what is turned off.
fn detail(
    p: &Palette,
    row: &Simulator,
    model: &BarModel,
    show_off: bool,
    busy: bool,
    cx: &mut Context<'_, PanelView>,
) -> AnyElement {
    // Running, or was running when the current action started (making a
    // running simulator light can restart it).
    let running = row.is_booted() || model.booted().iter().any(|r| r.udid == row.udid);
    let lease = row.lease.as_ref().map(|lease| {
        h_flex()
            .items_start()
            .gap(px(4.))
            .child(div().pt(px(1.)).child(widgets::icon(IconName::Lock, px(11.), p.orange)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(text::CAPTION)
                    .line_height(text::line(text::CAPTION))
                    .text_color(p.orange)
                    .child(format!(
                        "Leased by {} until {}. Changing it now can break their run.",
                        lease.holder(),
                        state::format_time(lease.expires_at)
                    )),
            )
    });
    v_flex()
        .gap(px(10.))
        .pl(px(48.))
        .pr(px(12.))
        .pb(px(10.))
        .children(lease)
        .child(profile(p, row, model))
        .child(if model.confirm_delete == Some(DeleteAsk::One(row.udid.clone())) {
            let (title, detail) = BarModel::delete_question(row);
            delete_question(p, "delete", title, detail)
        } else {
            actions(p, row, model, running, busy)
        })
        .when(!row.off_groups.is_empty(), |this| this.child(what_is_off(p, row, show_off, cx)))
        .into_any_element()
}

fn profile(p: &Palette, row: &Simulator, model: &BarModel) -> AnyElement {
    let caption = |s: String| secondary(p, text::CAPTION, s).into_any_element();
    let mut lines: Vec<AnyElement> = Vec::new();
    match row.light {
        LightStatus::Light if row.disabled_count == 0 => lines.push(caption(
            "It still runs light from before fast-ios was turned off. Its services start only when it restarts, and fast-ios makes it light again then.".into(),
        )),
        LightStatus::Light => {
            lines.push(caption(format!("{} of {} optional services off.", row.disabled_count, model.slimmable_total)));
            let app = row.profile.as_ref().and_then(|pr| pr.app_path.as_deref());
            if let Some(app) = app {
                lines.push(
                    secondary(p, text::CAPTION, format!("Keeps what {} needs.", crate::model::file_name(app)))
                        .truncate()
                        .into_any_element(),
                );
            } else if row.profile.as_ref().is_some_and(|pr| pr.name == "general") {
                lines.push(caption(
                    "No app known yet, so it has the general light set. When an app asks for a service that is off, fast-ios turns it back on and remembers it for that app.".into(),
                ));
            }
            if let Some(kept) = row.kept_summary() {
                lines.push(caption(kept));
            }
            if let Some(repair) = &row.last_repair
                && (repair.failed || row.repair_still_on)
            {
                let tint = if repair.failed { p.orange } else { p.text_secondary };
                let symbol = if repair.failed { IconName::TriangleAlert } else { IconName::Wrench };
                lines.push(
                    h_flex()
                        .items_start()
                        .gap(px(4.))
                        .child(div().pt(px(1.)).child(widgets::icon(symbol, px(11.), tint)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(text::CAPTION)
                                .line_height(text::line(text::CAPTION))
                                .text_color(tint)
                                .child(state::repair_text(repair, chrono::Utc::now())),
                        )
                        .into_any_element(),
                );
            }
        }
        LightStatus::Full => lines.push(caption("Every service runs, as Xcode set it up.".into())),
        LightStatus::LightUntilRestart => lines.push(caption(
            "Its services are allowed again, but it keeps running light until it restarts. Stop and start it to make it full.".into(),
        )),
        LightStatus::FullUntilRestart => lines.push(caption(
            "It started before fast-ios was on, so it runs full until it restarts. Make Light makes it light now, without a restart; its apps keep running.".into(),
        )),
    }
    v_flex().gap(px(2.)).children(lines).into_any_element()
}

/// One recommended action and Start or Stop; everything else is under More,
/// so a first-time user sees two buttons.
fn actions(p: &Palette, row: &Simulator, model: &BarModel, running: bool, busy: bool) -> AnyElement {
    let _ = p;
    let udid = row.udid.clone();
    let main = if row.light == LightStatus::Light {
        let u = udid.clone();
        mark(
            "make-full",
            Button::new("make-full")
                .label("Make Full")
                .outline()
                .small()
                .disabled(busy)
                .tip(if running {
                    "Turns every service back on. The simulator restarts."
                } else {
                    "Turns every service back on."
                })
                .on_click(move |_, _, cx| Bar::get(cx).make_full(cx, &u)),
        )
    } else {
        let u = udid.clone();
        mark(
            "make-light",
            Button::new("make-light")
                .label("Make Light")
                .primary()
                .small()
                .disabled(busy)
                .tip(model.make_light_help(running))
                .on_click(move |_, _, cx| Bar::get(cx).make_light(cx, &u, ProfileChoice::Last)),
        )
    };
    let start_stop = {
        let u = udid.clone();
        if running {
            mark(
                "stop",
                Button::new("stop")
                    .label("Stop")
                    .outline()
                    .small()
                    .disabled(busy)
                    .on_click(move |_, _, cx| Bar::get(cx).shut_down(cx, &u)),
            )
        } else {
            mark(
                "start",
                Button::new("start")
                    .label("Start")
                    .outline()
                    .small()
                    .disabled(busy)
                    .on_click(move |_, _, cx| Bar::get(cx).boot(cx, &u)),
            )
        }
    };
    let last_title = model.last_profile_title();
    let delete_blocked = model.delete_blocked(row);
    let more = Button::new("more")
        .icon(IconName::CircleEllipsis)
        .ghost()
        .small()
        .disabled(busy)
        .tip("More actions")
        .panel_menu(gpui::Anchor::TopRight, move |menu, _, _| {
            let mut menu = menu.label("Make Light");
            if let Some(title) = &last_title {
                let u = udid.clone();
                menu = menu.item(
                    PopupMenuItem::new(title.clone())
                        .on_click(move |_, _, cx| Bar::get(cx).make_light(cx, &u, ProfileChoice::Last)),
                );
            }
            let u = udid.clone();
            menu = menu.item(PopupMenuItem::new("Light for an App…").on_click(move |_, _, cx| {
                Bar::get(cx).make_light_for_chosen_app(cx, &u);
            }));
            let u = udid.clone();
            menu = menu.item(
                PopupMenuItem::new("Turn Off Every Optional Service")
                    .on_click(move |_, _, cx| Bar::get(cx).make_light(cx, &u, ProfileChoice::EverythingOff)),
            );
            let u = udid.clone();
            menu = menu
                .separator()
                .item(PopupMenuItem::new("Copy Simulator ID").on_click(move |_, _, cx| Bar::get(cx).copy_udid(cx, &u)));
            let u = udid.clone();
            let title = if delete_blocked.is_some() { "Delete… (leased)" } else { "Delete…" };
            menu.separator().item(
                PopupMenuItem::new(title)
                    .disabled(delete_blocked.is_some())
                    .on_click(move |_, _, cx| Bar::get(cx).ask_delete(cx, &u)),
            )
        });
    h_flex().gap(px(6.)).child(main).child(start_stop).child(div().flex_1()).child(more).into_any_element()
}

/// "Delete X?" with Cancel and Delete, in a row or under the list.
pub fn delete_question(p: &Palette, id: &'static str, title: String, detail: String) -> AnyElement {
    v_flex()
        .gap(px(4.))
        .child(widgets::label(p, text::CALLOUT, FontWeight::SEMIBOLD, title))
        .child(secondary(p, text::CAPTION, detail))
        .child(
            h_flex()
                .gap(px(6.))
                .pt(px(4.))
                .child(
                    Button::new(SharedString::from(format!("{id}-confirm")))
                        .label("Delete")
                        .danger()
                        .small()
                        .on_click(|_, _, cx| Bar::get(cx).confirm_delete(cx)),
                )
                .child(
                    Button::new(SharedString::from(format!("{id}-cancel")))
                        .label("Cancel")
                        .outline()
                        .small()
                        .on_click(|_, _, cx| Bar::get(cx).cancel_delete(cx)),
                ),
        )
        .into_any_element()
}

/// "What's turned off", grouped by feature.
fn what_is_off(p: &Palette, row: &Simulator, open: bool, cx: &mut Context<'_, PanelView>) -> AnyElement {
    let udid = row.udid.clone();
    let toggle = cx.listener(move |this, _, _, cx| {
        if !this.show_off.remove(&udid) {
            this.show_off.insert(udid.clone());
        }
        cx.notify();
    });
    v_flex()
        .child(
            h_flex()
                .id("whats-off")
                .gap(px(4.))
                .cursor_pointer()
                .on_click(toggle)
                .child(widgets::icon(
                    if open { IconName::ChevronDown } else { IconName::ChevronRight },
                    px(10.),
                    p.text_secondary,
                ))
                .child(widgets::label(p, text::CAPTION, FontWeight::MEDIUM, "What's turned off")),
        )
        .when(open, |this| {
            this.child(v_flex().gap(px(8.)).pt(px(6.)).children(row.off_groups.iter().map(|group| {
                v_flex()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .child(widgets::label(p, text::CAPTION, FontWeight::MEDIUM, group.name.clone()))
                            .child(div().flex_1())
                            .child(secondary(p, text::CAPTION, group.count_text())),
                    )
                    .child(secondary(p, text::CAPTION, group.downside.clone()))
            })))
        })
        .into_any_element()
}
