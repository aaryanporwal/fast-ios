//! The AppKit side of [`crate::play_reveal`]: Core Animation layers in a
//! click-through view over the window content, removed when they finish.
//!
//! The layers, bottom to top:
//!
//! 1. `cover`: a gradient over the whole window. Its mask is the window with
//!    a hole in the shape of the logo's outline, which starts too small to
//!    see and grows until the hole is bigger than the window.
//! 2. `white_logo`: the logo's shape in white, in the middle.
//!
//! So the logo shows in white on the gradient, dips, and the hole opens in
//! its shape straight onto the window's content. The content is expected to
//! show the colour logo at the same spot, at the dipped size
//! ([`crate::REVEAL_DIP_SCALE`] of the logo width).

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSImage, NSView, NSWindowOrderingMode, NSWorkspace};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath, CGPath};
use objc2_foundation::{NSArray, NSData, NSNumber, NSPoint, NSRect, NSString};
use objc2_quartz_core::{
    CABasicAnimation, CACurrentMediaTime, CAGradientLayer, CALayer, CAMediaTiming, CAMediaTimingFunction, CAShapeLayer,
    CATransaction, CATransform3D, kCAFillModeBoth, kCAFillModeForwards, kCAFillRuleEvenOdd, kCAGravityResizeAspect,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::Reveal;

/// When each step starts and how long it takes, in seconds from the start.
mod timing {
    /// The white logo appears, at once. The bare gradient shows first
    /// (about 0.2 s); the window reaches the screen a moment after the
    /// layers are added, so the start leaves room for that.
    pub const LOGO_IN: (f64, f64) = (0.30, 0.04);
    /// After a hold, it shrinks a little.
    pub const LOGO_DIP: (f64, f64) = (1.00, 0.08);
    /// The hole grows from the logo's size until it clears the window, and
    /// the white logo fades over its first moment.
    pub const OPEN: (f64, f64) = (1.08, 0.30);
    /// With Reduce Motion: the gradient and white logo show, then fade.
    pub const CALM_FADE: (f64, f64) = (0.80, 0.30);
}

/// The logo's scale after the dip, which the hole opens from.
const DIP_SCALE: f64 = crate::REVEAL_DIP_SCALE;
/// The hole's scale before it opens: far too small to see, while the
/// rectangle around it still covers the window (a scale of 0 would collapse
/// the rectangle too and show the whole window).
const CLOSED: f64 = 0.001;

pub(crate) fn play(handle: &impl HasWindowHandle, reveal: &Reveal<'_>) -> bool {
    let Some(mtm) = MainThreadMarker::new() else { return false };
    let Some(view) = content_view(handle) else { return false };
    let Some(image) = logo_image(reveal.logo_png) else { return false };
    // A view of our own beside GPUI's, above it, which takes no clicks.
    // GPUI's view hosts its Metal layer itself, and a layer-hosting view
    // draws no subviews or sublayers of its own, so the overlay goes in the
    // window's frame view, the content view's superview.
    // SAFETY: read on the main thread while the window is alive.
    let Some(frame) = (unsafe { view.superview() }) else { return false };
    let overlay = OverlayView::new(mtm, view.frame());
    frame.addSubview_positioned_relativeTo(&overlay, NSWindowOrderingMode::Above, Some(&view));
    let Some(host) = overlay.layer() else {
        overlay.removeFromSuperview();
        return false;
    };

    let bounds = view.bounds();
    let (width, height) = (bounds.size.width, bounds.size.height);
    let scale = view.window().map_or(2.0, |w| w.backingScaleFactor());
    let logo = CGSize::new(reveal.logo_width, reveal.logo_width / reveal.logo_aspect);
    let center = CGPoint::new(width / 2.0, height / 2.0 + reveal.logo_offset_y);
    let calm = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();

    CATransaction::begin();
    CATransaction::setDisableActions(true);

    let root = CALayer::new();
    root.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height)));
    // The overlay view is flipped, so its layer, and this one, run y down.
    root.setGeometryFlipped(false);
    root.setZPosition(1000.0);

    let cover = CAGradientLayer::new();
    cover.setFrame(root.bounds());
    let colors: Vec<Retained<AnyObject>> = reveal.gradient.iter().map(|&c| cg_object(&color(c))).collect();
    let colors = NSArray::from_retained_slice(&colors);
    // SAFETY: `colors` holds CGColor objects, as `colors` must.
    unsafe { cover.setColors(Some(&colors)) };
    cover.setStartPoint(CGPoint::new(0.0, 0.0));
    cover.setEndPoint(CGPoint::new(1.0, 1.0));
    root.addSublayer(&cover);

    let white_logo = CALayer::new();
    white_logo.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), logo));
    white_logo.setPosition(center);
    white_logo.setBackgroundColor(Some(&CGColor::new_srgb(1.0, 1.0, 1.0, 1.0)));
    let shape = logo_layer(&image, logo, CGPoint::new(logo.width / 2.0, logo.height / 2.0), scale);
    // SAFETY: the mask is a fresh layer with no superlayer of its own.
    unsafe { white_logo.setMask(Some(&shape)) };
    root.addSublayer(&white_logo);

    let start = CACurrentMediaTime();
    let end = if calm {
        animate(&white_logo, "opacity", (0.0, 1.0), start, timing::LOGO_IN, linear(), true);
        animate(&root, "opacity", (1.0, 0.0), start, timing::CALM_FADE, ease_in_out(), true);
        root.setOpacity(0.0);
        timing::CALM_FADE.0 + timing::CALM_FADE.1
    } else {
        let hole = hole_mask(reveal.outline, logo, center, width, height);
        // SAFETY: the mask is a fresh layer with no superlayer of its own.
        unsafe { cover.setMask(Some(&hole)) };

        // The white logo: in at once, a hold, a small dip, then gone as the
        // hole opens onto the content's colour logo under it.
        animate(&white_logo, "opacity", (0.0, 1.0), start, timing::LOGO_IN, linear(), true);
        animate(&white_logo, "transform.scale", (1.0, DIP_SCALE), start, timing::LOGO_DIP, ease_in_out(), true);
        animate(&white_logo, "opacity", (1.0, 0.0), start, (timing::OPEN.0, 0.08), linear(), false);
        white_logo.setOpacity(0.0);

        // The hole: none until the dip ends, then from the dipped logo's
        // size to past the far corner of the window.
        let reach = grow_to(center, logo, width, height);
        animate(&hole, "transform.scale", (CLOSED, CLOSED), start, (0.0, timing::OPEN.0), linear(), true);
        animate(&hole, "transform.scale", (DIP_SCALE, reach), start, timing::OPEN, ease_in(), false);
        hole.setTransform(CATransform3D::new_scale(reach, reach, 1.0));
        timing::OPEN.0 + timing::OPEN.1
    };

    // Take the overlay away when every step has ended. It shows nothing by
    // then (the hole is past the window, or the root is see-through), so a
    // late removal leaves nothing over the content. (A CATransaction completion
    // block fires at once here: the overlay's layer is not on screen yet
    // when the transaction commits.)
    // SAFETY: `performSelector:withObject:afterDelay:` retains the target
    // until it runs `removeFromSuperview` (no arguments) on the main run loop.
    unsafe {
        let _: () = msg_send![&*overlay, performSelector: sel!(removeFromSuperview), withObject: std::ptr::null::<AnyObject>(), afterDelay: end + 0.1];
    }
    host.addSublayer(&root);
    CATransaction::commit();
    true
}

define_class!(
    // SAFETY: NSView has no subclassing requirements beyond the main thread,
    // which `thread_kind` states; the class adds no ivars.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    struct OverlayView;

    impl OverlayView {
        /// Clicks go through to the content under it.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        /// y goes down, as in the layers it holds.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl OverlayView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        // SAFETY: `initWithFrame:` is NSView's designated initialiser.
        let view: Retained<Self> = unsafe { msg_send![Self::alloc(mtm), initWithFrame: frame] };
        view.setWantsLayer(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view
    }
}

/// The window's content view (GPUI's view), from its handle.
fn content_view(handle: &impl HasWindowHandle) -> Option<Retained<NSView>> {
    let handle = handle.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return None };
    // SAFETY: an AppKit window handle carries a valid `NSView` pointer while
    // the handle is borrowed; we retain it on the main thread.
    let view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    Some(view.retain())
}

fn logo_image(png: &[u8]) -> Option<Retained<NSImage>> {
    let data = NSData::with_bytes(png);
    NSImage::initWithData(NSImage::alloc(), &data)
}

/// A layer showing the logo image, `size` big, centred on `center`.
fn logo_layer(image: &NSImage, size: CGSize, center: CGPoint, scale: CGFloat) -> Retained<CALayer> {
    let layer = CALayer::new();
    layer.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), size));
    layer.setPosition(center);
    // SAFETY: an immutable Core Animation constant.
    layer.setContentsGravity(unsafe { kCAGravityResizeAspect });
    layer.setContentsScale(scale);
    // SAFETY: an NSImage is a valid `contents` value for a layer on macOS.
    unsafe { layer.setContents(Some(image)) };
    layer
}

/// The cover's mask: everything, less the logo's outline. The shape is
/// drawn around its own origin, which sits at `center`, so scaling it grows
/// the hole from the logo. The outer rectangle is far larger than any
/// window, so it still covers everything at the largest scale.
fn hole_mask(outline: &[(f64, f64)], logo: CGSize, center: CGPoint, width: f64, height: f64) -> Retained<CAShapeLayer> {
    let path = CGMutablePath::new();
    let far = 1.0e6;
    let null = std::ptr::null();
    // SAFETY: a null transform is allowed for every CGPath call.
    unsafe {
        CGMutablePath::add_rect(
            Some(&path),
            null,
            CGRect::new(CGPoint::new(-far, -far), CGSize::new(2.0 * far, 2.0 * far)),
        );
        for (i, &(x, y)) in outline.iter().enumerate() {
            let (px, py) = ((x - 0.5) * logo.width, (y - 0.5) * logo.height);
            if i == 0 {
                CGMutablePath::move_to_point(Some(&path), null, px, py);
            } else {
                CGMutablePath::add_line_to_point(Some(&path), null, px, py);
            }
        }
    }
    CGMutablePath::close_subpath(Some(&path));
    let shape = CAShapeLayer::new();
    shape.setBounds(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height)));
    shape.setAnchorPoint(CGPoint::new(0.0, 0.0));
    shape.setPosition(center);
    let path: &CGPath = &path;
    shape.setPath(Some(path));
    // SAFETY: an immutable Core Animation constant.
    shape.setFillRule(unsafe { kCAFillRuleEvenOdd });
    shape.setFillColor(Some(&CGColor::new_srgb(0.0, 0.0, 0.0, 1.0)));
    shape.setTransform(CATransform3D::new_scale(CLOSED, CLOSED, 1.0));
    shape
}

/// How far the hole must grow, as a scale of the logo, so that the logo's
/// shape covers the whole window from `center`. The outline's narrowest
/// reach from its middle is about a third of the logo's width, so the hole
/// covers the window once a third of the logo at this scale passes the
/// window's farthest corner.
fn grow_to(center: CGPoint, logo: CGSize, width: f64, height: f64) -> f64 {
    let corners = [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)];
    let farthest = corners.iter().map(|&(x, y)| (x - center.x).hypot(y - center.y)).fold(0.0, f64::max);
    let inner = logo.width.min(logo.height) * 0.3;
    (farthest / inner).max(4.0) * 1.15
}

/// Adds a `from`→`to` animation of `key` on `layer`, `at` seconds after
/// `start`, holding `to` after it (and `from` before it if `hold_before`).
fn animate(
    layer: &CALayer,
    key: &str,
    (from, to): (f64, f64),
    start: f64,
    (at, length): (f64, f64),
    timing: Retained<CAMediaTimingFunction>,
    hold_before: bool,
) {
    let animation = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
    let (from, to) = (NSNumber::new_f64(from), NSNumber::new_f64(to));
    // SAFETY: NSNumber values suit scalar key paths such as opacity and
    // transform.scale.
    unsafe {
        animation.setFromValue(Some(&from));
        animation.setToValue(Some(&to));
    }
    animation.setBeginTime(start + at);
    animation.setDuration(length.max(0.001));
    // Only a key's first step holds its `from` before it starts; a later
    // step that did would override the earlier ones from the beginning.
    // SAFETY: immutable Core Animation constants.
    animation.setFillMode(unsafe { if hold_before { kCAFillModeBoth } else { kCAFillModeForwards } });
    animation.setRemovedOnCompletion(false);
    animation.setTimingFunction(Some(&timing));
    // Each step has its own key, so later steps do not replace earlier ones;
    // the one that started last wins while it runs.
    let name = NSString::from_str(&format!("{key}@{at}"));
    layer.addAnimation_forKey(&animation, Some(&name));
}

fn curve(a: f32, b: f32, c: f32, d: f32) -> Retained<CAMediaTimingFunction> {
    CAMediaTimingFunction::functionWithControlPoints(a, b, c, d)
}

fn linear() -> Retained<CAMediaTimingFunction> {
    curve(0.0, 0.0, 1.0, 1.0)
}
fn ease_in() -> Retained<CAMediaTimingFunction> {
    curve(0.55, 0.0, 0.85, 0.35)
}
fn ease_in_out() -> Retained<CAMediaTimingFunction> {
    curve(0.45, 0.0, 0.55, 1.0)
}

fn color((r, g, b): (f64, f64, f64)) -> objc2_core_foundation::CFRetained<CGColor> {
    CGColor::new_srgb(r, g, b, 1.0)
}

/// A CGColor as an Objective-C object, for an NSArray (they are toll-free
/// bridged).
fn cg_object(color: &CGColor) -> Retained<AnyObject> {
    let ptr: *const CGColor = color;
    // SAFETY: every CF type is an Objective-C object; retaining it through
    // objc keeps it alive as long as the Retained.
    unsafe { Retained::retain(ptr.cast_mut().cast::<AnyObject>()) }.expect("a CGColor is never null")
}
