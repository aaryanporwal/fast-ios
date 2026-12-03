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

/// Secondary text at `size`.
pub fn secondary(p: &Palette, size: Pixels, s: impl Into<SharedString>) -> gpui::Div {
    div().text_size(size).text_color(p.text_secondary).child(s.into())
}

/// Primary text at `size` and `weight`.
pub fn label(p: &Palette, size: Pixels, weight: FontWeight, s: impl Into<SharedString>) -> gpui::Div {
    div().text_size(size).font_weight(weight).text_color(p.text).child(s.into())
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
                .child(label(p, text::CALLOUT, FontWeight::SEMIBOLD, title))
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
