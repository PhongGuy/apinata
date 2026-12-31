//! Boxes that hold their text back until Enter or until they are left, such as a title or a
//! secret: the one way to watch such a box, so all of them send and wait by the same rule.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{Context, Entity, Subscription, Window};

/// Watches `input` and calls `commit` when its text is to go out: on Enter, and when the box is
/// left. The blur a close or discard prompt causes commits nothing, so a Cancel finds the text as
/// it was. The view redraws after each of these and after each keystroke.
pub(crate) fn watch<V: 'static>(
    input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<V>,
    commit: impl Fn(&mut V, &Entity<InputState>, &mut Window, &mut Context<V>) + 'static,
) -> Subscription {
    cx.subscribe_in(
        input,
        window,
        move |view, input, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Change => {}
                InputEvent::Blur if crate::closing::asking(window, cx) => {}
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    commit(view, input, window, cx);
                }
                _ => return,
            }
            cx.notify();
        },
    )
}
