//! The first-launch intro: the tiger shows in white on the brand gradient,
//! dips, and a hole in its shape grows from it onto the Get Started page,
//! whose colour tiger sits at the same spot.
//! It is Core Animation over the onboarding window (`gpui-status-item`'s
//! `play_reveal`), so it does nothing off macOS.

use std::sync::{Arc, LazyLock};

use gpui::{Image, ImageFormat, Window};

use crate::intro_outline::{ASPECT, OUTLINE};
use crate::options::LaunchOptions;

/// The tiger logo, with a transparent background.
pub const LOGO_PNG: &[u8] = include_bytes!("../../../packaging/app/TigerLogo.png");

/// The tiger art's colours, from its top left to its bottom right.
const GRADIENT: [(f64, f64, f64); 4] = [
    (1.00, 0.80, 0.20), // yellow
    (1.00, 0.47, 0.20), // orange
    (0.78, 0.29, 0.96), // magenta
    (0.47, 0.85, 0.92), // cyan
];
/// The white tiger's width in the 560 by 600 pt onboarding window.
const LOGO_WIDTH: f64 = 168.0;
/// How far above the window's middle the tiger sits, in points.
pub const LOGO_RISE: f64 = 70.0;
/// The colour tiger's width on the Get Started page: the white tiger's
/// after its dip, so the hole opens exactly onto it.
pub const PAGE_LOGO_WIDTH: f64 = LOGO_WIDTH * gpui_status_item::REVEAL_DIP_SCALE;
/// The colour tiger's height on the Get Started page.
pub const PAGE_LOGO_HEIGHT: f64 = PAGE_LOGO_WIDTH / ASPECT;

/// The colour tiger as a GPUI image, made once.
pub fn logo_image() -> Arc<Image> {
    static LOGO: LazyLock<Arc<Image>> =
        LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, LOGO_PNG.to_vec())));
    LOGO.clone()
}

/// Whether this launch plays the intro: not for a fixture (screenshots and
/// tests want the page at once), a later page, or `--no-intro`.
pub fn plays(options: &LaunchOptions) -> bool {
    options.fixture.is_none() && options.onboarding_page == 0 && !options.no_intro
}

/// Plays the intro over `window`. Call it as the window opens.
pub fn play(window: &Window) {
    let reveal = gpui_status_item::Reveal {
        logo_png: LOGO_PNG,
        logo_aspect: ASPECT,
        logo_width: LOGO_WIDTH,
        logo_offset_y: -LOGO_RISE,
        outline: &OUTLINE,
        gradient: &GRADIENT,
    };
    if !gpui_status_item::play_reveal(window, &reveal) {
        tracing::debug!("no intro: the window has no Core Animation layer");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_on_a_real_first_launch_only() {
        let parse = |args: &[&str]| LaunchOptions::parse(std::iter::once("FastIOSBar").chain(args.iter().copied()));
        assert!(plays(&parse(&[])));
        assert!(plays(&parse(&["--onboarding"])));
        assert!(!plays(&parse(&["--onboarding", "--no-intro"])));
        assert!(!plays(&parse(&["--onboarding", "--onboarding-page", "1"])));
        assert!(!plays(&parse(&["--fixture", "finished"])));
    }

    #[test]
    fn outline_fits_the_logo() {
        assert!(OUTLINE.len() > 20);
        assert!(OUTLINE.iter().all(|&(x, y)| (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)));
        // The PNG's own size gives the same aspect as the traced outline.
        let width = u32::from_be_bytes(LOGO_PNG[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(LOGO_PNG[20..24].try_into().unwrap());
        assert!((f64::from(width) / f64::from(height) - ASPECT).abs() < 0.001);
    }
}
