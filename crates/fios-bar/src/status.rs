//! The menu bar item and the panel under it (Swift: `StatusController`).
//!
//! The item is a [`StatusItemPopup`]: a click opens the panel as a GPUI
//! popup anchored under it, a second click or a click elsewhere closes it,
//! and the panel's window is dropped on close. When there is no item (Linux,
//! or the item is hidden behind the notch) the same panel opens in a normal
//! window instead.

use std::time::Duration;

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, Global, Subscription, WindowBounds, WindowHandle, WindowOptions,
    point, px, size,
};
use gpui_component::Root;
use gpui_status_item::{Label, PopupEvent, PopupOptions, StatusItemPopup};

use crate::app::Bar;
use crate::label::{self, LabelMode};
use crate::panel::PanelView;
use crate::{theme, tiger};

/// Prints a line for scripts (`fastiosbar <what>`), on stderr.
pub fn hook(line: impl std::fmt::Display) {
    eprintln!("fastiosbar {line}");
}

/// The item, the popup and the fallback window.
pub struct StatusController {
    popup: Option<Entity<StatusItemPopup<Root>>>,
    window: Option<WindowHandle<Root>>,
    last_label: Option<Label>,
    _subscriptions: Vec<Subscription>,
}

struct StatusGlobal(Entity<StatusController>);

impl Global for StatusGlobal {}

fn controller(cx: &App) -> Option<Entity<StatusController>> {
    cx.try_global::<StatusGlobal>().map(|g| g.0.clone())
}

/// What the item shows for `mode` now.
fn label_for(cx: &App, mode: LabelMode) -> Label {
    let bar = Bar::get(cx);
    let model = bar.model.read(cx);
    let content = label::content(model.running_light().len(), model.savings.as_ref(), model.using_now(), mode);
    Label { image: Some(tiger::menu_bar_image()), text: content.text, tooltip: Some(content.description) }
}

fn panel_root(in_window: bool) -> impl Fn(&mut gpui::Window, &mut App) -> Entity<Root> + 'static {
    move |window, cx| {
        let panel = cx.new(|cx| PanelView::new(in_window, window, cx));
        cx.new(|cx| Root::new(panel, window, cx))
    }
}

/// Adds the item and the debug hooks. Call once at startup.
pub fn init(cx: &mut App) {
    let bar = Bar::get(cx);
    let options = bar.options.clone();
    let popup_options = PopupOptions {
        keep_open: options.keep_open,
        // The menu material under the panel, as a SwiftUI MenuBarExtra
        // window has; the panel draws only a faint tint over it.
        blur_corner_radius: Some(f64::from(crate::panel::CORNER_RADIUS)),
        // `--appearance` pins the material too, so pinned text stays legible.
        dark_material: options.appearance.map(|a| a == crate::options::Appearance::Dark),
        ..PopupOptions::default()
    };
    let popup = match StatusItemPopup::new(cx, popup_options, panel_root(false)) {
        Ok(popup) => Some(popup),
        Err(e) => {
            tracing::info!("no menu bar item ({e}); the panel opens in a window");
            None
        }
    };
    let controller = cx.new(|cx: &mut Context<'_, StatusController>| {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&bar.model, |this, _, cx| this.update_label(cx)));
        subscriptions.push(cx.observe(&bar.prefs, |this, _, cx| this.update_label(cx)));
        if let Some(popup) = &popup {
            subscriptions.push(cx.subscribe(popup, |_, popup, event: &PopupEvent, cx| match event {
                PopupEvent::Opened => {
                    // This runs while the controller is being updated, so
                    // nothing here may read it: `hide_hint(cx)` would abort.
                    popup.read(cx).status_item().hide_hint();
                    panel_opening(cx);
                }
                PopupEvent::Closed => {
                    let bar = Bar::get(cx);
                    bar.model.update(cx, |m, cx| {
                        m.panel_closed();
                        cx.notify();
                    });
                }
            }));
        }
        let mut this = StatusController { popup, window: None, last_label: None, _subscriptions: subscriptions };
        this.update_label(cx);
        this
    });
    cx.set_global(StatusGlobal(controller.clone()));

    if options.open_menu {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            cx.update(open_menu);
            cx.background_executor().timer(Duration::from_millis(500)).await;
            cx.update(|cx| {
                if let Some(n) = panel_window_number(cx) {
                    hook(format!("panel-window {n}"));
                }
                if let Some(r) = status_rect(cx) {
                    hook(format!("status-rect {},{},{},{}", r.0, r.1, r.2, r.3));
                }
            });
        })
        .detach();
    }
    if options.show_window {
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            cx.update(show_window);
            cx.background_executor().timer(Duration::from_millis(500)).await;
            cx.update(|cx| {
                if let Some(n) = window_number(cx) {
                    hook(format!("window {n}"));
                }
                hook(format!("icon-visible {}", icon_is_visible(cx)));
            });
        })
        .detach();
    }
    if let Some(dir) = options.label_dir.clone() {
        cx.spawn(async move |cx| {
            // After the first readings, as the Swift app did.
            cx.background_executor().timer(Duration::from_secs(4)).await;
            cx.update(|cx| write_labels(cx, &dir));
        })
        .detach();
    }
}

impl StatusController {
    fn update_label(&mut self, cx: &mut Context<'_, Self>) {
        let mode = Bar::get(cx).prefs.read(cx).settings.menu_bar_shows;
        let label = label_for(cx, mode);
        if self.last_label.as_ref() == Some(&label) {
            return;
        }
        if let Some(popup) = &self.popup {
            popup.read(cx).status_item().set_label(&label);
        }
        self.last_label = Some(label);
    }
}

/// The panel is about to show: follow the system appearance and accent and
/// read Claude Code's state again, as the Swift app did on every open. Must
/// not read the controller: the popup's Opened event calls it mid-update.
fn panel_opening(cx: &mut App) {
    let bar = Bar::get(cx);
    if bar.options.appearance.is_none() {
        theme::apply(cx, cx.window_appearance(), Some(theme::Accent::read_system()));
    }
    bar.refresh_claude(cx);
}

/// Opens the panel under the item (`--open-menu`).
pub fn open_menu(cx: &mut App) {
    let Some(controller) = controller(cx) else { return };
    let popup = controller.read(cx).popup.clone();
    match popup {
        Some(popup) => {
            close_window(cx);
            let result = popup.update(cx, |p, cx| p.open(cx));
            if let Err(e) = result {
                tracing::warn!("{e}; showing the window instead");
                show_window(cx);
            }
        }
        None => show_window(cx),
    }
}

/// The item can be seen (on a display, not under the notch, not covered).
pub fn icon_is_visible(cx: &App) -> bool {
    controller(cx).and_then(|c| c.read(cx).popup.clone()).is_some_and(|p| p.read(cx).status_item().is_visible())
}

/// Opening fast-ios again (Finder, Spotlight, `open -a`): the panel under
/// the item when it can be seen, else the same panel in a window.
pub fn open_anywhere(cx: &mut App) {
    let visible = icon_is_visible(cx);
    let debug = std::env::var_os("FASTIOSBAR_DEBUG").is_some();
    if debug {
        let rect = status_rect(cx).map(|r| format!("{},{},{},{}", r.0, r.1, r.2, r.3)).unwrap_or("none".into());
        hook(format!("open-anywhere icon-visible={visible} rect={rect}"));
    }
    if visible {
        open_menu(cx)
    } else {
        show_window(cx)
    }
    if debug {
        if let Some(n) = panel_window_number(cx) {
            hook(format!("panel-window {n}"));
        }
        if let Some(n) = window_number(cx) {
            hook(format!("window {n}"));
        }
    }
}

/// The panel in a normal titled window, as when the icon is hidden.
pub fn show_window(cx: &mut App) {
    let Some(controller) = controller(cx) else { return };
    close_popup(cx);
    hide_hint(cx);
    panel_opening(cx);
    if let Some(handle) = controller.read(cx).window
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        cx.activate(true);
        return;
    }
    let width = px(360.);
    let bounds = match cx.primary_display() {
        Some(display) => Bounds::centered_at(display.bounds().center(), size(width, px(620.))),
        None => Bounds { origin: point(px(200.), px(200.)), size: size(width, px(620.)) },
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions { title: Some("fast-ios".into()), ..Default::default() }),
        is_resizable: false,
        focus: true,
        show: true,
        app_id: Some("dev.fast-ios.app".into()),
        ..WindowOptions::default()
    };
    match cx.open_window(options, panel_root(true)) {
        Ok(handle) => {
            cx.activate(true);
            controller.update(cx, |c, _| c.window = Some(handle));
        }
        Err(e) => tracing::error!("could not open the window: {e}"),
    }
}

/// Shows a bubble under the tiger that points at it, when the tiger can
/// be seen: the onboarding's last page uses it to show where fast-ios is.
/// Returns false when the tiger cannot be seen (yet: the menu bar places a
/// new item a moment after launch).
pub fn show_hint(cx: &mut App) -> bool {
    let Some(popup) = controller(cx).and_then(|c| c.read(cx).popup.clone()) else { return false };
    let item = popup.read(cx).status_item();
    if !item.is_visible() {
        return false;
    }
    item.show_hint("fast-ios lives here", "Click the tiger any time to see your simulators.");
    true
}

/// Closes the bubble of [`show_hint`], if it is open.
pub fn hide_hint(cx: &mut App) {
    let Some(popup) = controller(cx).and_then(|c| c.read(cx).popup.clone()) else { return };
    popup.read(cx).status_item().hide_hint();
}

/// Closes the popup if it is open.
pub fn close_popup(cx: &mut App) {
    let Some(popup) = controller(cx).and_then(|c| c.read(cx).popup.clone()) else { return };
    popup.update(cx, |p, cx| p.close(cx));
}

fn close_window(cx: &mut App) {
    let Some(controller) = controller(cx) else { return };
    if let Some(handle) = controller.update(cx, |c, _| c.window.take()) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

/// Keeps the popup open while a file dialog it started is in front.
pub fn hold_open(cx: &mut App, held: bool) {
    let Some(popup) = controller(cx).and_then(|c| c.read(cx).popup.clone()) else { return };
    popup.update(cx, |p, _| p.set_held_open(held));
}

fn panel_window_number(cx: &mut App) -> Option<isize> {
    let popup = controller(cx)?.read(cx).popup.clone()?;
    let handle = popup.read(cx).window()?;
    handle.update(cx, |_, window, _| gpui_status_item::window_number(window)).ok().flatten()
}

fn window_number(cx: &mut App) -> Option<isize> {
    let handle = controller(cx)?.read(cx).window?;
    handle.update(cx, |_, window, _| gpui_status_item::window_number(window)).ok().flatten()
}

fn status_rect(cx: &App) -> Option<(i64, i64, i64, i64)> {
    let popup = controller(cx)?.read(cx).popup.clone()?;
    let r = popup.read(cx).status_item().rect_in_global_top_left()?;
    Some((r.origin.x as i64, r.origin.y as i64, r.size.width as i64, r.size.height as i64))
}

/// `--label-snapshots`: the label in each mode on a light and a dark strip.
fn write_labels(cx: &App, dir: &std::path::Path) {
    let Some(popup) = controller(cx).and_then(|c| c.read(cx).popup.clone()) else {
        tracing::warn!("no menu bar item to draw the label with");
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        tracing::warn!("could not create {}: {e}", dir.display());
        return;
    }
    for mode in LabelMode::ALL {
        let label = label_for(cx, mode);
        for dark in [false, true] {
            let Some(png) = popup.read(cx).status_item().render_label_png(&label, dark) else { continue };
            let path = dir.join(format!("label-{}-{}.png", mode.key(), if dark { "dark" } else { "light" }));
            match std::fs::write(&path, png) {
                Ok(()) => hook(format!("label {}", path.display())),
                Err(e) => tracing::warn!("could not write {}: {e}", path.display()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;

    use super::*;
    use crate::options::LaunchOptions;
    use crate::source::fixture::{Fixture, FixtureSource};

    /// The popup's Opened event runs `panel_opening` while the controller is
    /// being updated. In 1.1.0 it read the controller there, which aborted
    /// the app every time the panel opened.
    #[gpui::test]
    fn panel_opening_works_while_the_controller_is_updated(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            let options = LaunchOptions { fixture: Some(Fixture::Sample), ..LaunchOptions::default() };
            let bar = Bar::for_tests(options, Arc::new(FixtureSource::new(Fixture::Sample)), cx);
            cx.set_global(bar);
            let controller = cx.new(|_| StatusController {
                popup: None,
                window: None,
                last_label: None,
                _subscriptions: Vec::new(),
            });
            cx.set_global(StatusGlobal(controller.clone()));
            controller.update(cx, |_, cx| panel_opening(cx));
        });
    }
}
