//! Focus repair for right-click menus built on the kit's `PopupMenu`.
//!
//! The kit's `PopupMenu::dismiss` loses its focus restore when the Escape key-up lands before
//! effects flush, leaving focus on the closed menu and the app's keys dead.

use std::rc::Rc;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::*;
use gpui_kit::{App, DismissEvent, FocusHandle, Focusable, Subscription, Window};

use crate::palette::OpenCommandPalette;

/// What held focus when a right-press began, read in a capture-phase handler before the
/// press moves focus.
pub fn held(window: &Window, cx: &App) -> Option<FocusHandle> {
    window.focused(cx)
}

/// What held focus before a menu opened, as seen once it closes.
#[derive(Debug, Clone, PartialEq)]
pub enum Before {
    /// Nothing held focus.
    Nothing,
    /// Something held focus and is gone by now.
    Gone,
    /// This handle held focus and is still there.
    Held(FocusHandle),
}

impl From<Option<FocusHandle>> for Before {
    fn from(held: Option<FocusHandle>) -> Self {
        held.map_or(Before::Nothing, Before::Held)
    }
}

/// Keeps the keys alive after any menu whose opener left the window while it was open. The kit
/// then leaves nothing focused, which the focus repair takes for focus dropped on purpose; the
/// closed menu's own handle makes it a loss, which is repaired.
pub fn install(cx: &mut App) {
    cx.observe_new(|menu: &mut PopupMenu, window, cx| {
        let Some(window) = window else { return };
        let closed = menu.focus_handle(cx);
        // A dropdown drops its menu as it closes, before a subscription made here would run.
        cx.on_release_in(window, move |_, window, cx| {
            window.defer(cx, move |window, cx| {
                if window.focused(cx).is_none() {
                    closed.focus(window, cx);
                }
            });
        })
        .detach();
    })
    .detach();
}

/// Settles focus once `menu` closes. `previous` yields what held focus before the menu opened
/// and `fallback` focuses a drawn element; both run after the dismissal has settled. A dialog
/// opened by a menu item keeps focus.
pub fn watch(
    menu: &mut Context<PopupMenu>,
    window: &mut Window,
    previous: impl FnOnce(&mut App) -> Before + 'static,
    fallback: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let mut slots = Some((previous, fallback));
    menu.subscribe_in(
        &menu.entity(),
        window,
        move |menu, _, _: &DismissEvent, window, cx| {
            let Some((previous, fallback)) = slots.take() else {
                return;
            };
            let menu_focus = menu.focus_handle(cx);
            window.defer(cx, move |window, cx| {
                settle(&menu_focus, previous(cx), window, cx, fallback)
            });
        },
    )
    .detach();
}

/// `watch` for a menu that is still a plain `PopupMenu` value, as a tree's builder sees it: the
/// entity does not exist yet, so the menu is picked up by its focus handle once it is created.
pub fn watch_built(
    menu: &PopupMenu,
    cx: &mut App,
    previous: impl FnOnce(&mut App) -> Before + 'static,
    fallback: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let mine = menu.focus_handle(cx);
    let slots = std::rc::Rc::new(std::cell::RefCell::new(Some((previous, fallback))));
    let watcher = std::rc::Rc::new(std::cell::RefCell::new(None::<Subscription>));
    let keep = Rc::clone(&watcher);
    *watcher.borrow_mut() = Some(cx.observe_new(
        move |created: &mut PopupMenu, window: Option<&mut Window>, cx: &mut Context<PopupMenu>| {
            if created.focus_handle(cx) != mine {
                return;
            }
            // One menu per watcher: stop observing creations now.
            keep.borrow_mut().take();
            let (Some(window), Some((previous, fallback))) = (window, slots.borrow_mut().take())
            else {
                return;
            };
            watch(cx, window, previous, fallback);
        },
    ));
}

// Whether `handle` was drawn in the last frame where the app's keys work.
fn is_drawn(handle: &FocusHandle, window: &Window, cx: &App) -> bool {
    window.is_action_available_in(&OpenCommandPalette, handle, cx)
}

/// Settles focus after the menu holding `menu` closed: back to `previous` when focus is still
/// on the closed menu, or to `fallback` when what held focus is gone or focus sits outside the
/// app's keys. Focus a menu item moved elsewhere stays.
pub fn settle(
    menu: &FocusHandle,
    previous: Before,
    window: &mut Window,
    cx: &mut App,
    fallback: impl FnOnce(&mut Window, &mut App),
) {
    use gpui_kit::component::WindowExt as _;
    if window.has_active_dialog(cx) {
        return;
    }
    // A box can go away once the press sent its text. Its handle is then as good as gone, unless
    // a menu item has moved focus on.
    let previous = match previous {
        Before::Held(held) if !is_drawn(&held, window, cx) => {
            match window.focused(cx).as_ref() == Some(&held) {
                true => Before::Gone,
                false => Before::Nothing,
            }
        }
        previous => previous,
    };
    // Focus still on the closed menu is settled by identity: the action check below would
    // read the stale frame and call it live.
    if window.focused(cx).as_ref() == Some(menu) {
        match previous {
            Before::Held(handle) => handle.focus(window, cx),
            Before::Nothing | Before::Gone => fallback(window, cx),
        }
        return;
    }
    // What held focus is gone, and the kit's own restore may have put focus back on its stale
    // handle, which the action check below would also call live. Focus a menu item moved
    // elsewhere stays.
    if previous == Before::Gone || !window.is_action_available(&OpenCommandPalette, cx) {
        fallback(window, cx);
    }
}
