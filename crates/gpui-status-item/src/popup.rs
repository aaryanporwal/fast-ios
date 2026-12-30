//! The GPUI side: a popup window that opens under the status item.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, DisplayId, Entity, EventEmitter, IntoElement, ParentElement as _, Pixels,
    Render, Styled as _, Subscription, WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle,
    WindowId, WindowKind, WindowOptions, canvas, div, point, px, size,
};

use crate::geometry::{self, Placement};
use crate::{Error, StatusItem};

/// A click that arrives this soon after the popup closed is the click that
/// closed it: pressing the item while the popup is open first takes focus
/// from the popup (which closes it), then delivers the item's action.
const CLOSE_DEBOUNCE: Duration = Duration::from_millis(300);

/// How the popup looks and behaves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopupOptions {
    /// The popup's width in points.
    pub width: f64,
    /// The height it opens with before its content has been measured. After
    /// the first open it reopens at the height it last had.
    pub initial_height: f64,
    /// Spacing under the item and from the screen edges.
    pub placement: Placement,
    /// Keep the popup open when it loses focus or another app is clicked.
    /// For tests and screenshots; Escape and the item still close it.
    pub keep_open: bool,
    /// Put the system menu material (an `NSVisualEffectView`, blurring
    /// what is behind the window, as menus and menu bar extras do) under
    /// the content, clipped to rounded corners of this radius. The content
    /// then draws no background of its own, or a faint one. `None` keeps
    /// the window fully transparent.
    pub blur_corner_radius: Option<f64>,
    /// Draws the material dark (`Some(true)`) or light (`Some(false)`)
    /// whatever the system appearance, for an app that pins its own
    /// appearance. `None` follows the system.
    pub dark_material: Option<bool>,
}

impl Default for PopupOptions {
    fn default() -> Self {
        Self {
            width: 360.0,
            initial_height: 420.0,
            placement: Placement::default(),
            keep_open: false,
            blur_corner_radius: None,
            dark_material: None,
        }
    }
}

/// Emitted by [`StatusItemPopup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupEvent {
    /// The popup window opened.
    Opened,
    /// The popup window closed and was dropped.
    Closed,
}

type Builder<V> = Rc<dyn Fn(&mut Window, &mut App) -> Entity<V>>;

/// A status item plus the GPUI window it opens.
///
/// The window is created on every open and closed (dropped, with its GPU
/// resources) on every close, so between opens a menu bar app holds only
/// the status item. Make one with [`StatusItemPopup::new`] inside
/// `Application::run` and keep the returned entity alive.
///
/// The popup closes when:
/// - the status item is clicked again,
/// - Escape is pressed in it,
/// - it loses focus or another app is clicked (unless `keep_open`),
/// - [`StatusItemPopup::close`] is called.
pub struct StatusItemPopup<V: Render> {
    item: StatusItem,
    options: PopupOptions,
    build: Builder<V>,
    window: Option<WindowHandle<V>>,
    closed_at: Option<Instant>,
    last_height: f64,
    held_open: bool,
    subscriptions: Vec<Subscription>,
}

impl<V: Render> EventEmitter<PopupEvent> for StatusItemPopup<V> {}

impl<V: Render> StatusItemPopup<V> {
    /// Adds the status item. `build` makes the popup's root view each time
    /// it opens (wrap it in your component library's root if it needs one).
    ///
    /// Returns [`Error::Unsupported`] off macOS: show your UI in a normal
    /// window there.
    pub fn new(
        cx: &mut App,
        options: PopupOptions,
        build: impl Fn(&mut Window, &mut App) -> Entity<V> + 'static,
    ) -> Result<Entity<Self>, Error> {
        let slot: Rc<OnceCell<WeakEntity<Self>>> = Rc::new(OnceCell::new());
        let async_cx = cx.to_async();
        let click_slot = slot.clone();
        let item = StatusItem::new(move || {
            let Some(this) = click_slot.get().cloned() else { return };
            // Leave AppKit's event handling first; GPUI state is updated on
            // the next turn of the main loop.
            async_cx
                .spawn(async move |cx| {
                    let _ = this.update(cx, |popup, cx| popup.toggle(cx));
                })
                .detach();
        })?;
        let entity = cx.new(|_| Self {
            item,
            options,
            build: Rc::new(build),
            window: None,
            closed_at: None,
            last_height: options.initial_height,
            held_open: false,
            subscriptions: Vec::new(),
        });
        let _ = slot.set(entity.downgrade());
        Ok(entity)
    }

    /// The status item, to change its label or ask where it is.
    pub fn status_item(&self) -> &StatusItem {
        &self.item
    }

    /// The open popup window, if any.
    pub fn window(&self) -> Option<WindowHandle<V>> {
        self.window
    }

    /// True while the popup is open.
    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }

    /// Keeps the popup open while it is not focused, for example while a
    /// file dialog it started is in front. Turn it off again afterwards.
    pub fn set_held_open(&mut self, held: bool) {
        self.held_open = held;
    }

    /// Opens the popup if it is closed, closes it if it is open.
    pub fn toggle(&mut self, cx: &mut Context<'_, Self>) {
        if self.window.is_some() {
            self.close(cx);
        } else if self.closed_at.is_some_and(|t| t.elapsed() < CLOSE_DEBOUNCE) {
            // This click already closed the popup (see CLOSE_DEBOUNCE).
            self.closed_at = None;
        } else {
            let _ = self.open(cx);
        }
    }

    /// Opens the popup under the item. Does nothing when it is open already.
    pub fn open(&mut self, cx: &mut Context<'_, Self>) -> Result<(), OpenError> {
        if self.window.is_some() {
            return Ok(());
        }
        let anchor = self.item.anchor().ok_or(OpenError::NotPlaced)?;
        let max_height = geometry::max_popup_height(&anchor, self.options.placement);
        let popup_size =
            geometry::Size { width: self.options.width, height: geometry::open_height(self.last_height, max_height) };
        let origin = geometry::popup_origin(&anchor, popup_size, self.options.placement);
        let bounds = Bounds {
            origin: point(px(origin.x as f32), px(origin.y as f32)),
            size: size(px(popup_size.width as f32), px(popup_size.height as f32)),
        };
        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id: Some(DisplayId::new(u64::from(anchor.display_id))),
            // Non-opaque with a clear background either way: the menu
            // material, when asked for, is a view of our own under the
            // content (GPUI's `Blurred` strips the material's tint and
            // leaves a plain blur that a menu-coloured surface hides).
            window_background: WindowBackgroundAppearance::Transparent,
            ..WindowOptions::default()
        };
        let build = self.build.clone();
        let handle = cx
            .open_window(window_options, move |window, cx| build(window, cx))
            .map_err(|e| OpenError::Gpui(e.to_string()))?;
        cx.activate(true);
        self.window = Some(handle);
        self.closed_at = None;
        self.item.set_highlighted(true);

        let this = cx.weak_entity();
        let keep_open = self.options.keep_open;
        // Focus leaving the popup closes it.
        #[expect(clippy::disallowed_methods, reason = "GPUI has no form without the lease; only `V` is held, not us")]
        let activation = handle.update(cx, |_, window, cx| {
            let this = this.clone();
            cx.observe_window_activation(window, move |_, window, cx| {
                if window.is_window_active() {
                    return;
                }
                let _ = this.update(cx, |popup, cx| {
                    if !keep_open && !popup.held_open {
                        popup.close_from_window(window, cx);
                    }
                });
            })
        });
        if let Ok(subscription) = activation {
            self.subscriptions.push(subscription);
        }
        // Escape closes it.
        let target = handle.window_id();
        let popup = cx.weak_entity();
        self.subscriptions.push(App::observe_keystrokes(cx, move |event, window, cx| {
            if event.keystroke.key == "escape" && window.window_handle().window_id() == target {
                let _ = popup.update(cx, |popup, cx| popup.close_from_window(window, cx));
            }
        }));
        // A click in another app closes it, even if it never became key.
        if !keep_open {
            let this = cx.weak_entity();
            let async_cx = cx.to_async();
            self.item.set_outside_click_handler(Some(Box::new(move || {
                let this = this.clone();
                async_cx
                    .spawn(async move |cx| {
                        let _ = this.update(cx, |popup, cx| {
                            if !popup.held_open {
                                popup.close(cx);
                            }
                        });
                    })
                    .detach();
            })));
        }
        let blur_radius = self.options.blur_corner_radius;
        let dark_material = self.options.dark_material;
        let window_id = handle.window_id();
        let _ = handle.update(cx, |_, window, cx| {
            if let Some(radius) = blur_radius {
                crate::add_menu_material(window, radius, dark_material);
            }
            // `open_window` laid the content out once already. When it is
            // taller or shorter than the height the window opened with,
            // take that height now, before the first frame is presented, so
            // the panel never shows cut off at its old height.
            if let Some(height) = take_pending_fit(window_id) {
                fit_window_height(window, height, cx);
            }
            // The shadow follows the rounded content only once it has drawn.
            window.on_next_frame(|window, _| crate::invalidate_shadow(window));
        });
        cx.emit(PopupEvent::Opened);
        cx.notify();
        Ok(())
    }

    /// Closes the popup and drops its window.
    pub fn close(&mut self, cx: &mut Context<'_, Self>) {
        let Some(handle) = self.window else { return };
        let mut height = None;
        let _ = handle.update(cx, |_, window, _| {
            height = Some(f64::from(window.bounds().size.height.as_f32()));
            window.remove_window();
        });
        self.finish_close(height, cx);
    }

    /// Like [`Self::close`], from code that already holds the popup's window.
    fn close_from_window(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.window.is_none() {
            return;
        }
        let height = f64::from(window.bounds().size.height.as_f32());
        window.remove_window();
        self.finish_close(Some(height), cx);
    }

    fn finish_close(&mut self, height: Option<f64>, cx: &mut Context<'_, Self>) {
        if let Some(handle) = self.window {
            take_pending_fit(handle.window_id());
        }
        self.window = None;
        self.closed_at = Some(Instant::now());
        if let Some(height) = height.filter(|h| *h > 1.0) {
            self.last_height = height;
        }
        self.subscriptions.clear();
        self.item.set_outside_click_handler(None);
        self.item.set_highlighted(false);
        cx.emit(PopupEvent::Closed);
        cx.notify();
    }
}

thread_local! {
    /// Heights [`content_height_probe`] measured that the window has not
    /// taken yet, by window.
    static PENDING_FITS: RefCell<HashMap<WindowId, Pixels>> = RefCell::new(HashMap::new());
}

fn take_pending_fit(window: WindowId) -> Option<Pixels> {
    PENDING_FITS.with(|fits| fits.borrow_mut().remove(&window))
}

/// Sets a window's height, keeping its top edge in place on macOS (where
/// GPUI's `resize` keeps the bottom edge), and lays the window out again at
/// the new size straight away. Use from a popup's content when its height
/// changes; [`content_height_probe`] calls it for you.
///
/// GPUI learns about a native resize from a callback that cannot run while
/// the app is already updating (it is skipped, and the window keeps drawing
/// at its old size until something else makes GPUI read its bounds again).
/// So after the native resize this tells the window its bounds changed
/// itself, which also marks it for a redraw in the same frame.
pub fn fit_window_height(window: &mut Window, height: Pixels, cx: &mut App) {
    let height = f64::from(height.as_f32()).ceil();
    if !crate::set_height_keeping_top(window, height) {
        let width = window.bounds().size.width;
        window.resize(size(width, px(height as f32)));
    }
    if geometry::needs_resize(f64::from(window.viewport_size().height.as_f32()), height) {
        window.bounds_changed(cx);
    }
}

/// An invisible element that measures its parent and resizes the window to
/// match, so a popup grows and shrinks with its content. The window stops 8
/// points above the bottom of the screen's visible area; content taller than
/// that is clipped, so give long lists a maximum height and a scroll view.
///
/// Put it as the last child of the popup's root element, and give that root
/// `.relative()` and no fixed height:
///
/// ```ignore
/// div().relative().w(px(360.)).child(content).child(content_height_probe())
/// ```
pub fn content_height_probe() -> impl IntoElement {
    div().absolute().top_0().left_0().size_full().child(
        canvas(
            |bounds, window, cx| {
                let top = f64::from(window.bounds().top().as_f32());
                let visible_bottom = window
                    .display(cx)
                    .map(|display| f64::from(display.visible_bounds().bottom().as_f32()))
                    .unwrap_or(f64::MAX);
                let wanted = geometry::fitted_height(f64::from(bounds.size.height.as_f32()), top, visible_bottom, 8.0);
                let current = f64::from(window.viewport_size().height.as_f32());
                if geometry::needs_resize(current, wanted) {
                    let wanted = px(wanted as f32);
                    let id = window.window_handle().window_id();
                    PENDING_FITS.with(|fits| fits.borrow_mut().insert(id, wanted));
                    // Layout is under way; resize once it is done.
                    let fit = move |window: &mut Window, cx: &mut App| {
                        if let Some(height) = take_pending_fit(id) {
                            fit_window_height(window, height, cx);
                        }
                    };
                    // GPUI's test windows have no next frame.
                    #[cfg(feature = "test-support")]
                    if crate::fake::is_installed() {
                        window.defer(cx, fit);
                        return;
                    }
                    window.on_next_frame(fit);
                }
            },
            |_, _, _, _| {},
        )
        .size_full(),
    )
}

/// Why the popup did not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The menu bar has not placed the item yet.
    NotPlaced,
    /// GPUI refused to open the window.
    Gpui(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::NotPlaced => write!(f, "the status item is not in the menu bar yet"),
            OpenError::Gpui(e) => write!(f, "could not open the popup window: {e}"),
        }
    }
}

impl std::error::Error for OpenError {}
