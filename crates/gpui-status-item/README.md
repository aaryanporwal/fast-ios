# gpui-status-item

A macOS menu bar status item for [GPUI](https://www.gpui.rs) apps, with a
popup window anchored under it.

GPUI draws windows but has no API for the menu bar's status items. This crate
adds one, and the behaviour menu bar apps expect around it:

- a template image (drawn in the menu bar's text colour) and an optional live
  text label in the menu bar font, with monospaced digits so a changing figure
  does not jitter;
- a click opens a borderless GPUI popup under the item, centred on it and kept
  inside the screen it is on, on any display, notched or not;
- clicking the item again closes the popup, as do Escape, a click in another
  app, and the popup losing focus;
- the item stays highlighted while the popup is open;
- the popup's window is dropped when it closes, so between opens the app holds
  nothing but the item;
- the popup can follow its content's height, keeping its top edge under the
  menu bar;
- a hint bubble (`StatusItem::show_hint`) hangs under the item with its arrow
  on it, to show someone where the item is, for example at the end of
  onboarding. It stays until `hide_hint`.

For tests, the `test-support` feature has `fake::install()`: status items
with no menu bar behind them, on any platform.

Off macOS every constructor returns `Error::Unsupported`, so an app can show
the same view in a normal window with one code path.

<details>
<summary><b>Usage</b>: a menu bar item with a popup</summary>

## Usage

```toml
[dependencies]
gpui-status-item = { version = "0.1", features = ["gpui"] }
```

```rust,ignore
use gpui::{App, AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, Window, div, px};
use gpui_status_item::{Label, PopupOptions, StatusItemPopup, TemplateImage, content_height_probe};

struct Menu;

impl Render for Menu {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
        // `relative()` and no fixed height: the probe measures this element
        // and resizes the window to it.
        div()
            .relative()
            .w(px(320.))
            .p_4()
            .rounded_lg()
            .bg(gpui::white())
            .child("Hello from the menu bar")
            .child(content_height_probe())
    }
}

fn start(cx: &mut App) {
    let popup = StatusItemPopup::new(cx, PopupOptions { width: 320.0, ..Default::default() }, |_, cx| cx.new(|_| Menu));
    match popup {
        Ok(popup) => {
            popup.read(cx).status_item().set_label(&Label {
                image: Some(TemplateImage::from_pngs(
                    [include_bytes!("icon.png").to_vec(), include_bytes!("icon@2x.png").to_vec()],
                    (18.0, 18.0),
                )),
                text: Some("42".into()),
                tooltip: Some("My app".into()),
            });
            // Keep `popup` alive for as long as the item should exist, for
            // example in a global.
        }
        Err(e) => {
            // Not macOS: open `Menu` in a normal window instead.
            let _ = e;
        }
    }
}
```

Subscribe to the popup entity for `PopupEvent::Opened` and `PopupEvent::Closed`
(for example to reset view state when it closes). Call `set_held_open(true)`
while a file dialog started from the popup is in front, so the popup does not
close when the dialog takes focus.

</details>

<details>
<summary><b>Layers</b>: which item needs which feature</summary>

## Layers

| Item | Feature | What it is |
| --- | --- | --- |
| `StatusItem` | none | The `NSStatusItem`: label, tooltip, click callback, highlight, `anchor()` (where it is), `is_visible()` (not under the notch, not covered), `render_label_png()` for documentation screenshots. No GPUI dependency. |
| `geometry` | none | Plain math for placing a popup under an `Anchor`. Tested on every platform. |
| `StatusItemPopup`, `content_height_probe`, `fit_window_height` | `gpui` | The GPUI popup window and its behaviour. |
| `login_item` | `login-item` | "Open at login" for the running app bundle through `SMAppService.mainApp`. |
| `window_number`, `invalidate_shadow`, `set_height_keeping_top` | none | Small AppKit helpers that take any window with a raw window handle. |

</details>

<details>
<summary><b>Notes</b>: the popup window, positioning, clicks and threads</summary>

## Notes

- The popup is a `WindowKind::PopUp` window (a non-activating panel at pop-up
  menu level) with a transparent background: draw your own rounded surface.
  The shadow is recomputed after the first frame so it follows the corners.
- Positions come from the item's screen: the popup opens on the display the
  item is on, with `WindowOptions::display_id`, in that display's coordinates.
  The popup's top is the bottom of the item's real frame, so it clears the
  taller menu bar of a notched display. `StatusItem::is_visible` reports an
  item hidden under the notch, so the app can open a window instead.
- A click on the item while the popup is open first takes focus from the popup
  (closing it) and then arrives as a click; the popup ignores a click within
  300 ms of closing, so that click does not open it again.
- AppKit objects live on the main thread. `StatusItem::new` returns
  `Error::NotMainThread` elsewhere; GPUI apps already run on the main thread.
- Without the `gpui` feature the crate needs no GPUI build, so it type-checks
  for `aarch64-apple-darwin` from any host.

</details>

## Licence

MIT OR Apache-2.0.

<details>
<summary><b>Usage</b>: point at the item</summary>

## Pointing at the item

A native bubble (`NSPopover`) under the item, its arrow on the button. Check
`is_visible()` first: an item under the camera notch or behind a menu bar
manager cannot be pointed at. The menu bar places a new item a moment after
launch, so a hint shown at launch may need to wait for `is_visible()`.

```rust
if item.is_visible() {
    item.show_hint("My app lives here", "Click the icon any time to open it.");
}
// Later, when the person has found it (for example when the popup opens):
item.hide_hint();
```

</details>
