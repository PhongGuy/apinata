//! A menu opened while a box holds text: Discard changes can be picked on the tab's, and focus
//! lands somewhere live when any menu closes, even when the box is gone.

use crate::discard_drops_typing::{leaks, type_keys};
use crate::held_boxes::holding;
use crate::support;
use crate::typing_shown::{SECRET, oauth};

use apinata_app::keymap::SaveActive;
use apinata_app::palette::OpenCommandPalette;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::input::InputState;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, ElementId, Entity, Focusable as _, TestAppContext};
use support::*;

/// `oauth` with the secret in its file replaced in the box, key by key, and not sent.
fn typed(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Started,
    std::sync::Arc<apinata_core::MemoryStore>,
    Entity<InputState>,
) {
    let open = oauth(cx);
    let (s, input) = (&open.1, &open.3);
    cx.update_window(s.win, |_, w, cx| {
        w.activate_window();
        input.update(cx, |i, cx| i.set_value("", w, cx));
    })
    .unwrap();
    type_keys(cx, s, input, SECRET);
    open
}

/// A right press and release as the platform sends them, a frame after each.
fn right_click(cx: &mut TestAppContext, s: &Started, id: impl Into<ElementId>) {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};
    let id = id.into();
    let at = cx
        .update_window(s.win, |_, w, _| w.find(id).bounds().center())
        .unwrap();
    let down = MouseDownEvent {
        button: MouseButton::Right,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    };
    let up = MouseUpEvent {
        button: MouseButton::Right,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
    };
    for event in [down.to_platform_input(), up.to_platform_input()] {
        cx.update_window(s.win, |_, w, cx| {
            w.dispatch_event(event, cx);
        })
        .unwrap();
        frame(cx, s.win);
    }
}

/// A key pressed and released before anything else runs, as a quick press arrives.
fn tap(cx: &mut TestAppContext, s: &Started, keys: &str) {
    use gpui_kit::{KeyUpEvent, Keystroke, PlatformInput};
    let stroke = Keystroke::parse_with_os(keys, apinata_app::shortcuts::HOST_OS).unwrap();
    cx.update_window(s.win, |_, w, cx| {
        w.dispatch_keystroke(stroke.clone(), cx);
        w.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke: stroke }), cx);
    })
    .unwrap();
    frame(cx, s.win);
    frame(cx, s.win);
}

/// The element with the focus is drawn, so keys have a way through the window.
fn live(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| {
        let focused = w.focused(cx);
        focused.is_some_and(|f| w.is_action_available_in(&OpenCommandPalette, &f, cx))
    })
    .unwrap()
}

fn palette_opens(cx: &mut TestAppContext, s: &Started) -> bool {
    tap(cx, s, &key("shift-p"));
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

#[gpui_kit::test]
fn escape_after_a_right_click_leaves_the_keys_working(cx: &mut TestAppContext) {
    let (_col, s, _store, input) = typed(cx);
    right_click(cx, &s, ("tab", 0usize));
    assert!(present(cx, s.win, "popup-menu"));
    tap(cx, &s, "escape");
    let back = cx
        .update_window(s.win, |_, w, cx| {
            input.read(cx).focus_handle(cx).is_focused(w)
        })
        .unwrap();
    assert!(!back, "the box is gone, so it holds no focus");
    assert!(palette_opens(cx, &s), "the keys work");
}

#[gpui_kit::test]
fn a_sidebar_rows_menu_leaves_the_keys_working_too(cx: &mut TestAppContext) {
    let (_col, s, _store, _input) = typed(cx);
    right_click(cx, &s, row("a.yml"));
    assert!(present(cx, s.win, "popup-menu"));
    tap(cx, &s, "escape");
    assert!(palette_opens(cx, &s), "the keys work");
}

#[gpui_kit::test]
fn the_buttons_menus_leave_the_keys_working_too(cx: &mut TestAppContext) {
    for button in ["app-menu", "tab-overflow"] {
        let (_col, s, _store, _input) = typed(cx);
        cx.update_window(s.win, |_, w, cx| w.click(button, cx))
            .unwrap();
        frame(cx, s.win);
        assert!(present(cx, s.win, "popup-menu"), "{button}");
        assert!(!holding(cx, &s), "{button}: the box is gone");
        tap(cx, &s, "escape");
        assert!(!present(cx, s.win, "popup-menu"), "{button}");
        assert!(palette_opens(cx, &s), "{button}: the keys work");
    }
}

#[gpui_kit::test]
fn a_click_beside_the_menu_leaves_the_keys_working_too(cx: &mut TestAppContext) {
    let (_col, s, _store, _input) = typed(cx);
    cx.update_window(s.win, |_, w, cx| w.click("app-menu", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(!holding(cx, &s), "the box is gone");
    cx.update_window(s.win, |_, w, cx| w.click("sidebar-drop-space", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "popup-menu"));
    assert!(palette_opens(cx, &s), "the keys work");
}

#[gpui_kit::test]
fn discard_picked_from_the_menu_drops_the_typed_secret(cx: &mut TestAppContext) {
    let (col, s, store, _input) = typed(cx);
    right_click(cx, &s, ("tab", 0usize));
    click_menu(cx, s.win, "Discard changes");
    assert!(confirm_open(cx), "the item can be picked");
    answer_confirm(cx, "confirm-discard");
    settle(cx);
    assert!(ws_snap(cx, &s.ws, &s.root).unsaved_targets().is_empty());
    cx.dispatch_action(s.win, SaveActive);
    settle(cx);
    assert_eq!(leaks(col.path(), &store, SECRET), Vec::<String>::new());
}

#[gpui_kit::test]
fn cancel_after_discard_from_the_menu_keeps_the_secret_for_a_save(cx: &mut TestAppContext) {
    let (col, s, store, _input) = typed(cx);
    right_click(cx, &s, ("tab", 0usize));
    click_menu(cx, s.win, "Discard changes");
    answer_confirm(cx, "confirm-cancel");
    frame(cx, s.win);
    assert_eq!(leaks(col.path(), &store, SECRET), Vec::<String>::new());
    cx.simulate_keystrokes(s.win, &key("s"));
    settle(cx);
    let env = std::fs::read_to_string(s.root.join(".env")).unwrap_or_default();
    assert!(env.contains(SECRET), "Save does not store it");
    assert!(ws_snap(cx, &s.ws, &s.root).unsaved_targets().is_empty());
}

#[gpui_kit::test]
fn every_way_to_close_a_right_click_menu_leaves_the_keys_working(cx: &mut TestAppContext) {
    // Each menu with a row that moves no focus and the keys that reach it.
    let menus: [(ElementId, &str, &[&str]); 2] = [
        (("tab", 0usize).into(), "Pin tab", &["up"]),
        (row("a.yml").into(), "Copy", &["down", "down"]),
    ];
    let mut dead = Vec::new();
    for (at, item, keys) in menus {
        for way in ["quick escape", "slow escape", "beside", "click", "enter"] {
            let (_col, s, _store, _input) = typed(cx);
            right_click(cx, &s, at.clone());
            assert!(present(cx, s.win, "popup-menu"), "{at} {way}");
            assert!(!holding(cx, &s), "{at} {way}: the box is gone");
            match way {
                "quick escape" => tap(cx, &s, "escape"),
                "slow escape" => cx.simulate_keystrokes(s.win, "escape"),
                "beside" => cx
                    .update_window(s.win, |_, w, cx| w.click("sidebar-drop-space", cx))
                    .unwrap(),
                "click" => click_menu(cx, s.win, item),
                _ => {
                    for key in keys {
                        cx.simulate_keystrokes(s.win, key);
                        frame(cx, s.win);
                    }
                    tap(cx, &s, "enter");
                }
            }
            frame(cx, s.win);
            assert!(!present(cx, s.win, "popup-menu"), "{at} {way}: still open");
            if !live(cx, &s) || !palette_opens(cx, &s) {
                dead.push(format!("{at} {way}"));
            }
        }
    }
    assert!(dead.is_empty(), "no keys after {dead:?}");
}
