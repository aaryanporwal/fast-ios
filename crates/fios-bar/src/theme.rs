//! Light and dark tokens, following the system appearance and accent colour.
//!
//! The values are the macOS system colours the SwiftUI app drew with
//! (label, secondaryLabel, quaternary fills, separator, the accent and the
//! semantic greens, oranges and reds), so both apps look alike side by side.
//! gpui-component's own theme is kept in step, so its switches, buttons and
//! menus use the same accent and surfaces.

use gpui::{App, Global, Hsla, Pixels, Rgba, WindowAppearance, px, rgba};
use gpui_component::{Theme, ThemeMode};

/// The user's accent colour (System Settings > Appearance).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Accent {
    /// Blue, and "Multicolor".
    #[default]
    Blue,
    /// Purple.
    Purple,
    /// Pink.
    Pink,
    /// Red.
    Red,
    /// Orange.
    Orange,
    /// Yellow.
    Yellow,
    /// Green.
    Green,
    /// Graphite.
    Graphite,
}

impl Accent {
    /// From `defaults read -g AppleAccentColor`: absent is Multicolor (blue).
    pub fn from_defaults(value: Option<&str>) -> Self {
        match value.map(str::trim).and_then(|v| v.parse::<i32>().ok()) {
            Some(-1) => Accent::Graphite,
            Some(0) => Accent::Red,
            Some(1) => Accent::Orange,
            Some(2) => Accent::Yellow,
            Some(3) => Accent::Green,
            Some(5) => Accent::Purple,
            Some(6) => Accent::Pink,
            _ => Accent::Blue,
        }
    }

    /// Reads the system setting. Off macOS, blue.
    pub fn read_system() -> Self {
        if !cfg!(target_os = "macos") {
            return Accent::Blue;
        }
        let out = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleAccentColor"])
            .stderr(std::process::Stdio::null())
            .output();
        match out {
            Ok(out) if out.status.success() => Self::from_defaults(Some(&String::from_utf8_lossy(&out.stdout))),
            _ => Accent::Blue,
        }
    }

    /// `controlAccentColor` in light and dark appearance, as 0xRRGGBBAA.
    fn rgba(self, dark: bool) -> u32 {
        match (self, dark) {
            (Accent::Blue, false) => 0x007AFFFF,
            (Accent::Blue, true) => 0x0A84FFFF,
            (Accent::Purple, false) => 0x953D96FF,
            (Accent::Purple, true) => 0xA550A7FF,
            (Accent::Pink, false) => 0xE03B88FF,
            (Accent::Pink, true) => 0xF74F9EFF,
            (Accent::Red, false) => 0xE0383EFF,
            (Accent::Red, true) => 0xFF5257FF,
            (Accent::Orange, false) => 0xF7821BFF,
            (Accent::Orange, true) => 0xFF9230FF,
            (Accent::Yellow, false) => 0xFFC726FF,
            (Accent::Yellow, true) => 0xFFD60AFF,
            (Accent::Green, false) => 0x62BA46FF,
            (Accent::Green, true) => 0x60C94FFF,
            (Accent::Graphite, false) => 0x989898FF,
            (Accent::Graphite, true) => 0x8C8C8CFF,
        }
    }

    /// Text on the accent: white, except on yellow where black reads better.
    fn on_accent(self) -> u32 {
        if self == Accent::Yellow { 0x000000D9 } else { 0xFFFFFFFF }
    }
}

/// Every colour and size the views use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Dark appearance.
    pub dark: bool,
    /// The menu window's surface, opaque (rings drawn against it).
    pub panel: Hsla,
    /// The menu window's surface over the system menu material (an
    /// `NSVisualEffectView` under the content, which blurs and tints the
    /// desktop itself): clear, so the material shows as it does in the
    /// SwiftUI app. Where the material is missing (Reduce Transparency) the
    /// system draws it opaque on its own.
    pub panel_material: Hsla,
    /// A normal window's background (onboarding, the panel in a window).
    pub window: Hsla,
    /// The hairline around the menu window.
    pub panel_border: Hsla,
    /// Primary text (`labelColor`).
    pub text: Hsla,
    /// Secondary text (`secondaryLabelColor`).
    pub text_secondary: Hsla,
    /// Tertiary text and chevrons.
    pub text_tertiary: Hsla,
    /// Grouped backgrounds, badges, the empty bar (`.quaternary`).
    pub fill: Hsla,
    /// A stronger fill (an expanded row, chips).
    pub fill_strong: Hsla,
    /// Row hover and keyboard selection.
    pub hover: Hsla,
    /// Divider lines.
    pub separator: Hsla,
    /// The accent.
    pub accent: Hsla,
    /// Text and symbols on the accent.
    pub on_accent: Hsla,
    /// Running dot, success marks.
    pub green: Hsla,
    /// Warnings, leases.
    pub orange: Hsla,
    /// Errors.
    pub red: Hsla,
    /// Information marks.
    pub blue: Hsla,
}

fn c(v: u32) -> Hsla {
    let r: Rgba = rgba(v);
    r.into()
}

impl Palette {
    /// The palette for an appearance and accent.
    pub fn new(dark: bool, accent: Accent) -> Self {
        if dark {
            Palette {
                dark,
                // The menu material in dark mode is close to black, not the
                // grey of a window.
                panel: c(0x1E1E20FF),
                panel_material: c(0x00000000),
                window: c(0x1F1F21FF),
                panel_border: c(0xFFFFFF26),
                text: c(0xFFFFFFD9),
                text_secondary: c(0xFFFFFF8C),
                text_tertiary: c(0xFFFFFF40),
                fill: c(0xFFFFFF14),
                fill_strong: c(0xFFFFFF1F),
                hover: c(0xFFFFFF12),
                separator: c(0xFFFFFF1A),
                accent: c(accent.rgba(true)),
                on_accent: c(accent.on_accent()),
                green: c(0x30D158FF),
                orange: c(0xFF9F0AFF),
                red: c(0xFF453AFF),
                blue: c(0x0A84FFFF),
            }
        } else {
            Palette {
                dark,
                panel: c(0xF4F4F5FF),
                panel_material: c(0x00000000),
                window: c(0xECECECFF),
                panel_border: c(0x0000001F),
                text: c(0x000000D9),
                text_secondary: c(0x00000080),
                text_tertiary: c(0x00000042),
                fill: c(0x0000000D),
                fill_strong: c(0x00000014),
                hover: c(0x0000000F),
                separator: c(0x0000001A),
                accent: c(accent.rgba(false)),
                on_accent: c(accent.on_accent()),
                green: c(0x34C759FF),
                orange: c(0xFF9500FF),
                red: c(0xFF3B30FF),
                blue: c(0x007AFFFF),
            }
        }
    }

    /// A tinted background for a notice in `tint`.
    pub fn tint_bg(&self, tint: Hsla) -> Hsla {
        tint.opacity(if self.dark { 0.16 } else { 0.1 })
    }
}

/// macOS text sizes (SwiftUI's on macOS).
pub mod text {
    use gpui::{DefiniteLength, relative};

    use super::{Pixels, px};
    /// Line height as a multiple of the font size, for the onboarding.
    /// GPUI's default (about 1.6) makes every row taller.
    pub const LINE_HEIGHT: DefiniteLength = relative(1.25);

    /// SF Pro's ascender plus descender as a multiple of the font size
    /// ((1950 + 494) / 2048 units). SwiftUI sets one line of text on this
    /// height, with no extra leading.
    pub const SF_LINE: f32 = 2444. / 2048.;

    /// The height SwiftUI gives one line of system text at `size`: the font's
    /// ascender plus descender, rounded up to whole Retina pixels (half
    /// points). 10 pt text is 12 pt tall, 11 pt 13.5, 12 pt 14.5, 13 pt 16,
    /// 15 pt 18 and 28 pt 33.5. The panel sets every text element on this,
    /// so its height adds up as the Swift app's did.
    pub fn line(size: Pixels) -> Pixels {
        px((size.as_f32() * SF_LINE * 2.).ceil() / 2.)
    }
    /// `.caption`.
    pub const CAPTION: Pixels = px(10.);
    /// `.subheadline`.
    pub const SUBHEADLINE: Pixels = px(11.);
    /// `.callout`.
    pub const CALLOUT: Pixels = px(12.);
    /// `.body`.
    pub const BODY: Pixels = px(13.);
    /// `.title3`.
    pub const TITLE3: Pixels = px(15.);
    /// `.headline`: the body size, bold (on macOS `.headline` is bold, not
    /// semibold as on iOS).
    pub const HEADLINE: Pixels = px(13.);
    /// Page titles in the onboarding.
    pub const TITLE: Pixels = px(24.);
    /// The big saved figure.
    pub const HERO: Pixels = px(28.);
}

/// The current appearance and accent, as a GPUI global.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BarTheme {
    /// The colours.
    pub palette: Palette,
    /// The accent they were made with.
    pub accent: Accent,
    /// `--appearance` pinned it.
    pub forced: Option<bool>,
}

impl Global for BarTheme {}

/// `cx.bar_theme()` in views.
pub trait BarThemeExt {
    /// The palette.
    fn palette(&self) -> Palette;
}

impl BarThemeExt for App {
    fn palette(&self) -> Palette {
        self.try_global::<BarTheme>().map(|t| t.palette).unwrap_or_else(|| Palette::new(false, Accent::Blue))
    }
}

/// True for the dark system appearances.
pub fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

/// Sets the theme for an appearance (unless `--appearance` pinned one) and
/// an accent, and keeps gpui-component's theme in step.
pub fn apply(cx: &mut App, appearance: WindowAppearance, accent: Option<Accent>) {
    let current = cx.try_global::<BarTheme>().copied();
    let forced = current.and_then(|t| t.forced);
    let accent = accent.or(current.map(|t| t.accent)).unwrap_or_default();
    let dark = forced.unwrap_or_else(|| is_dark(appearance));
    let palette = Palette::new(dark, accent);
    if current.is_some_and(|t| t.palette == palette) {
        return;
    }
    cx.set_global(BarTheme { palette, accent, forced });
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |theme| {
        theme.font_size = text::BODY;
        theme.radius = px(6.);
        theme.radius_lg = px(10.);
        theme.shadow = false;
        theme.primary = palette.accent;
        theme.primary_hover = palette.accent.opacity(0.9);
        theme.primary_active = palette.accent.opacity(0.8);
        theme.primary_foreground = palette.on_accent;
        theme.button_primary = palette.accent;
        theme.button_primary_hover = palette.accent.opacity(0.9);
        theme.button_primary_active = palette.accent.opacity(0.8);
        theme.button_primary_foreground = palette.on_accent;
        theme.ring = palette.accent.opacity(0.5);
        theme.foreground = palette.text;
        theme.muted_foreground = palette.text_secondary;
        theme.border = palette.separator;
        theme.popover = if dark { c(0x323234FF) } else { c(0xFBFBFBFF) };
        theme.popover_foreground = palette.text;
        // Default push buttons ("Copy Details", "Open Simulator"): filled
        // grey, as AppKit draws them.
        theme.button_secondary = if dark { c(0xFFFFFF2E) } else { c(0x0000001A) };
        theme.button_secondary_hover = if dark { c(0xFFFFFF3D) } else { c(0x00000024) };
        theme.button_secondary_active = if dark { c(0xFFFFFF4D) } else { c(0x0000002E) };
        theme.button_secondary_foreground = palette.text;
        // Placeholders as SwiftUI's `.redacted`: clearly visible grey bars.
        theme.skeleton = if dark { c(0xFFFFFF29) } else { c(0x0000001C) };
        theme.accent = palette.hover;
        theme.accent_foreground = palette.text;
        // A white knob in both appearances, as the system switch has.
        theme.tokens.switch_thumb = gpui::white().into();
        // gpui-component's `Root` fills every window with this before our
        // views draw. Clear, so the popup's menu material shows through;
        // the views that need a solid surface (the onboarding window, the
        // panel in a normal window) draw `Palette::window` themselves.
        theme.tokens.background = gpui::transparent_black().into();
    });
    cx.refresh_windows();
}

/// Pins the appearance (`--appearance`): later system changes are ignored.
pub fn force(cx: &mut App, dark: bool) {
    let accent = cx.try_global::<BarTheme>().map(|t| t.accent).unwrap_or_default();
    // A stale palette, so `apply` does not take the pinned one as current.
    cx.set_global(BarTheme { palette: Palette::new(!dark, accent), accent, forced: Some(dark) });
    apply(cx, WindowAppearance::Light, Some(accent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_from_defaults() {
        assert_eq!(Accent::from_defaults(None), Accent::Blue);
        assert_eq!(Accent::from_defaults(Some("4\n")), Accent::Blue);
        assert_eq!(Accent::from_defaults(Some("-1")), Accent::Graphite);
        assert_eq!(Accent::from_defaults(Some("0")), Accent::Red);
        assert_eq!(Accent::from_defaults(Some("5")), Accent::Purple);
        assert_eq!(Accent::from_defaults(Some("6")), Accent::Pink);
        assert_eq!(Accent::from_defaults(Some("garbage")), Accent::Blue);
    }

    #[test]
    fn palettes_differ_by_appearance() {
        let light = Palette::new(false, Accent::Blue);
        let dark = Palette::new(true, Accent::Blue);
        assert!(light.text.l < 0.5, "dark text on light");
        assert!(dark.text.l > 0.5, "light text on dark");
        assert!(light.panel.l > dark.panel.l);
        assert_ne!(light.accent, dark.accent);
        assert!(light.text_secondary.a < light.text.a);
    }

    #[test]
    fn accent_follows_the_setting() {
        let blue = Palette::new(false, Accent::Blue).accent;
        let green = Palette::new(false, Accent::Green).accent;
        assert_ne!(blue, green);
        assert!(Palette::new(false, Accent::Yellow).on_accent.l < 0.5);
        assert!(Palette::new(false, Accent::Blue).on_accent.l > 0.5);
    }

    #[test]
    fn line_heights_match_swiftui() {
        let line = |s: f32| text::line(px(s)).as_f32();
        assert_eq!(line(10.), 12.);
        assert_eq!(line(11.), 13.5);
        assert_eq!(line(12.), 14.5);
        assert_eq!(line(13.), 16.);
        assert_eq!(line(15.), 18.);
        assert_eq!(line(28.), 33.5);
    }

    #[test]
    fn the_popup_surface_leaves_the_material_visible() {
        for dark in [false, true] {
            let p = Palette::new(dark, Accent::Blue);
            assert!(p.panel_material.a < 0.1, "{dark}");
            assert_eq!(p.panel.a, 1.0);
        }
    }

    #[test]
    fn dark_appearances() {
        assert!(is_dark(WindowAppearance::Dark));
        assert!(is_dark(WindowAppearance::VibrantDark));
        assert!(!is_dark(WindowAppearance::Light));
        assert!(!is_dark(WindowAppearance::VibrantLight));
    }
}
