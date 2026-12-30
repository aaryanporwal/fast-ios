//! Tooltips and menus that stay inside the panel.
//!
//! The panel is narrow and nothing can be drawn outside its window, while
//! gpui-component's tooltips never wrap and its menus may grow wider than
//! the panel: 1.1.2 cut the Update button's tooltip off at the edge. Use
//! [`Tip::tip`] and [`PanelMenu::panel_menu`]; `clippy.toml` refuses the
//! originals.

use gpui::{Anchor, Context, IntoElement, SharedString, Window, px};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
use gpui_component::switch::Switch;

use crate::panel;
use crate::theme::text;

/// What a tooltip or menu loses to margins, padding and borders.
const CHROME: f32 = 60.;
/// The widest line of text, in points.
const LINE: f32 = panel::WIDTH - CHROME;

/// A tooltip that wraps.
pub trait Tip: Sized {
    /// Shows `text` while the pointer rests here.
    fn tip(self, text: impl AsRef<str>) -> Self;
}

impl Tip for Button {
    #[allow(clippy::disallowed_methods)]
    fn tip(self, text: impl AsRef<str>) -> Self {
        self.tooltip(wrap(text.as_ref()))
    }
}

impl Tip for Switch {
    #[allow(clippy::disallowed_methods)]
    fn tip(self, text: impl AsRef<str>) -> Self {
        self.tooltip(wrap(text.as_ref()))
    }
}

/// A menu no wider than the panel; longer items end in "…".
pub trait PanelMenu {
    /// Opens the menu `build` fills in, at `anchor`.
    fn panel_menu(
        self,
        anchor: Anchor,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<'_, PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement;
}

impl PanelMenu for Button {
    #[allow(clippy::disallowed_methods)]
    fn panel_menu(
        self,
        anchor: Anchor,
        build: impl Fn(PopupMenu, &mut Window, &mut Context<'_, PopupMenu>) -> PopupMenu + 'static,
    ) -> impl IntoElement {
        self.dropdown_menu_with_anchor(anchor, move |menu, window, cx| {
            build(menu.max_w(px(panel::WIDTH - 24.)), window, cx)
        })
    }
}

/// `text` with line breaks where it would get too wide.
fn wrap(text: &str) -> SharedString {
    lines(text).join("\n").into()
}

/// `text` as lines that fit in the panel. A word too long for a line, such
/// as a file name, is broken.
pub fn lines(text: &str) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().expect("never empty");
        if line.is_empty() {
            line.push_str(word);
        } else if width(line) + width(" ") + width(word) <= LINE {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(word.to_string());
        }
        while width(lines.last().expect("never empty")) > LINE {
            let long = lines.pop().expect("never empty");
            let (mut used, mut cut) = (0., 0);
            for (at, c) in long.char_indices() {
                used += advance(c);
                if used > LINE {
                    break;
                }
                cut = at + c.len_utf8();
            }
            let (head, tail) = long.split_at(cut);
            lines.extend([head.to_string(), tail.to_string()]);
        }
    }
    lines
}

/// At least as wide as `text` is drawn, in points. Buttons have no window to
/// measure in where their tooltip is set.
fn width(text: &str) -> f32 {
    text.chars().map(advance).sum()
}

/// A generous advance for `c` in the system font at the body size, which is
/// larger than the text of tooltips.
fn advance(c: char) -> f32 {
    let em = match c {
        ' ' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' | 'i' | 'j' | 'l' => 0.3,
        'f' | 'r' | 't' | 'I' | '(' | ')' | '-' | '/' => 0.42,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 1.0,
        'A'..='Z' => 0.8,
        '\0'..='\x7f' => 0.64,
        _ => 1.3,
    };
    em * text::BODY.as_f32()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_fits() {
        for text in [
            "Install the new version of fast-ios. The app reopens when it is done.",
            "Makes this simulator light while it runs, with no restart: keeps what AVeryLongAppNameWithoutAnySpacesInItAtAllWMWMWM.app needs.",
            "日本語の名前のアプリ日本語の名前のアプリ日本語の名前のアプリ",
        ] {
            let lines = lines(text);
            assert!(lines.len() > 1 && lines.iter().all(|l| !l.is_empty() && width(l) <= LINE), "{lines:?}");
            let bare = |s: &str| s.split_whitespace().collect::<String>();
            assert_eq!(bare(&lines.concat()), bare(text), "nothing is lost");
        }
        assert_eq!(lines("Dismiss"), ["Dismiss"]);
    }

    /// The tooltip 1.1.2 cut off: up to the edge, this much was 339 pt wide.
    #[test]
    fn widths_are_not_underestimated() {
        assert!(width("Install the new version of fast-ios. The app reopens when it is") >= 339.);
    }
}
