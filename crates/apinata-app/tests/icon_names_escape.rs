//! Escape hides the name of a focused icon button before it does anything else, and held on it
//! does nothing more.

use crate::escape_from_sidebar::http_running;
use crate::icon_names::{key_to, popup, step};
use crate::icon_names_bars::ready;
use crate::notices_dialog::{key_down, key_up};
use crate::support;

use apinata_app::ui;
use apinata_core::Outcome;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, TestAppContext, TestSupportExt as _, VisualTestContext, div, px, size,
};
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

/// The app in an active window, with an answer to a.yml on screen.
pub fn answered(cx: &mut TestAppContext) -> (wiremock::MockServer, tempfile::TempDir, Started) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_string("hi"));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1600.), px(900.)));
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("send-button", cx))
        .unwrap();
    wait_real(cx, |cx| present(cx, s.win, "body-edit-button"));
    for _ in 0..3 {
        frame(cx, s.win);
    }
    (server, col, s)
}

fn dialog_open(cx: &mut TestAppContext, win: AnyWindowHandle) -> bool {
    cx.update_window(win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

// Generate code for the open request, with the focus on its Copy button.
fn on_copy(cx: &mut TestAppContext, s: &Started) {
    press_in_shell(cx, s, &key("shift-p"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input("generate code", cx))
        .unwrap();
    frame(cx, s.win);
    step(cx, s.win, "enter");
    frame(cx, s.win);
    assert!(dialog_open(cx, s.win));
    key_to(cx, s.win, "generate-code-copy");
    assert!(popup(cx, s.win, "generate-code-copy").is_some());
}

#[gpui_kit::test]
fn escape_hides_the_name_before_it_cancels_a_request(cx: &mut TestAppContext) {
    let (_server, _col, s, ed) = http_running(cx);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, s.win);
    let sending =
        |cx: &mut TestAppContext| ed.read_with(cx, |e, cx| e.send_model().read(cx).is_sending());
    key_to(cx, s.win, "toggle-console");
    assert!(popup(cx, s.win, "toggle-console").is_some());
    step(cx, s.win, "escape");
    assert_eq!(popup(cx, s.win, "toggle-console"), None, "Escape hides it");
    assert!(ring_on(cx, s.win, "toggle-console"), "the focus stays");
    assert!(sending(cx), "the request runs on");
    step(cx, s.win, "escape");
    let model = ed.read_with(cx, |e, _| e.send_model().clone());
    assert_eq!(finished(cx, &model).outcome, Outcome::Cancelled);
}

#[gpui_kit::test]
fn in_a_dialog_the_first_escape_hides_and_the_second_closes(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    on_copy(cx, &s);
    step(cx, s.win, "escape");
    assert_eq!(popup(cx, s.win, "generate-code-copy"), None);
    assert!(dialog_open(cx, s.win), "the first press only hides");
    step(cx, s.win, "escape");
    frame(cx, s.win);
    assert!(!dialog_open(cx, s.win), "the second closes");
}

// X11 reports a repeat as one more fresh press, so both reports are tried.
#[gpui_kit::test]
fn an_escape_held_on_never_closes_the_dialog(cx: &mut TestAppContext) {
    for reported in [true, false] {
        let (_col, s) = ready(cx);
        on_copy(cx, &s);
        key_down(cx, s.win, "escape", false);
        for _ in 0..3 {
            key_down(cx, s.win, "escape", reported);
        }
        assert_eq!(popup(cx, s.win, "generate-code-copy"), None);
        assert!(
            dialog_open(cx, s.win),
            "repeats reported as held: {reported}"
        );
        key_up(cx, s.win, "escape");
        key_down(cx, s.win, "escape", false);
        key_up(cx, s.win, "escape");
        assert!(!dialog_open(cx, s.win), "a fresh press closes");
    }
}

// A modifier tapped meanwhile is on one repeat only. That one is no Escape, and the bare ones
// after it are still the rest of the press that hid the name.
#[gpui_kit::test]
fn super_tapped_on_a_held_escape_never_closes_the_dialog(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    on_copy(cx, &s);
    let presses = ["escape", "escape", "super-escape", "escape"];
    for (ix, press) in presses.into_iter().enumerate() {
        key_down(cx, s.win, press, false);
        assert!(dialog_open(cx, s.win), "after press {ix}, {press}");
    }
    assert_eq!(popup(cx, s.win, "generate-code-copy"), None);
    key_up(cx, s.win, "escape");
    key_down(cx, s.win, "escape", false);
    assert!(!dialog_open(cx, s.win), "a fresh press closes");
}

// With no popup up, Escape does at once what it always did.
#[gpui_kit::test]
fn without_a_name_showing_one_escape_closes(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    on_copy(cx, &s);
    cx.update(|cx| apinata_app::focus_mode::set(apinata_app::focus_mode::Modality::Pointer, cx));
    next_frame(cx, s.win);
    assert_eq!(popup(cx, s.win, "generate-code-copy"), None);
    step(cx, s.win, "escape");
    frame(cx, s.win);
    assert!(!dialog_open(cx, s.win));
}

#[gpui_kit::test]
fn escape_on_a_find_button_hides_its_name_before_the_bar(cx: &mut TestAppContext) {
    let (_server, _col, s) = answered(cx);
    key_to(cx, s.win, "body-edit-button");
    step(cx, s.win, &key("f"));
    assert!(present(cx, s.win, "body-find"));
    key_to(cx, s.win, "body-find-close-button");
    assert!(popup(cx, s.win, "body-find-close-button").is_some());
    step(cx, s.win, "escape");
    assert_eq!(popup(cx, s.win, "body-find-close-button"), None);
    assert!(present(cx, s.win, "body-find"), "the bar stays");
    step(cx, s.win, "escape");
    assert!(!present(cx, s.win, "body-find"));
}

// The release is lost while nothing holds focus. From the next press on Escape is as it always
// was, so held on it closes one dialog after the other.
#[gpui_kit::test]
fn a_release_nothing_saw_leaves_later_escapes_alone(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    key_to(cx, s.win, "toggle-console");
    key_down(cx, s.win, "escape", false);
    assert_eq!(popup(cx, s.win, "toggle-console"), None);
    cx.update_window(s.win, |_, w, cx| w.blur(cx)).unwrap();
    frame(cx, s.win);
    for id in ["under", "over"] {
        cx.update_window(s.win, |_, w, cx| {
            ui::open_dialog(w, cx, move |dialog, _, _| {
                dialog
                    .title(id)
                    .child(div().id(id).test_support().child(id))
            });
        })
        .unwrap();
        frame(cx, s.win);
        frame(cx, s.win);
    }
    cx.executor().advance_clock(Duration::from_millis(1200));
    frame(cx, s.win);
    key_down(cx, s.win, "escape", false);
    assert!(!present(cx, s.win, "over"), "the next press closes");
    assert!(present(cx, s.win, "under"));
    key_down(cx, s.win, "escape", false);
    assert!(!present(cx, s.win, "under"), "and so does the one after");
}
