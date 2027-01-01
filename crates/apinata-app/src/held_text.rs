//! Boxes that hold their text back until Enter or until they are left, such as a title or a
//! secret: the one way to watch such a box, so all of them send and wait by the same rule.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{App, Context, Entity, Subscription, Window};

/// Has the open tabs tell again which of them hold text. Deferred by its callers, since it reads
/// every open editor.
pub(crate) fn publish(cx: &mut App) {
    for area in crate::closing::tab_areas(cx) {
        area.update(cx, |a, cx| a.publish_typing(cx));
    }
}

/// Whether the text typed in a box of this view has to stay there, because its folder takes no
/// edits now; the person hears of it as for any edit refused so.
pub(crate) fn refused<V: 'static>(cx: &mut Context<V>) -> bool {
    let view = cx.entity_id();
    crate::closing::tab_areas(cx)
        .into_iter()
        .any(|area| area.update(cx, |a, cx| a.refuses_typing(view, cx)))
}

// Keeps the tab of this view open: a preview tab would be replaced by the next one, and the text
// typed in it would be gone.
fn keep_tab<V: 'static>(cx: &mut Context<V>) {
    let view = cx.entity_id();
    for area in crate::closing::tab_areas(cx) {
        area.update(cx, |a, cx| a.keep_typing_tab(view, cx));
    }
}

/// Watches `input` and calls `commit` when its text is to go out: on Enter, and when the box is
/// left. The blur a close or discard prompt causes commits nothing, so a Cancel finds the text as
/// it was. While `held` says the view has text to send and its folder takes no edits, the text
/// stays too. A preview tab is kept as soon as its box has text to send, one still being composed
/// included. The view redraws after each of these and after each keystroke.
pub(crate) fn watch<V: 'static>(
    input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<V>,
    held: impl Fn(&V, &App) -> bool + 'static,
    commit: impl Fn(&mut V, &Entity<InputState>, &mut Window, &mut Context<V>) + 'static,
) -> Subscription {
    let held = Rc::new(held);
    let holds = Rc::clone(&held);
    // Enter tells of a change as well. A publish then could find the box empty and its edit not
    // sent yet, so one starts only behind the commit and what the views in between pass on.
    let committing = Rc::new(Cell::new(false));
    // An input method's composition is in the box's text but tells of no change until it ends, and
    // of none when it is cancelled. Outside one the box redraws for its caret alone.
    let (sending, composed) = (Rc::clone(&committing), Cell::new(false));
    let composing = cx.observe(input, move |view, input, cx| {
        let now = input.read(cx).is_composing();
        if (composed.replace(now) || now) && !sending.get() {
            if holds(view, cx) {
                keep_tab(cx);
            }
            cx.defer(publish);
        }
    });
    let typing = cx.subscribe_in(
        input,
        window,
        move |view, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Change if committing.get() => {}
                InputEvent::Change => {
                    if held(view, cx) {
                        keep_tab(cx);
                    }
                    cx.defer(publish);
                }
                InputEvent::Blur if crate::closing::asking(window, cx) => {}
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    if held(view, cx) && refused(cx) {
                        return;
                    }
                    committing.set(true);
                    commit(view, input, window, cx);
                    let committing = Rc::clone(&committing);
                    cx.defer(move |cx| {
                        committing.set(false);
                        cx.defer(publish);
                    });
                }
                _ => return,
            }
            cx.notify();
        },
    );
    Subscription::join(composing, typing)
}
