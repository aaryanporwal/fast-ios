//! A macOS menu bar status item for [GPUI](https://www.gpui.rs) apps.
//!
//! GPUI draws windows; it has no API for the menu bar's status items
//! ("menu bar extras"). This crate adds one, and (with the `gpui` feature)
//! the usual behaviour around it: a click on the item opens a borderless
//! GPUI popup anchored under it, a second click or a click anywhere else
//! closes it, and the popup window is dropped when it closes so a menu bar
//! app keeps nothing but the item resident.
//!
//! ```toml
//! [dependencies]
//! gpui-status-item = { version = "0.1", features = ["gpui"] }
//! ```
//!
//! # Layers
//!
//! - [`StatusItem`] is the `NSStatusItem` itself: a template image, an
//!   optional live text label in the menu bar font with monospaced digits,
//!   a tooltip, a click callback, the highlight, and where the item is on
//!   screen ([`StatusItem::anchor`]). It has no GPUI dependency, so it builds
//!   and type-checks without GPUI's Metal toolchain.
//! - [`geometry`] is plain math: where a popup of a given size goes under an
//!   [`Anchor`], on any display, notched or not. It is shared by both layers
//!   and tested on every platform.
//! - `StatusItemPopup` (feature `gpui`) owns the GPUI side: it opens a
//!   `WindowKind::PopUp` window at the right display and position, toggles on
//!   clicks, closes on Escape, when the window loses focus, or on a click in
//!   another app, keeps the item highlighted while open, and resizes the
//!   window to its content while keeping the top edge under the menu bar.
//!   It can put the system menu material under the content
//!   ([`add_menu_material`]).
//!
//! - [`login_item`] (feature `login-item`) turns "Open at login" on and off
//!   for the running app bundle, which most menu bar apps offer.
//!
//! On platforms other than macOS every constructor returns
//! [`Error::Unsupported`], so an app can fall back to a normal window with
//! one code path.
//!
//! # Threading
//!
//! AppKit objects live on the main thread. [`StatusItem::new`] returns
//! [`Error::NotMainThread`] elsewhere. GPUI runs its app on the main thread,
//! so calling it from GPUI code is always fine.

#![warn(missing_docs)]

#[cfg(feature = "test-support")]
pub mod fake;
pub mod geometry;
#[cfg(feature = "login-item")]
pub mod login_item;
#[cfg(feature = "gpui")]
mod popup;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod reveal;

use raw_window_handle::HasWindowHandle;

pub use geometry::{Anchor, Placement, Point, Rect, Size};
#[cfg(feature = "gpui")]
pub use popup::{OpenError, PopupEvent, PopupOptions, StatusItemPopup, content_height_probe, fit_window_height};

/// Why a status item could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Status items exist on macOS only.
    Unsupported,
    /// AppKit objects must be created on the main thread.
    NotMainThread,
    /// The status bar returned an item without a button (it never does on
    /// supported macOS versions).
    NoButton,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unsupported => write!(f, "menu bar status items exist on macOS only"),
            Error::NotMainThread => write!(f, "a status item must be created on the main thread"),
            Error::NoButton => write!(f, "the status bar returned an item without a button"),
        }
    }
}

impl std::error::Error for Error {}

/// An image for the menu bar, from PNG data.
///
/// Give one PNG per scale (for example an 18×18 and a 36×36 file for a
/// 18 pt icon); AppKit picks the one that matches the display.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateImage {
    /// PNG files, any order.
    pub representations: Vec<Vec<u8>>,
    /// The size the image is drawn at, in points.
    pub size: (f64, f64),
    /// A template image is drawn in the menu bar's text colour (black or
    /// white, dimmed when the item is disabled), using only its alpha.
    pub is_template: bool,
    /// An SF Symbol to draw instead, as a vector template image at the menu
    /// bar's text size. The PNGs are the fallback when the system has no
    /// symbol by this name.
    pub symbol: Option<String>,
}

impl TemplateImage {
    /// A template image of `size` points from PNG data at one or more scales.
    pub fn from_pngs<I, B>(pngs: I, size: (f64, f64)) -> Self
    where
        I: IntoIterator<Item = B>,
        B: Into<Vec<u8>>,
    {
        Self { representations: pngs.into_iter().map(Into::into).collect(), size, is_template: true, symbol: None }
    }

    /// Draws the SF Symbol `name` instead of the PNGs, which stay as the
    /// fallback.
    pub fn with_symbol(mut self, name: impl Into<String>) -> Self {
        self.symbol = Some(name.into());
        self
    }
}

/// What the item shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Label {
    /// The icon.
    pub image: Option<TemplateImage>,
    /// Text after the icon, in the menu bar font with monospaced digits so a
    /// live figure does not jitter as it changes.
    pub text: Option<String>,
    /// Hover text.
    pub tooltip: Option<String>,
}

/// A status item in the system menu bar. Removed from the menu bar when
/// dropped.
pub struct StatusItem {
    inner: Inner,
}

/// The real item on macOS, a fake one in tests. Off macOS without
/// `test-support` there is none, and [`StatusItem::new`] always fails.
enum Inner {
    #[cfg(target_os = "macos")]
    AppKit(macos::StatusItem),
    #[cfg(feature = "test-support")]
    Fake(fake::StatusItem),
    #[cfg(not(any(target_os = "macos", feature = "test-support")))]
    #[expect(dead_code, reason = "no item can be made here")]
    Never(std::convert::Infallible),
}

/// Runs `$real` on the AppKit item or `$fake` on the fake one. The
/// arguments in the list are the ones only a real item uses.
macro_rules! on_item {
    ($self:ident, [$($unused:ident),*], $item:ident => $real:expr, $fake_item:ident => $fake:expr) => {
        match &$self.inner {
            #[cfg(target_os = "macos")]
            Inner::AppKit($item) => $real,
            #[cfg(feature = "test-support")]
            Inner::Fake($fake_item) => {
                $(let _ = &$unused;)*
                $fake
            }
            #[cfg(not(any(target_os = "macos", feature = "test-support")))]
            Inner::Never(never) => {
                $(let _ = &$unused;)*
                match *never {}
            }
        }
    };
}

impl StatusItem {
    /// Adds an item to the right end of the menu bar. `on_click` runs on the
    /// main thread when the item is pressed (on mouse down, like the
    /// system's own items).
    ///
    /// Keep `on_click` cheap and non-reentrant: it runs inside AppKit's event
    /// handling. Forwarding to a channel, as `StatusItemPopup` does, is the
    /// pattern for GPUI apps.
    pub fn new(on_click: impl Fn() + 'static) -> Result<Self, Error> {
        #[cfg(feature = "test-support")]
        if fake::is_installed() {
            return Ok(Self { inner: Inner::Fake(fake::StatusItem::new(Box::new(on_click))?) });
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self { inner: Inner::AppKit(macos::StatusItem::new(Box::new(on_click))?) })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = on_click;
            Err(Error::Unsupported)
        }
    }

    /// Replaces the icon, the text and the tooltip.
    pub fn set_label(&self, label: &Label) {
        on_item!(self, [label], item => item.set_label(label), fake => fake.set_label(label));
    }

    /// Draws the button pressed, as the system does while an item's menu is
    /// open.
    pub fn set_highlighted(&self, highlighted: bool) {
        on_item!(self, [highlighted], item => item.set_highlighted(highlighted), _fake => ());
    }

    /// Shows a small bubble under the item with its arrow pointing at it:
    /// a bold `title` and a line of `text`, for showing someone where the
    /// item is. It stays until [`StatusItem::hide_hint`] or the next hint.
    /// Does nothing when the item has no window yet.
    pub fn show_hint(&self, title: &str, text: &str) {
        on_item!(self, [title, text], item => item.show_hint(title, text), fake => fake.show_hint());
    }

    /// Closes the bubble of [`StatusItem::show_hint`], if it is open.
    pub fn hide_hint(&self) {
        on_item!(self, [], item => item.hide_hint(), fake => fake.hide_hint());
    }

    /// Shows or hides the item without removing it.
    pub fn set_visible(&self, visible: bool) {
        on_item!(self, [visible], item => item.set_visible(visible), _fake => ());
    }

    /// Where the item is: its display, the display's visible frame, the
    /// button's frame and the notch, in display-local top-left points.
    /// `None` while the menu bar has not placed the item yet.
    pub fn anchor(&self) -> Option<Anchor> {
        on_item!(self, [], item => item.anchor(), fake => fake.anchor())
    }

    /// The item can be seen: it is on a display, not under the camera
    /// notch, and the menu bar it is in is not covered. A full menu bar on a
    /// notched Mac puts new items under the notch, and menu bar managers move
    /// hidden items off screen; an app can then show its UI another way.
    pub fn is_visible(&self) -> bool {
        on_item!(self, [], item => item.is_visible(), _fake => true)
    }

    /// The button's frame in global top-left points (from the top-left of
    /// the primary display), the space `screencapture -R` takes.
    pub fn rect_in_global_top_left(&self) -> Option<Rect> {
        on_item!(self, [], item => item.rect_in_global_top_left(), fake => fake.rect_in_global_top_left())
    }

    /// Calls `handler` on every mouse down in *other* apps, or stops when
    /// `None`. Popups use it to close on a click elsewhere even when their
    /// window never became key.
    pub fn set_outside_click_handler(&self, handler: Option<Box<dyn Fn()>>) {
        on_item!(self, [handler], item => item.set_outside_click_handler(handler), _fake => ());
    }

    /// `label` drawn as this item would draw it, on a 24 pt strip in the
    /// light or dark menu bar colour, as PNG data. For documentation
    /// screenshots: the real item may be hidden under the notch.
    pub fn render_label_png(&self, label: &Label, dark: bool) -> Option<Vec<u8>> {
        on_item!(self, [label, dark], item => item.render_label_png(label, dark), _fake => None)
    }

    /// A function that clicks the item as the mouse does, through its button
    /// and `on_click`, for self tests. Run it outside any GPUI update, as
    /// AppKit runs a real click.
    pub fn clicker(&self) -> Box<dyn Fn()> {
        on_item!(self, [], item => item.clicker(), fake => fake.clicker())
    }

    /// What a fake item shows, for tests.
    #[cfg(feature = "test-support")]
    pub fn fake_label(&self) -> Option<Label> {
        on_item!(self, [], _item => None, fake => Some(fake.label()))
    }

    /// The hint bubble of a fake item is open, for tests.
    #[cfg(feature = "test-support")]
    pub fn fake_hint_is_shown(&self) -> bool {
        on_item!(self, [], _item => false, fake => fake.hint_is_shown())
    }
}

/// The platform window number (`NSWindow.windowNumber`) of a window, for
/// tools such as `screencapture -l`. `None` off macOS.
pub fn window_number(window: &impl HasWindowHandle) -> Option<isize> {
    #[cfg(target_os = "macos")]
    {
        macos::window_number(window)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        None
    }
}

/// Recomputes a transparent window's shadow from what it has drawn, so the
/// shadow follows rounded corners. Call after the first frame.
pub fn invalidate_shadow(window: &impl HasWindowHandle) {
    #[cfg(target_os = "macos")]
    macos::invalidate_shadow(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// Puts the system menu material under a window's content: an
/// `NSVisualEffectView` that blurs and tints what is behind the window, as
/// menus and menu bar extras do, clipped to rounded corners of `radius`.
/// The window must be transparent (GPUI's
/// `WindowBackgroundAppearance::Transparent`) and its content must leave
/// the material visible. `dark` pins the material's appearance; `None`
/// follows the system. Does nothing when the window has one already.
pub fn add_menu_material(window: &impl HasWindowHandle, radius: f64, dark: Option<bool>) {
    #[cfg(target_os = "macos")]
    macos::add_menu_material(window, radius, dark);
    #[cfg(not(target_os = "macos"))]
    let _ = (window, radius, dark);
}

/// The logo's size when the hole of [`play_reveal`] opens, as a part of
/// [`Reveal::logo_width`]: the size to draw the colour logo in the content.
pub const REVEAL_DIP_SCALE: f64 = 0.9;

/// A logo intro over a window, for [`play_reveal`].
#[derive(Debug, Clone, Copy)]
pub struct Reveal<'a> {
    /// The logo as a PNG with a transparent background.
    pub logo_png: &'a [u8],
    /// The logo's width over its height.
    pub logo_aspect: f64,
    /// The logo's width on screen, in points.
    pub logo_width: f64,
    /// How far below the window's middle the logo sits, in points.
    pub logo_offset_y: f64,
    /// The logo's outer outline: points from 0 to 1 across the logo image,
    /// y going down. The hole that reveals the window has this shape.
    pub outline: &'a [(f64, f64)],
    /// The gradient the logo first shows on, sRGB from 0 to 1, from the
    /// top left corner to the bottom right one.
    pub gradient: &'a [(f64, f64, f64)],
}

/// Plays a logo intro over a window's content with Core Animation, about
/// 1.4 seconds long: the logo shows in white on a gradient, dips, and a
/// hole in its shape grows from it straight onto the content. The content should show the colour logo
/// at the same spot and [`REVEAL_DIP_SCALE`] of the size. With Reduce
/// Motion on, the gradient just fades. The layers take no clicks and remove
/// themselves at the end. Call it as the window opens, before its first
/// frame shows. Returns false (and shows nothing) off macOS or when the
/// window has no layer.
pub fn play_reveal(window: &impl HasWindowHandle, reveal: &Reveal<'_>) -> bool {
    #[cfg(target_os = "macos")]
    {
        reveal::play(window, reveal)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, reveal);
        false
    }
}

/// Changes a window's height while its top edge stays where it is (AppKit
/// keeps the bottom edge otherwise). Returns false when the platform cannot
/// do it, so the caller can fall back to GPUI's `Window::resize`.
pub fn set_height_keeping_top(window: &impl HasWindowHandle, height: f64) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::set_height_keeping_top(window, height)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, height);
        false
    }
}
