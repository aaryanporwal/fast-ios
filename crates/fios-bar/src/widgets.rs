//! Small pieces the panel and the onboarding share: dividers, notices,
//! badges and text styles, drawn from the [`Palette`].

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, FontWeight, Hsla, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _,
    Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::button::Button;
use gpui_component::{Icon, Sizable as _, h_flex, v_flex};

use crate::assets::IconName;
use crate::model::DeviceKind;
use crate::theme::{Palette, text};
use crate::tiger;

/// A click handler for a notice's button.
pub type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A hairline, inset 12 pt like the SwiftUI dividers.
pub fn divider(p: &Palette) -> impl IntoElement {
    div().mx(px(12.)).h(px(1.)).flex_none().bg(p.separator)
}

/// A full-width hairline.
pub fn rule(p: &Palette) -> impl IntoElement {
    div().h(px(1.)).flex_none().w_full().bg(p.separator)
}

/// Secondary text at `size`, on SwiftUI's line height for that size.
pub fn secondary(p: &Palette, size: Pixels, s: impl Into<SharedString>) -> gpui::Div {
    div().text_size(size).line_height(text::line(size)).text_color(p.text_secondary).child(s.into())
}

/// Primary text at `size` and `weight`, on SwiftUI's line height.
pub fn label(p: &Palette, size: Pixels, weight: FontWeight, s: impl Into<SharedString>) -> gpui::Div {
    div().text_size(size).line_height(text::line(size)).font_weight(weight).text_color(p.text).child(s.into())
}

/// A regular-size push button, as SwiftUI draws `Button("…")` on macOS: 20
/// pt tall with the title in the 13 pt body font. gpui-component's sizes
/// are in rems of 13 px, so its `small` button is 19.5 px with 11.4 px text
/// and its medium one 26 px; this keeps its colours and states.
pub fn push_button(id: &'static str, title: impl Into<SharedString>) -> Button {
    Button::new(id)
        .child(div().text_size(text::BODY).line_height(text::line(text::BODY)).child(title.into()))
        .h(px(PUSH_BUTTON_HEIGHT))
        .px(px(10.))
}

/// The height of a regular push button.
pub const PUSH_BUTTON_HEIGHT: f32 = 20.;

/// A box `height` points tall with `icon` centred in it: an SF Symbol's
/// frame is taller than its point size (the symbol sits on the font's line
/// metrics), so a symbol-sized box keeps the layout of the Swift app.
pub fn symbol_frame(icon: impl IntoElement, height: f32) -> gpui::Div {
    div().h(px(height)).flex().items_center().justify_center().child(icon)
}

/// An icon at `size` in `color`.
pub fn icon(name: IconName, size: Pixels, color: Hsla) -> Icon {
    Icon::new(name).size(size).text_color(color)
}

/// A tinted box with an icon, a title, a sentence and up to one button.
pub fn notice(
    p: &Palette,
    symbol: IconName,
    tint: Hsla,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    button: Option<(&'static str, SharedString, OnClick)>,
) -> AnyElement {
    h_flex()
        .items_start()
        .gap(px(8.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(p.tint_bg(tint))
        .child(div().pt(px(1.)).child(icon(symbol, px(14.), tint)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                // `.callout.weight(.medium)`.
                .child(label(p, text::CALLOUT, FontWeight::MEDIUM, title))
                .child(secondary(p, text::CAPTION, detail))
                .when_some(button, |this, (id, title, on_click)| {
                    this.child(h_flex().pt(px(2.)).child(
                        Button::new(id).label(title).small().outline().on_click(move |e, w, cx| on_click(e, w, cx)),
                    ))
                }),
        )
        .into_any_element()
}

/// The tiger in a 28 pt circle: white on the accent when on, the text
/// colour on grey when off.
pub fn tiger_badge(p: &Palette, on: bool, cx: &mut App) -> AnyElement {
    let (bg, fg) = if on { (p.accent, p.on_accent) } else { (p.fill, p.text.opacity(0.7)) };
    // The same glyph as the menu bar: the tiger in a bundle, else the paw.
    let tinted = if tiger::shows_tiger() { tiger::image(cx, fg) } else { None };
    let mark = match tinted {
        Some(image) => img(image).size(px(18.)).into_any_element(),
        None => Icon::default().data(tiger::PAW_SVG).size(px(14.)).text_color(fg).into_any_element(),
    };
    div()
        .size(px(28.))
        .flex_none()
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
        .into_any_element()
}

/// The device's icon in a circle: the accent when it runs light, grey
/// otherwise, dimmed when stopped, with a green dot while running.
pub fn device_badge(p: &Palette, kind: DeviceKind, booted: bool, light: bool) -> AnyElement {
    let lit = light && booted;
    let (bg, fg) = if lit { (p.accent, p.on_accent) } else { (p.fill, p.text.opacity(if booted { 0.8 } else { 0.5 })) };
    let symbol = match kind {
        DeviceKind::Phone => IconName::Smartphone,
        DeviceKind::Tablet => IconName::Tablet,
        DeviceKind::Watch => IconName::Watch,
        DeviceKind::Tv => IconName::Tv,
        DeviceKind::Vision => IconName::Glasses,
    };
    div()
        .relative()
        .size(px(28.))
        .flex_none()
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .child(icon(symbol, px(14.), fg))
        .when(booted, |this| {
            this.child(
                div()
                    .absolute()
                    .right(px(-1.))
                    .bottom(px(-1.))
                    .size(px(9.))
                    .rounded_full()
                    .bg(p.green)
                    .border(px(1.5))
                    .border_color(p.panel),
            )
        })
        .into_any_element()
}

/// A rounded group background (onboarding lists, the basis box).
pub fn group_bg(p: &Palette) -> Hsla {
    p.fill.opacity(if p.dark { 0.8 } else { 0.6 })
}
