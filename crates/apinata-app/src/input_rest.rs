//! A single-line input at rest shows the start of its value, like a browser's text field. One
//! that a dialog covers isn't at rest: its caret stays until the focus lands somewhere else.

use std::cell::Cell;
use std::collections::HashMap;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, Focusable as _, WeakEntity, Window, WindowId};

use crate::ui;

/// Marks that the blur reset is installed, so a second start does not add another.
struct Installed;

impl gpui_kit::Global for Installed {}

/// The inputs a dialog took the focus from, by window.
#[derive(Default)]
struct Covered(HashMap<WindowId, Vec<WeakEntity<InputState>>>);

impl gpui_kit::Global for Covered {}

/// Makes every input created from now on put its caret at the start when it loses focus, except
/// to a dialog, which gives the focus back. The kit keeps the scroll that followed the caret, so
/// a long value would show only its tail.
pub fn install(cx: &mut App) {
    if cx.has_global::<Installed>() {
        return;
    }
    cx.set_global(Installed);
    cx.observe_new(
        |_: &mut InputState, window: Option<&mut Window>, cx: &mut Context<InputState>| {
            let Some(window) = window else {
                return;
            };
            // A dialog opened since the input took the focus lies over it; an older one holds it.
            let opens = Cell::new(ui::dialog_opens(window, cx));
            cx.subscribe_in(
                &cx.entity(),
                window,
                move |input, entity, event, window, cx| match event {
                    InputEvent::Focus => opens.set(ui::dialog_opens(window, cx)),
                    InputEvent::Blur if window.is_window_active() => {
                        let newer = ui::dialog_opens(window, cx) != opens.get();
                        if newer && window.has_active_dialog(cx) {
                            cover(entity, window, cx);
                        } else {
                            rest(input, cx);
                        }
                    }
                    _ => {}
                },
            )
            .detach();
        },
    )
    .detach();
}

fn cover(input: &Entity<InputState>, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let list = cx.default_global::<Covered>().0.entry(id).or_default();
    let input = input.downgrade();
    list.retain(|i| *i != input && i.is_upgradable());
    list.push(input);
}

/// Puts the inputs a dialog covered in `window` at rest, except the one that has the focus
/// again. Call once focus is back outside the dialogs; while one is open it does nothing.
pub fn settle(window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) || !cx.has_global::<Covered>() {
        return;
    }
    let id = window.window_handle().window_id();
    let covered = cx.global_mut::<Covered>().0.remove(&id);
    for input in covered.into_iter().flatten() {
        // An input whose tab closed meanwhile is gone.
        let _ = input.update(cx, |input, cx| {
            if !input.focus_handle(cx).is_focused(window) {
                rest(input, cx);
            }
        });
    }
}

// The kit scrolls to the caret only when the selection changes, so moving the caret to the
// start brings the start into view and Tab back shows it. A selection is kept for copying, and
// a blur from switching windows keeps the view the user left.
fn rest(input: &mut InputState, cx: &mut Context<InputState>) {
    if input.selected_range().is_empty() {
        input.set_selected_range(0..0, cx);
    }
}
