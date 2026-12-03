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
        PhoneOff,
        X,
    ]
);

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
            IconName::PhoneOff,
            IconName::Sparkles,
        ] {
            let path = icon.path();
            let bytes = BarAssets.load(&path).unwrap();
            assert!(bytes.is_some_and(|b| b.starts_with(b"<svg")), "{path} is missing");
        }
    }
}
