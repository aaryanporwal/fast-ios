//! Icons: gpui-component's default Lucide set plus the few more the bar
//! draws (device kinds, notices), embedded in the binary.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};
use gpui_kit_assets::{Assets, icon_assets};

pub use gpui_kit_assets::IconName;

icon_assets!(
    ExtraIcons,
    [
        Smartphone,
        Tablet,
        Watch,
        Tv,
        Glasses,
        CircleEllipsis,
        CircleMinus,
        CirclePause,
        Clock,
        Lock,
        Wrench,
        Power,
        Sparkles,
        Terminal,
        X,
    ]
);

/// SF Symbols the Swift app drew that Lucide has no match for, as SVGs in
/// the same 24-unit grid, drawn with `currentColor`.
pub mod symbols {
    use gpui_component::Icon;

    /// `iphone.slash` at light weight: a phone outline crossed out, the
    /// outline cut where the slash passes.
    pub const IPHONE_SLASH: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><defs><mask id="cut"><rect width="24" height="24" fill="#fff"/><path d="M3.5 3.5 20.5 20.5" stroke="#000" stroke-width="4"/></mask></defs><g mask="url(#cut)"><rect x="6.5" y="2.5" width="11" height="19" rx="2.6"/><path d="M10.6 5.3h2.8"/></g><path d="M3.5 3.5 20.5 20.5"/></svg>"##;

    /// `exclamationmark.triangle` at light weight.
    pub const TRIANGLE_LIGHT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/></svg>"#;

    /// `exclamationmark.circle.fill`: a filled circle with the mark cut out.
    pub const ALERT_CIRCLE_FILL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path fill-rule="evenodd" d="M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20zM10.85 6.4h2.3l-.42 7.9h-1.46zM12 15.6a1.4 1.4 0 1 0 0 2.8a1.4 1.4 0 1 0 0-2.8z"/></svg>"#;

    /// [`IPHONE_SLASH`] as an icon.
    pub fn iphone_slash() -> Icon {
        Icon::default().data(IPHONE_SLASH)
    }

    /// [`TRIANGLE_LIGHT`] as an icon.
    pub fn triangle_light() -> Icon {
        Icon::default().data(TRIANGLE_LIGHT)
    }

    /// [`ALERT_CIRCLE_FILL`] as an icon.
    pub fn alert_circle_fill() -> Icon {
        Icon::default().data(ALERT_CIRCLE_FILL)
    }
}

/// The app's asset source.
#[derive(Clone, Copy, Debug, Default)]
pub struct BarAssets;

impl AssetSource for BarAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(found) => Ok(Some(found)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut all = ExtraIcons.list(path)?;
        all.extend(Assets.list(path)?);
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws `svg` at 48 px and returns the alpha at (x, y) in the 24-unit
    /// grid.
    fn alpha_at(svg: &[u8], points: &[(f32, f32)]) -> Vec<u8> {
        let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).unwrap();
        let mut pixmap = resvg::tiny_skia::Pixmap::new(48, 48).unwrap();
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(2., 2.), &mut pixmap.as_mut());
        if let Ok(dir) = std::env::var("FIOSBAR_SYMBOL_DIR") {
            let name = format!("{dir}/symbol-{}.png", svg.len());
            pixmap.save_png(name).unwrap();
        }
        points.iter().map(|&(x, y)| pixmap.pixel((x * 2.) as u32, (y * 2.) as u32).unwrap().alpha()).collect()
    }

    #[test]
    fn hand_made_symbols_draw() {
        // The phone's left edge is drawn, but cut where the slash crosses it.
        let a = alpha_at(symbols::IPHONE_SLASH, &[(6.5, 14.), (6.5, 8.6), (12., 12.), (17.5, 9.)]);
        assert!(a[0] > 128, "outline {a:?}");
        assert_eq!(a[1], 0, "cut {a:?}");
        assert!(a[2] > 128, "slash {a:?}");
        assert!(a[3] > 128, "right edge {a:?}");
        // The circle is filled and the mark is a hole.
        let a = alpha_at(symbols::ALERT_CIRCLE_FILL, &[(6., 12.), (12., 9.), (12., 17.)]);
        assert_eq!(a, vec![255, 0, 0], "{a:?}");
        let a = alpha_at(symbols::TRIANGLE_LIGHT, &[(12., 11.), (12., 20.98), (12., 15.)]);
        assert!(a[0] > 128 && a[1] > 64 && a[2] == 0, "{a:?}");
        let a = alpha_at(crate::tiger::PAW_SVG, &[(12., 17.), (9.3, 5.6), (12., 1.)]);
        assert!(a[0] == 255 && a[1] == 255 && a[2] == 0, "{a:?}");
    }

    #[test]
    fn every_icon_the_bar_draws_loads() {
        for icon in [
            IconName::Smartphone,
            IconName::Tablet,
            IconName::Watch,
            IconName::Tv,
            IconName::Glasses,
            IconName::CircleEllipsis,
            IconName::Clock,
            IconName::Lock,
            IconName::Wrench,
            IconName::Terminal,
            IconName::Power,
            IconName::X,
            IconName::Settings,
            IconName::Check,
            IconName::ChevronRight,
            IconName::ChevronDown,
            IconName::TriangleAlert,
            IconName::CircleAlert,
            IconName::CircleCheck,
            IconName::CircleX,
            IconName::Info,
            IconName::RefreshCw,
            IconName::CirclePause,
            IconName::CircleMinus,
            IconName::Sparkles,
        ] {
            let path = icon.path();
            let bytes = BarAssets.load(&path).unwrap();
            assert!(bytes.is_some_and(|b| b.starts_with(b"<svg")), "{path} is missing");
        }
    }
}
