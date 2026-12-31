//! The icon buttons of the request bar, the response and the dialogs show their names to the
//! keyboard.

use crate::icon_names::{key_to, popup, step, stood};
use crate::icon_names_bars::ready;
use crate::icon_names_escape::answered;
use crate::support;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use support::*;

#[gpui_kit::test]
fn a_dialogs_close_button_shows_its_name(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    cx.update_window(s.win, |_, w, cx| {
        apinata_app::cookie_jar::open_cookie_jar(w, cx)
    })
    .unwrap();
    frame(cx, s.win);
    let size = stood(cx, s.win, "close").size;
    key_to(cx, s.win, "close");
    assert!(popup(cx, s.win, "close").is_some());
    assert_eq!(stood(cx, s.win, "close").size, size);
    step(cx, s.win, "escape");
    assert_eq!(popup(cx, s.win, "close"), None);
    let open = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    };
    assert!(open(cx), "the first Escape only hides the name");
    step(cx, s.win, "escape");
    frame(cx, s.win);
    assert!(!open(cx));
}

#[gpui_kit::test]
fn the_editor_and_the_response_show_names(cx: &mut TestAppContext) {
    let (_server, _col, s) = answered(cx);
    for id in [
        "generate-code-button",
        "response-export-har",
        "body-edit-button",
    ] {
        key_to(cx, s.win, id);
        assert!(popup(cx, s.win, id).is_some(), "{id}");
    }
}

#[gpui_kit::test]
fn a_toggle_keeps_its_size_with_its_name_showing(cx: &mut TestAppContext) {
    const CASE: &str = "body-find-case-button";
    let (_server, _col, s) = answered(cx);
    key_to(cx, s.win, "body-edit-button");
    step(cx, s.win, &key("f"));
    for on in [false, true] {
        if on {
            platform_click(cx, s.win, CASE);
        }
        frame(cx, s.win);
        let checked = cx
            .update_window(s.win, |_, w, _| w.find(CASE).checked())
            .unwrap();
        assert_eq!(checked, Some(on));
        let before = stood(cx, s.win, CASE).size;
        key_to(cx, s.win, CASE);
        assert!(popup(cx, s.win, CASE).is_some(), "on: {on}");
        assert_eq!(stood(cx, s.win, CASE).size, before, "on: {on}");
    }
}
