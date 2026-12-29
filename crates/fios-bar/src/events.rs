//! Following an entity without holding another one.
//!
//! GPUI aborts the app when an entity is read or updated while it is already
//! being updated. `Context::observe` and `Context::subscribe` run their
//! callback inside an update of the observer, so a callback that reaches the
//! observer again (through a global, a few calls down) aborts. That was the
//! 1.1.0 crash when the panel opened.
//!
//! These run the callback once the current update has finished, with nothing
//! held: it may read and update any entity. Clippy refuses the `Context`
//! forms (`clippy.toml`).

use gpui::{App, Context, Entity, EventEmitter, Subscription};

/// Calls `f` after each change (`cx.notify()`) of `entity`.
pub fn on_change<T: 'static>(
    cx: &mut App,
    entity: &Entity<T>,
    f: impl FnMut(Entity<T>, &mut App) + 'static,
) -> Subscription {
    cx.observe(entity, f)
}

/// Calls `f` after `entity` emits an event.
pub fn on_event<T, E>(
    cx: &mut App,
    entity: &Entity<T>,
    f: impl FnMut(Entity<T>, &E, &mut App) + 'static,
) -> Subscription
where
    T: EventEmitter<E> + 'static,
    E: 'static,
{
    cx.subscribe(entity, f)
}

/// Draws the view `cx` belongs to again after each change of `entity`.
pub fn redraw_on_change<V: 'static, T: 'static>(cx: &mut Context<'_, V>, entity: &Entity<T>) -> Subscription {
    let view = cx.entity_id();
    on_change(cx, entity, move |_, cx| cx.notify(view))
}
