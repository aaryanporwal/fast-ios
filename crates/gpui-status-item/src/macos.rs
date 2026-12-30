//! The AppKit side: an `NSStatusItem` whose button calls back into Rust.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions,
    NSBezierPath, NSBitmapImageFileType, NSBitmapImageRep, NSBox, NSBoxType, NSButton, NSCellImagePosition, NSColor,
    NSEvent, NSEventMask, NSFont, NSFontAttributeName, NSFontWeightRegular, NSForegroundColorAttributeName, NSImage,
    NSImageResizingMode, NSPopover, NSPopoverBehavior, NSScreen, NSStatusBar, NSStatusBarButton, NSStatusItem,
    NSStatusItemBehavior, NSTextField, NSVariableStatusItemLength, NSView, NSViewController,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
    NSWindowOcclusionState, NSWindowOrderingMode,
};
use objc2_foundation::{
    NSAttributedString, NSData, NSDictionary, NSEdgeInsets, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect,
    NSRectEdge, NSSize, NSString,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::geometry::{self, Anchor, Rect};
use crate::{Error, Label, TemplateImage};

type Callback = Box<dyn Fn()>;

struct TargetIvars {
    on_click: RefCell<Option<Callback>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements. The class is main
    // thread only, and its ivars are set before `init` returns.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetIvars]
    struct ButtonTarget;

    // SAFETY: NSObjectProtocol adds no requirements.
    unsafe impl NSObjectProtocol for ButtonTarget {}

    impl ButtonTarget {
        #[unsafe(method(statusItemClicked:))]
        fn status_item_clicked(&self, _sender: Option<&AnyObject>) {
            // Take the callback out while it runs, so a callback that sets a
            // new one (or drops the item) cannot alias the RefCell borrow.
            let callback = self.ivars().on_click.borrow_mut().take();
            if let Some(callback) = callback {
                callback();
                let mut slot = self.ivars().on_click.borrow_mut();
                if slot.is_none() {
                    *slot = Some(callback);
                }
            }
        }
    }
);

impl ButtonTarget {
    fn new(mtm: MainThreadMarker, on_click: Callback) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars { on_click: RefCell::new(Some(on_click)) });
        // SAFETY: NSObject's `init` takes no arguments and returns `Self`.
        unsafe { msg_send![super(this), init] }
    }
}

/// See [`crate::StatusItem`].
pub(crate) struct StatusItem {
    mtm: MainThreadMarker,
    item: Retained<NSStatusItem>,
    target: Retained<ButtonTarget>,
    image: RefCell<Option<Retained<NSImage>>>,
    monitor: RefCell<Option<Retained<AnyObject>>>,
    hint: RefCell<Option<Retained<NSPopover>>>,
}

impl StatusItem {
    pub(crate) fn new(on_click: Callback) -> Result<Self, Error> {
        let mtm = MainThreadMarker::new().ok_or(Error::NotMainThread)?;
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        // No "remove from menu bar by dragging" and no auto-hiding: the item
        // is the app's only way in.
        item.setBehavior(NSStatusItemBehavior::empty());
        let target = ButtonTarget::new(mtm, on_click);
        let button = item.button(mtm).ok_or(Error::NoButton)?;
        // SAFETY: `ButtonTarget` implements `statusItemClicked:` and is kept
        // alive by `self.target` for as long as the button can send it; the
        // action is cleared in `Drop` before the target goes away.
        unsafe {
            button.setTarget(Some(&target));
            button.setAction(Some(sel!(statusItemClicked:)));
        }
        // Act on mouse down, as the system's own menu bar extras do: the
        // popup appears while the button is still pressed.
        button.sendActionOn(NSEventMask::LeftMouseDown);
        button.setImagePosition(NSCellImagePosition::ImageLeading);
        Ok(Self { mtm, item, target, image: RefCell::new(None), monitor: RefCell::new(None), hint: RefCell::new(None) })
    }

    fn button(&self) -> Option<Retained<NSStatusBarButton>> {
        self.item.button(self.mtm)
    }

    pub(crate) fn set_label(&self, label: &Label) {
        let Some(button) = self.button() else { return };
        let image = label.image.as_ref().and_then(make_image);
        button.setImage(image.as_deref());
        *self.image.borrow_mut() = image;
        match label.text.as_deref() {
            Some(text) if !text.is_empty() => {
                // A leading space keeps the text off the image, as the
                // system's own extras space them.
                let title = attributed_title(&format!(" {text}"), None);
                button.setAttributedTitle(&title);
            }
            _ => button.setTitle(&NSString::new()),
        }
        let tooltip = label.tooltip.as_deref().map(NSString::from_str);
        button.setToolTip(tooltip.as_deref());
    }

    pub(crate) fn set_highlighted(&self, highlighted: bool) {
        if let Some(button) = self.button() {
            button.highlight(highlighted);
        }
    }

    /// Shows a small bubble under the item, its arrow pointing at it: a bold
    /// title and a line of text. It stays until `hide_hint` (or a new hint).
    pub(crate) fn show_hint(&self, title: &str, text: &str) {
        self.hide_hint();
        let Some(button) = self.button() else { return };
        if button.window().is_none() {
            return;
        }
        const WIDTH: f64 = 240.0;
        const PAD: f64 = 14.0;
        let mtm = self.mtm;
        let title_label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
        title_label.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
        let body = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
        body.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        body.setPreferredMaxLayoutWidth(WIDTH);
        let measure = |label: &NSTextField| -> f64 {
            label.cell().map_or(16.0, |cell| {
                cell.cellSizeForBounds(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, 1000.0))).height
            })
        };
        let (title_h, body_h) = (measure(&title_label), measure(&body));
        let height = PAD + title_h + 4.0 + body_h + PAD;
        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH + 2.0 * PAD, height)),
        );
        // AppKit views run y up: the title goes at the top.
        title_label.setFrame(NSRect::new(NSPoint::new(PAD, height - PAD - title_h), NSSize::new(WIDTH, title_h)));
        body.setFrame(NSRect::new(NSPoint::new(PAD, PAD), NSSize::new(WIDTH, body_h)));
        view.addSubview(&title_label);
        view.addSubview(&body);
        let controller = NSViewController::new(mtm);
        controller.setView(&view);
        let popover = NSPopover::new(mtm);
        popover.setContentViewController(Some(&controller));
        popover.setContentSize(view.frame().size);
        // It stays while the person does other things; the app closes it.
        popover.setBehavior(NSPopoverBehavior::ApplicationDefined);
        popover.setAnimates(true);
        // Point at the image, not the middle of the whole button: with a text
        // label beside it, the middle is somewhere in the text.
        let bounds = button.bounds();
        let target = match (button.image(), button.cell()) {
            (Some(_), Some(cell)) => {
                let image = cell.imageRectForBounds(bounds);
                NSRect::new(
                    NSPoint::new(image.origin.x, bounds.origin.y),
                    NSSize::new(image.size.width, bounds.size.height),
                )
            }
            _ => bounds,
        };
        popover.showRelativeToRect_ofView_preferredEdge(target, &button, NSRectEdge::MinY);
        *self.hint.borrow_mut() = Some(popover);
    }

    pub(crate) fn hide_hint(&self) {
        if let Some(popover) = self.hint.borrow_mut().take() {
            popover.close();
        }
    }

    /// Clicks the button: AppKit sends its action, as for a mouse click.
    pub(crate) fn clicker(&self) -> Box<dyn Fn()> {
        let button = self.button();
        Box::new(move || {
            if let Some(button) = &button {
                // SAFETY: `performClick:` takes any sender, `None` included,
                // and a status bar button is used on the main thread only
                // (`Retained<NSStatusBarButton>` cannot leave it).
                unsafe { button.performClick(None) };
            }
        })
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        self.item.setVisible(visible);
    }

    pub(crate) fn anchor(&self) -> Option<Anchor> {
        let button = self.button()?;
        let window = button.window()?;
        let screen = window.screen()?;
        let in_window = button.convertRect_toView(button.bounds(), None);
        let on_screen = window.convertRectToScreen(in_window);
        let frame = rect(screen.frame());
        let local = |r: NSRect| geometry::from_appkit(rect(r), frame);
        Some(Anchor {
            display_id: display_id(&screen)?,
            display: Rect::new(0.0, 0.0, frame.size.width, frame.size.height),
            visible: local(screen.visibleFrame()),
            item: local(on_screen),
            notch: notch(&screen, frame),
        })
    }

    pub(crate) fn is_visible(&self) -> bool {
        if !self.item.isVisible() {
            return false;
        }
        let Some(button) = self.button() else { return false };
        let Some(window) = button.window() else { return false };
        // Menu bar managers move hidden items off screen; another app's
        // full-screen window covers the menu bar.
        if !window.occlusionState().contains(NSWindowOcclusionState::Visible) {
            return false;
        }
        self.anchor().is_some_and(|a| a.item_is_clear())
    }

    pub(crate) fn rect_in_global_top_left(&self) -> Option<Rect> {
        let button = self.button()?;
        let window = button.window()?;
        let on_screen = window.convertRectToScreen(button.convertRect_toView(button.bounds(), None));
        // Global top-left space is measured from the top of the primary
        // display (the first screen), the space `screencapture -R` takes.
        let primary = NSScreen::screens(self.mtm).firstObject()?;
        Some(geometry::from_appkit(rect(on_screen), rect(primary.frame())))
    }

    pub(crate) fn set_outside_click_handler(&self, handler: Option<Callback>) {
        if let Some(old) = self.monitor.borrow_mut().take() {
            // SAFETY: `old` is the object `addGlobalMonitor…` returned.
            unsafe { NSEvent::removeMonitor(&old) };
        }
        let Some(handler) = handler else { return };
        let block = RcBlock::new(move |_event: NonNull<NSEvent>| handler());
        let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
        *self.monitor.borrow_mut() = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block);
    }

    pub(crate) fn render_label_png(&self, label: &Label, dark: bool) -> Option<Vec<u8>> {
        render_label_png(self.mtm, label, dark)
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        self.set_outside_click_handler(None);
        if let Some(button) = self.button() {
            // SAFETY: clearing the target and action is always valid.
            unsafe {
                button.setAction(None);
                button.setTarget(None);
            }
        }
        self.target.ivars().on_click.borrow_mut().take();
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

fn rect(r: NSRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

/// `CGDirectDisplayID` of a screen, the id GPUI's `DisplayId` wraps on macOS.
fn display_id(screen: &NSScreen) -> Option<u32> {
    let description = screen.deviceDescription();
    let key = NSString::from_str("NSScreenNumber");
    let value = description.objectForKey(&key)?;
    let number = value.downcast::<NSNumber>().ok()?;
    Some(number.unsignedIntValue())
}

/// The camera housing, in display-local top-left coordinates: the gap
/// between the two auxiliary areas, which only notched screens report.
fn notch(screen: &NSScreen, frame: Rect) -> Option<Rect> {
    let left = screen.auxiliaryTopLeftArea();
    let right = screen.auxiliaryTopRightArea();
    if left.size.width <= 0.0 || right.size.width <= 0.0 {
        return None;
    }
    // The areas are relative to the screen's own origin.
    let height = left.size.height.max(right.size.height);
    let x = left.origin.x + left.size.width;
    let width = right.origin.x - x;
    (width > 0.0).then(|| Rect::new(x, 0.0, width, height.min(frame.size.height)))
}

fn make_image(template: &TemplateImage) -> Option<Retained<NSImage>> {
    if let Some(name) = template.symbol.as_deref() {
        if let Some(image) =
            NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
        {
            // Symbols are templates already; say so in case a system draws
            // them otherwise. Their own size follows the menu bar font.
            image.setTemplate(true);
            return Some(image);
        }
    }
    let size = NSSize::new(template.size.0, template.size.1);
    let image = NSImage::initWithSize(NSImage::alloc(), size);
    let mut added = false;
    for png in &template.representations {
        let data = NSData::with_bytes(png);
        if let Some(rep) = NSBitmapImageRep::imageRepWithData(&data) {
            // Every representation draws at the image's point size; AppKit
            // picks the one that matches the screen's scale.
            rep.setSize(size);
            image.addRepresentation(&rep);
            added = true;
        }
    }
    if !added {
        return None;
    }
    image.setTemplate(template.is_template);
    Some(image)
}

fn attributed_title(text: &str, color: Option<&NSColor>) -> Retained<NSAttributedString> {
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(
        NSFont::systemFontSize(),
        // SAFETY: an immutable AppKit constant.
        unsafe { NSFontWeightRegular },
    );
    // SAFETY: the attribute names are AppKit constants.
    let (font_key, color_key) = unsafe { (NSFontAttributeName, NSForegroundColorAttributeName) };
    let string = NSString::from_str(text);
    let attributes: Retained<NSDictionary<NSString, AnyObject>> = match color {
        Some(color) => NSDictionary::from_slices(&[font_key, color_key], &[font.as_ref(), color.as_ref()]),
        None => NSDictionary::from_slices(&[font_key], &[font.as_ref()]),
    };
    // SAFETY: NSFontAttributeName maps to an NSFont and
    // NSForegroundColorAttributeName to an NSColor, as AppKit expects.
    unsafe { NSAttributedString::new_with_attributes(&string, &attributes) }
}

/// Draws `label` the way the status button shows it (same image, text and
/// font) on a strip in the menu bar's light or dark colour. A real status
/// item can sit under the notch, so documentation screenshots use this.
fn render_label_png(mtm: MainThreadMarker, label: &Label, dark: bool) -> Option<Vec<u8>> {
    let tint = if dark { NSColor::whiteColor() } else { NSColor::blackColor() };
    let button = NSButton::initWithFrame(NSButton::alloc(mtm), NSRect::ZERO);
    button.setBordered(false);
    button.setImagePosition(NSCellImagePosition::ImageLeading);
    let image = label.image.as_ref().and_then(make_image);
    button.setImage(image.as_deref());
    button.setContentTintColor(Some(&tint));
    let text = label.text.as_deref().map(|t| format!(" {t}")).unwrap_or_default();
    button.setAttributedTitle(&attributed_title(&text, Some(&tint)));
    button.sizeToFit();
    let size = button.frame().size;
    let strip_height = 24.0;
    let strip = NSBox::initWithFrame(
        NSBox::alloc(mtm),
        NSRect::new(NSPoint::ZERO, NSSize::new(size.width + 24.0, strip_height)),
    );
    strip.setBoxType(NSBoxType::Custom);
    strip.setBorderWidth(0.0);
    strip.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    strip.setContentViewMargins(NSSize::ZERO);
    strip.setFillColor(&NSColor::colorWithWhite_alpha(if dark { 0.16 } else { 0.93 }, 1.0));
    // SAFETY: immutable AppKit constants.
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    let appearance = NSAppearance::appearanceNamed(name);
    strip.setAppearance(appearance.as_deref());
    button.setFrameOrigin(NSPoint::new(12.0, ((strip_height - size.height) / 2.0).round()));
    if let Some(content) = strip.contentView() {
        content.addSubview(&button);
    } else {
        strip.addSubview(&button);
    }
    let bounds = strip.bounds();
    let rep = strip.bitmapImageRepForCachingDisplayInRect(bounds)?;
    strip.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let properties = NSDictionary::new();
    // SAFETY: an empty property dictionary is valid for PNG output.
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }?;
    Some(png.to_vec())
}

/// The `NSWindow` behind a GPUI (or any raw-window-handle) window.
fn ns_window(handle: &impl HasWindowHandle) -> Option<Retained<NSWindow>> {
    let handle = handle.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return None };
    let view: NonNull<c_void> = appkit.ns_view;
    // SAFETY: an AppKit window handle carries a valid `NSView` pointer for
    // as long as the handle is borrowed, and we only use it on the main
    // thread (the handle's owner, a GPUI window, lives there).
    let view: &NSView = unsafe { view.cast::<NSView>().as_ref() };
    view.window()
}

pub(crate) fn window_number(handle: &impl HasWindowHandle) -> Option<isize> {
    ns_window(handle).map(|w| w.windowNumber())
}

pub(crate) fn invalidate_shadow(handle: &impl HasWindowHandle) {
    if let Some(window) = ns_window(handle) {
        window.invalidateShadow();
    }
}

/// Puts an `NSVisualEffectView` with the menu material under the window's
/// content: what is behind the window is blurred and tinted as in a menu
/// or a SwiftUI `MenuBarExtra` window, clipped to rounded corners by a
/// stretchable mask image (the clipping AppKit honours for behind-window
/// blending; a layer corner radius is not reliably applied to it).
pub(crate) fn add_menu_material(handle: &impl HasWindowHandle, radius: f64, dark: Option<bool>) {
    let Some(window) = ns_window(handle) else { return };
    let Some(content) = window.contentView() else { return };
    let Some(mtm) = MainThreadMarker::new() else { return };
    let effect_class = objc2::class!(NSVisualEffectView);
    let subviews = content.subviews();
    for i in 0..subviews.count() {
        // SAFETY: `isKindOfClass:` is defined on every NSObject.
        let is_effect: bool = unsafe { msg_send![&*subviews.objectAtIndex(i), isKindOfClass: effect_class] };
        if is_effect {
            // Added already (or GPUI's own blur view, which is not used).
            return;
        }
    }
    let effect = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), content.bounds());
    effect.setMaterial(NSVisualEffectMaterial::Menu);
    effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    // Active even while another app is frontmost, as a menu bar extra is.
    effect.setState(NSVisualEffectState::Active);
    effect.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    effect.setMaskImage(Some(&rounded_mask(radius)));
    if let Some(dark) = dark {
        // SAFETY: immutable AppKit constants.
        let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
        effect.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    }
    content.addSubview_positioned_relativeTo(&effect, NSWindowOrderingMode::Below, None);
}

/// A black rounded rectangle whose corners stay `radius` while the middle
/// stretches: a mask for a view of any size.
fn rounded_mask(radius: f64) -> Retained<NSImage> {
    let edge = 2.0 * radius + 1.0;
    let handler = RcBlock::new(move |rect: NSRect| -> Bool {
        NSColor::blackColor().set();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius).fill();
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(edge, edge), false, &handler);
    image.setCapInsets(NSEdgeInsets { top: radius, left: radius, bottom: radius, right: radius });
    image.setResizingMode(NSImageResizingMode::Stretch);
    image
}

pub(crate) fn set_height_keeping_top(handle: &impl HasWindowHandle, height: f64) -> bool {
    let Some(window) = ns_window(handle) else { return false };
    let mut frame = window.frame();
    if (frame.size.height - height).abs() < 0.5 {
        return true;
    }
    // AppKit frames grow upwards from their bottom-left corner; move the
    // origin so the top edge stays under the menu bar.
    frame.origin.y += frame.size.height - height;
    frame.size.height = height;
    window.setFrame_display(frame, true);
    window.invalidateShadow();
    true
}
