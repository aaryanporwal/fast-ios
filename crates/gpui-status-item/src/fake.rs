//! A status item with no menu bar behind it, for tests of apps that use
//! [`crate::StatusItem`] (feature `test-support`).
//!
//! Call [`install`] at the start of a test: from then on every
//! `StatusItem::new` on that thread makes a fake one, on any platform, so
//! the app's own startup code runs as it does on a Mac.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::geometry::{Anchor, Rect};
use crate::{Error, Label};

thread_local! {
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

/// Makes every later `StatusItem::new` on this thread a fake one.
pub fn install() {
    INSTALLED.with(|i| i.set(true));
}

pub(crate) fn is_installed() -> bool {
    INSTALLED.with(Cell::get)
}

/// GPUI's test platform has one display, with this id and size.
const DISPLAY_ID: u32 = 1;
const DISPLAY: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
const VISIBLE: Rect = Rect::new(0.0, 24.0, 1920.0, 1056.0);
const ITEM: Rect = Rect::new(1500.0, 0.0, 40.0, 24.0);

pub(crate) struct StatusItem {
    on_click: Rc<dyn Fn()>,
    hint: Cell<bool>,
    label: RefCell<Label>,
}

impl StatusItem {
    pub(crate) fn new(on_click: Box<dyn Fn()>) -> Result<Self, Error> {
        Ok(Self { on_click: on_click.into(), hint: Cell::new(false), label: RefCell::default() })
    }

    pub(crate) fn set_label(&self, label: &Label) {
        *self.label.borrow_mut() = label.clone();
    }

    pub(crate) fn label(&self) -> Label {
        self.label.borrow().clone()
    }

    pub(crate) fn show_hint(&self) {
        self.hint.set(true);
    }

    pub(crate) fn hide_hint(&self) {
        self.hint.set(false);
    }

    pub(crate) fn hint_is_shown(&self) -> bool {
        self.hint.get()
    }

    pub(crate) fn anchor(&self) -> Option<Anchor> {
        Some(Anchor { display_id: DISPLAY_ID, display: DISPLAY, visible: VISIBLE, item: ITEM, notch: None })
    }

    pub(crate) fn rect_in_global_top_left(&self) -> Option<Rect> {
        Some(ITEM)
    }

    pub(crate) fn clicker(&self) -> Box<dyn Fn()> {
        let on_click = self.on_click.clone();
        Box::new(move || on_click())
    }
}
