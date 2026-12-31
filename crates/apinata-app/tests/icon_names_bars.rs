//! The app's own icon buttons show their names to the keyboard: the two bars, the rows of a table
//! and the menus of tab strips.

use crate::icon_names::{key_to, popup, step, stood};
use crate::support;

use apinata_app::focus_mode;
use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext, px, size};
use support::*;

/// The app in an active window, with a.yml open.
pub fn ready(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1280.), px(800.)));
    for _ in 0..3 {
        frame(cx, s.win);
    }
    (col, s)
}

#[gpui_kit::test]
fn a_status_bar_button_shows_its_name_above_it(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    assert_eq!(popup(cx, s.win, "toggle-console"), None);
    key_to(cx, s.win, "toggle-console");
    let tip = popup(cx, s.win, "toggle-console").expect("the name shows with the focus");
    let button = stood(cx, s.win, "toggle-console");
    assert!(tip.bottom() <= button.top(), "{tip:?} {button:?}");
    assert!(
        tip.left() < button.right() && tip.right() > button.left(),
        "{tip:?} {button:?}"
    );
    step(cx, s.win, "tab");
    assert_eq!(popup(cx, s.win, "toggle-console"), None, "one at a time");
    assert!(popup(cx, s.win, "toggle-layout").is_some());
}

#[gpui_kit::test]
fn a_name_that_does_not_fit_above_or_beside_stays_in_the_window(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    key_to(cx, s.win, "variables-button");
    let tip = popup(cx, s.win, "variables-button").expect("a title bar button's name");
    let button = stood(cx, s.win, "variables-button");
    assert!(tip.top() >= button.bottom(), "{tip:?} {button:?}");
    key_to(cx, s.win, "open-notices");
    let tip = popup(cx, s.win, "open-notices").expect("the last button's name");
    assert!(tip.right() < px(1280.) && tip.left() > px(0.), "{tip:?}");
}

#[gpui_kit::test]
fn the_popup_leaves_every_button_its_size(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let ids = ["variables-button", "toggle-sidebar", "toggle-layout"];
    let before = ids.map(|id| stood(cx, s.win, id));
    for (id, before) in ids.into_iter().zip(before) {
        key_to(cx, s.win, id);
        assert!(popup(cx, s.win, id).is_some(), "{id}");
        assert_eq!(stood(cx, s.win, id), before, "{id}");
    }
}

#[gpui_kit::test]
fn removing_a_row_takes_the_name_of_its_button_along(cx: &mut TestAppContext) {
    const REQ: &str = "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://x/a\"\n  headers:\n    - name: A\n      value: \"1\"\n    - name: B\n      value: \"2\"\n    - name: C\n      value: \"3\"\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", REQ)]);
    let s = started(cx, &col);
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, s.win);
    let ed = (s.shell)
        .read_with(cx, |v, cx| v.tab_area().read(cx).editor(tab).cloned())
        .expect("a request editor");
    ed.update(cx, |e, cx| {
        e.show(apinata_app::request_editor::Section::Headers, cx)
    });
    frame(cx, s.win);
    let row = ("kv-delete", 1usize);
    key_to(cx, s.win, row);
    assert!(popup(cx, s.win, row).is_some());
    step(cx, s.win, "enter");
    for _ in 0..3 {
        next_frame(cx, s.win);
    }
    assert!(!present(cx, s.win, ("kv-delete", 2usize)), "a row is gone");
    assert_eq!(popup(cx, s.win, row), None, "the focus went to a field");
    key_to(cx, s.win, row);
    assert!(
        popup(cx, s.win, row).is_some(),
        "the row that took its place"
    );
}

#[gpui_kit::test]
fn the_menus_of_tab_strips_that_overflow_show_their_name(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(640.), px(800.)));
    set_prefs(cx, |p| p.zoom = 1.5);
    for _ in 0..4 {
        frame(cx, s.win);
    }
    for id in ["tab-overflow", "section-overflow"] {
        key_to(cx, s.win, id);
        assert!(popup(cx, s.win, id).is_some(), "{id}");
    }
}

#[gpui_kit::test]
fn a_screen_reader_hears_the_name_from_the_button_alone(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    key_to(cx, s.win, "toggle-console");
    // Every node that carries the name, as announced.
    let heard = |cx: &mut TestAppContext| {
        let json = cx
            .update_window(s.win, |_, w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
                w.debug_a11y_tree_json()
            })
            .unwrap()
            .expect("a tree was sent");
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let name = apinata_app::commands::label("view.toggle_console");
        (tree["nodes"].as_object().unwrap().values())
            .filter(|n| n["aria"]["label"] == name)
            .map(|n| n["aria"].clone())
            .collect::<Vec<_>>()
    };
    assert!(popup(cx, s.win, "toggle-console").is_some());
    let with = heard(cx);
    assert_eq!(with.len(), 1, "{with:?}");
    cx.update(|cx| focus_mode::set(focus_mode::Modality::Pointer, cx));
    next_frame(cx, s.win);
    assert_eq!(popup(cx, s.win, "toggle-console"), None);
    assert_eq!(heard(cx), with);
}
