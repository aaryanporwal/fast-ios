//! Plain geometry: where the status item is and where a popup goes.
//!
//! Everything here uses *display-local, top-left* coordinates in points:
//! the origin is the top-left corner of the display that shows the status
//! item, and y grows downwards. That is the space GPUI's
//! `WindowOptions::window_bounds` uses together with
//! `WindowOptions::display_id`, so a [`Point`] from [`popup_origin`] can be
//! handed to GPUI as is.

/// A point in display-local, top-left coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    /// Distance from the display's left edge.
    pub x: f64,
    /// Distance from the display's top edge.
    pub y: f64,
}

/// A size in points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    /// Width in points.
    pub width: f64,
    /// Height in points.
    pub height: f64,
}

/// A rectangle in display-local, top-left coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    /// The top-left corner.
    pub origin: Point,
    /// The size.
    pub size: Size,
}

impl Rect {
    /// A rectangle from its left, top, width and height.
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { origin: Point { x, y }, size: Size { width, height } }
    }

    /// The left edge.
    pub fn min_x(&self) -> f64 {
        self.origin.x
    }

    /// The right edge.
    pub fn max_x(&self) -> f64 {
        self.origin.x + self.size.width
    }

    /// The top edge.
    pub fn min_y(&self) -> f64 {
        self.origin.y
    }

    /// The bottom edge.
    pub fn max_y(&self) -> f64 {
        self.origin.y + self.size.height
    }

    /// The horizontal centre.
    pub fn mid_x(&self) -> f64 {
        self.origin.x + self.size.width / 2.0
    }

    /// True when `other` lies entirely inside this rectangle.
    pub fn contains(&self, other: &Rect) -> bool {
        other.min_x() >= self.min_x()
            && other.max_x() <= self.max_x()
            && other.min_y() >= self.min_y()
            && other.max_y() <= self.max_y()
    }

    /// This rectangle grown by `d` on every side (shrunk when negative).
    pub fn outset(&self, d: f64) -> Rect {
        Rect::new(self.origin.x - d, self.origin.y - d, self.size.width + 2.0 * d, self.size.height + 2.0 * d)
    }
}

/// Where a status item is, and what its display offers around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    /// The display's platform id (`CGDirectDisplayID` on macOS). Pass it to
    /// GPUI as `DisplayId::new(id as u64)`.
    pub display_id: u32,
    /// The display's full frame. Its origin is always (0, 0).
    pub display: Rect,
    /// The part of the display windows may use: below the menu bar and
    /// clear of the Dock.
    pub visible: Rect,
    /// The status item's button.
    pub item: Rect,
    /// The camera housing on a notched display: the gap between the menu bar
    /// areas left and right of it. `None` on displays without a notch.
    pub notch: Option<Rect>,
}

impl Anchor {
    /// The item sits on the display and not under the camera housing.
    pub fn item_is_clear(&self) -> bool {
        if self.item.size.width <= 0.0 || !self.display.outset(0.5).contains(&self.item) {
            return false;
        }
        match self.notch {
            Some(notch) => self.item.max_x() <= notch.min_x() + 1.0 || self.item.min_x() >= notch.max_x() - 1.0,
            None => true,
        }
    }
}

/// How a popup sits under its status item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// Space between the bottom of the menu bar and the popup's top.
    pub gap: f64,
    /// The popup keeps at least this far from the display's visible edges.
    pub margin: f64,
}

impl Default for Placement {
    /// The spacing macOS uses for menu bar extras: 6 pt below the menu bar
    /// and 8 pt from the screen edges.
    fn default() -> Self {
        Self { gap: 6.0, margin: 8.0 }
    }
}

/// The bottom of the menu bar the item sits in: the top of the visible frame
/// (which starts below the menu bar), or the item's own bottom when the menu
/// bar hides itself. The status button is shorter than the menu bar (22 pt in
/// a 24 to 37 pt bar), so its rectangle alone would place a popup too high.
pub fn menu_bar_bottom(anchor: &Anchor) -> f64 {
    anchor.item.max_y().max(anchor.visible.min_y())
}

/// The top-left corner for a popup of `size` under the item in `anchor`:
/// centred on the item, moved sideways as little as needed to stay inside
/// the visible frame, and `placement.gap` below the menu bar, as the
/// system's own menu bar extras open.
///
/// On a notched display the item and the popup stay on the same side of the
/// notch because the popup is centred on the item, and the visible frame
/// already starts below the (taller) menu bar.
pub fn popup_origin(anchor: &Anchor, size: Size, placement: Placement) -> Point {
    let visible = anchor.visible;
    let mut x = anchor.item.mid_x() - size.width / 2.0;
    let min_x = visible.min_x() + placement.margin;
    let max_x = visible.max_x() - size.width - placement.margin;
    // A popup wider than the screen pins to the left margin.
    x = if max_x < min_x { min_x } else { x.clamp(min_x, max_x) };
    let y = menu_bar_bottom(anchor) + placement.gap;
    Point { x: x.round(), y: y.round() }
}

/// The tallest popup that fits between its top edge and the bottom of the
/// visible frame.
pub fn max_popup_height(anchor: &Anchor, placement: Placement) -> f64 {
    let top = menu_bar_bottom(anchor) + placement.gap;
    (anchor.visible.max_y() - placement.margin - top).max(0.0)
}

/// The height a popup opens with: the height it had when it last closed
/// (or the initial height), never taller than `max_height` and never zero.
pub fn open_height(last_height: f64, max_height: f64) -> f64 {
    last_height.min(max_height).max(1.0)
}

/// The window height for content `content_height` points tall in a popup
/// whose top edge is at `top`: the content's height, rounded up to whole
/// points, but stopping `margin` above `visible_bottom` (the bottom of the
/// display's visible frame). The limit is ignored when it would leave less
/// than 100 points, so a popup opened in a strange place still shows.
pub fn fitted_height(content_height: f64, top: f64, visible_bottom: f64, margin: f64) -> f64 {
    let room = visible_bottom - top - margin;
    let wanted = if room > 100.0 { content_height.min(room) } else { content_height };
    wanted.ceil()
}

/// True when a window `current` points tall must be resized to `wanted`.
pub fn needs_resize(current: f64, wanted: f64) -> bool {
    wanted > 1.0 && (wanted - current).abs() > 0.5
}

/// Converts an AppKit rectangle (bottom-left origin, global screen space) to
/// display-local, top-left coordinates for the screen whose AppKit frame is
/// `screen`.
pub fn from_appkit(rect: Rect, screen: Rect) -> Rect {
    Rect::new(
        rect.origin.x - screen.origin.x,
        (screen.origin.y + screen.size.height) - (rect.origin.y + rect.size.height),
        rect.size.width,
        rect.size.height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(item_x: f64, notch: Option<Rect>) -> Anchor {
        Anchor {
            display_id: 1,
            display: Rect::new(0.0, 0.0, 1512.0, 982.0),
            visible: Rect::new(0.0, 37.0, 1512.0, 945.0),
            item: Rect::new(item_x, 0.0, 40.0, 37.0),
            notch,
        }
    }

    #[test]
    fn centres_under_the_item() {
        let a = anchor(1000.0, None);
        let p = popup_origin(&a, Size { width: 360.0, height: 400.0 }, Placement::default());
        assert_eq!(p, Point { x: 840.0, y: 43.0 });
    }

    #[test]
    fn opens_below_the_menu_bar_not_the_shorter_button() {
        // A 29 pt menu bar with a 22 pt button centred in it: the panel's top
        // is 6 pt below the bar (y 35), as the Swift app's was.
        let mut a = anchor(1000.0, None);
        a.visible = Rect::new(0.0, 29.0, 1512.0, 953.0);
        a.item = Rect::new(1000.0, 3.5, 40.0, 22.0);
        let p = popup_origin(&a, Size { width: 360.0, height: 400.0 }, Placement::default());
        assert_eq!(p.y, 35.0);
        assert_eq!(max_popup_height(&a, Placement::default()), 982.0 - 8.0 - 35.0);
        // An auto-hiding menu bar leaves the visible frame at the top.
        a.visible = Rect::new(0.0, 0.0, 1512.0, 982.0);
        a.item = Rect::new(1000.0, 0.0, 40.0, 24.0);
        assert_eq!(popup_origin(&a, Size { width: 360.0, height: 400.0 }, Placement::default()).y, 30.0);
    }

    #[test]
    fn stays_inside_the_right_edge() {
        let a = anchor(1460.0, None);
        let p = popup_origin(&a, Size { width: 360.0, height: 400.0 }, Placement::default());
        assert_eq!(p.x, 1512.0 - 360.0 - 8.0);
    }

    #[test]
    fn stays_inside_the_left_edge() {
        let a = anchor(10.0, None);
        let p = popup_origin(&a, Size { width: 360.0, height: 400.0 }, Placement::default());
        assert_eq!(p.x, 8.0);
    }

    #[test]
    fn wider_than_the_screen_pins_left() {
        let a = anchor(100.0, None);
        let p = popup_origin(&a, Size { width: 2000.0, height: 400.0 }, Placement::default());
        assert_eq!(p.x, 8.0);
    }

    #[test]
    fn secondary_display_is_local() {
        // A display to the left of the primary one: AppKit x is negative,
        // GPUI wants coordinates local to that display.
        let screen = Rect::new(-1920.0, 0.0, 1920.0, 1080.0);
        let item = Rect::new(-300.0, 1056.0, 30.0, 24.0); // AppKit: y is the bottom edge
        let local = from_appkit(item, screen);
        assert_eq!(local, Rect::new(1620.0, 0.0, 30.0, 24.0));
    }

    #[test]
    fn display_above_primary() {
        let screen = Rect::new(0.0, 1080.0, 2560.0, 1440.0);
        let item = Rect::new(2400.0, 2496.0, 30.0, 24.0);
        assert_eq!(from_appkit(item, screen), Rect::new(2400.0, 0.0, 30.0, 24.0));
    }

    #[test]
    fn notch_hides_items_under_it() {
        let notch = Some(Rect::new(660.0, 0.0, 190.0, 37.0));
        assert!(anchor(600.0, notch).item_is_clear());
        assert!(!anchor(700.0, notch).item_is_clear());
        assert!(anchor(860.0, notch).item_is_clear());
        assert!(anchor(700.0, None).item_is_clear());
    }

    #[test]
    fn off_screen_item_is_hidden() {
        let mut a = anchor(1500.0, None);
        assert!(!a.item_is_clear());
        a.item.size.width = 0.0;
        assert!(!a.item_is_clear());
    }

    #[test]
    fn opens_at_the_last_height_within_the_screen() {
        assert_eq!(open_height(420.0, 931.0), 420.0);
        assert_eq!(open_height(612.0, 931.0), 612.0);
        assert_eq!(open_height(1200.0, 931.0), 931.0);
        assert_eq!(open_height(0.0, 931.0), 1.0);
    }

    #[test]
    fn content_taller_than_the_initial_height_gets_its_full_height() {
        // A 690 pt panel opened at 420 pt under a 37 pt menu bar on a
        // 982 pt display: the window takes the whole content height.
        let top = 43.0;
        assert_eq!(fitted_height(690.0, top, 982.0, 8.0), 690.0);
        assert!(needs_resize(420.0, fitted_height(690.0, top, 982.0, 8.0)));
        // Fractional layout heights round up, so nothing is cut off.
        assert_eq!(fitted_height(243.25, top, 982.0, 8.0), 244.0);
    }

    #[test]
    fn content_stops_above_the_bottom_of_the_screen() {
        assert_eq!(fitted_height(2000.0, 43.0, 982.0, 8.0), 931.0);
        // Too little room to be a real limit: the content height wins.
        assert_eq!(fitted_height(300.0, 900.0, 982.0, 8.0), 300.0);
    }

    #[test]
    fn small_differences_do_not_resize() {
        assert!(!needs_resize(420.0, 420.3));
        assert!(needs_resize(420.0, 421.0));
        assert!(needs_resize(420.0, 244.0));
        assert!(!needs_resize(420.0, 0.0));
    }

    #[test]
    fn max_height_leaves_the_margin() {
        let a = anchor(1000.0, None);
        assert_eq!(max_popup_height(&a, Placement::default()), 982.0 - 8.0 - 43.0);
    }
}
