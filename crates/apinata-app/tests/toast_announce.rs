//! A toast's text is a live Status node inside the toast's Alert node, so a screen reader
//! speaks it as it appears; showing one moves no focus and draws the text where it always was.

use crate::support;

use std::cell::Cell;
use std::rc::Rc;

use apinata_app::ui::{self, PushToast as _, ToastKind};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Focusable as _, Pixels, TestAppContext,
    VisualTestContext, Window, px,
};
use support::*;

// A name that hides a direction change, as a file or a server may supply.
const HIDDEN: &str = "a\u{202E}b";

// The app with one request, drawn with a screen reader connected.
fn launched(cx: &mut TestAppContext) -> (Started, tempfile::TempDir) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://127.0.0.1:9/a")),
    ]);
    let s = started(cx, &col);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    frame(cx, s.win);
    (s, col)
}

fn show(cx: &mut TestAppContext, win: AnyWindowHandle, push: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(win, |_, w, cx| push(w, cx)).unwrap();
    frame(cx, win);
    frame(cx, win);
}

// The last tree sent to assistive technology.
pub(crate) fn tree(cx: &mut TestAppContext, win: AnyWindowHandle) -> serde_json::Value {
    let json = cx
        .update_window(win, |_, w, cx| {
            w.refresh();
            w.draw(cx).clear(cx);
            w.debug_a11y_tree_json()
        })
        .unwrap()
        .expect("a tree was sent");
    serde_json::from_str(&json).unwrap()
}

// Every node under an Alert node, as "role label", in tree order per toast.
pub(crate) fn in_alerts(tree: &serde_json::Value) -> Vec<String> {
    fn walk(nodes: &serde_json::Value, key: &str, out: &mut Vec<String>) {
        let Some(kids) = nodes[key]["children"].as_array() else {
            return;
        };
        for kid in kids {
            let kid = kid.as_str().unwrap();
            let aria = &nodes[kid]["aria"];
            let (role, label) = (aria["role"].as_str(), aria["label"].as_str());
            out.push(format!("{} {}", role.unwrap(), label.unwrap_or_default()));
            walk(nodes, kid, out);
        }
    }
    let nodes = &tree["nodes"];
    let mut out = Vec::new();
    for (key, node) in nodes.as_object().unwrap() {
        if node["aria"]["role"] == "Alert" {
            walk(nodes, key, &mut out);
        }
    }
    out
}

fn status(text: &str) -> String {
    format!("Status {text}")
}

#[gpui_kit::test]
fn every_kind_of_toast_carries_its_text_as_a_status_node(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    show(cx, s.win, |w, cx| {
        w.push_toast(ui::info_toast("Copied the link"), cx);
        w.push_toast(ui::warning_toast("Two files were skipped"), cx);
        w.push_toast(ui::error_toast("Could not save"), cx);
        w.push_toast(ui::kind_toast(ToastKind::Warning, "Part was moved"), cx);
        w.push_toast(ui::kind_toast(ToastKind::Error, "Nothing was moved"), cx);
    });
    let found = in_alerts(&tree(cx, s.win));
    for text in [
        "Copied the link",
        "Two files were skipped",
        "Could not save",
        "Part was moved",
        "Nothing was moved",
    ] {
        let hits = found.iter().filter(|n| **n == status(text)).count();
        assert_eq!(hits, 1, "{text} in {found:#?}");
    }
    // The kind markers are still drawn for tests to find.
    assert!(present(cx, s.win, "toast-warning") && present(cx, s.win, "toast-error"));
}

#[gpui_kit::test]
fn a_hidden_character_is_marked_in_the_text_a_reader_hears(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    let shown = ui::display_safe(format!("Renamed {HIDDEN}"));
    assert_ne!(shown, format!("Renamed {HIDDEN}"));
    show(cx, s.win, |w, cx| {
        w.push_toast(ui::error_toast(format!("Renamed {HIDDEN}")), cx);
    });
    let found = in_alerts(&tree(cx, s.win));
    assert!(found.contains(&status(&shown)), "{found:#?}");
    assert!(!found.iter().any(|n| n.contains('\u{202E}')), "{found:#?}");
}

#[gpui_kit::test]
fn the_undo_toast_has_its_text_and_a_working_undo_button(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    let undone = Rc::new(Cell::new(0));
    let count = Rc::clone(&undone);
    show(cx, s.win, move |w, cx| {
        let on_undo = move |_: &mut Window, _: &mut App| count.set(count.get() + 1);
        apinata_app::undo_toast::show_undo_toast("Deleted a.yml", 7, on_undo, w, cx);
    });
    let found = in_alerts(&tree(cx, s.win));
    assert!(found.contains(&status("Deleted a.yml")), "{found:#?}");
    assert!(found.contains(&"Button Undo".to_owned()), "{found:#?}");
    cx.update_window(s.win, |_, w, cx| w.click("undo-delete", cx))
        .unwrap();
    frame(cx, s.win);
    assert_eq!(undone.get(), 1);
}

#[gpui_kit::test]
fn showing_a_toast_leaves_focus_where_it_was(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx)
    })
    .unwrap();
    frame(cx, s.win);
    let focus =
        |cx: &mut TestAppContext| cx.update_window(s.win, |_, w, cx| w.focused(cx)).unwrap();
    let before = focus(cx);
    assert!(before.is_some());
    show(cx, s.win, |w, cx| {
        w.push_toast(ui::error_toast("Could not save"), cx);
        apinata_app::undo_toast::show_undo_toast("Deleted a.yml", 7, |_, _| {}, w, cx);
    });
    assert_eq!(focus(cx), before);
}

#[gpui_kit::test]
fn a_toast_replaced_under_its_id_says_the_new_text(cx: &mut TestAppContext) {
    struct Same;
    let (s, _col) = launched(cx);
    show(cx, s.win, |w, cx| {
        w.push_toast(ui::info_toast("Exported 1 file").id::<Same>(), cx);
    });
    let found = in_alerts(&tree(cx, s.win));
    assert!(found.contains(&status("Exported 1 file")), "{found:#?}");
    show(cx, s.win, |w, cx| {
        w.push_toast(ui::info_toast("Exported 2 files").id::<Same>(), cx);
    });
    let found = in_alerts(&tree(cx, s.win));
    assert!(found.contains(&status("Exported 2 files")), "{found:#?}");
    assert!(!found.contains(&status("Exported 1 file")), "{found:#?}");
}

// Where the kind marker under a toast's text sits in its toast, and the toast's size. The
// marker starts where the text ends, so it moves if the text's place, line height or wrap does.
fn marker_in_toast(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
) -> (Bounds<Pixels>, Bounds<Pixels>) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        let toast = w.find("notification").bounds();
        let mut marker = w.find("toast-warning").bounds();
        marker.origin.x -= toast.origin.x;
        marker.origin.y -= toast.origin.y;
        (marker, toast)
    })
    .unwrap()
}

// The kit's own message under a warning icon, measured before the app drew the text itself:
// the marker's left edge and width, the height of one line, and the toast's padding.
const TEXT_X: f32 = 36.5;
const TEXT_WIDTH: f32 = 331.5;
const TEXT_TOP: f32 = 12.5;
const LINE: f32 = 16.;
const TOAST_WIDTH: f32 = 382.;

fn assert_laid_out(marker: Bounds<Pixels>, toast: Bounds<Pixels>, lines: f32) {
    assert_eq!(marker.origin.x, px(TEXT_X));
    assert_eq!(marker.size.width, px(TEXT_WIDTH));
    assert_eq!(marker.origin.y, px(TEXT_TOP + lines * LINE));
    assert_eq!(toast.size.width, px(TOAST_WIDTH));
    assert_eq!(toast.size.height, px(2. * TEXT_TOP + lines * LINE));
}

#[gpui_kit::test]
fn a_toasts_text_is_laid_out_as_the_kit_laid_its_message(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    show(cx, s.win, |w, cx| {
        w.push_toast(ui::kind_toast(ToastKind::Warning, "Part was moved"), cx);
    });
    let (marker, toast) = marker_in_toast(cx, s.win);
    assert_laid_out(marker, toast, 1.);
}

#[gpui_kit::test]
fn a_long_toast_wraps_as_the_kit_wrapped_its_message(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    let long =
        "Could not move the request because the folder it was dropped on is gone. ".repeat(3);
    show(cx, s.win, move |w, cx| {
        w.push_toast(ui::kind_toast(ToastKind::Warning, long), cx);
    });
    let (marker, toast) = marker_in_toast(cx, s.win);
    assert_laid_out(marker, toast, 5.);
}

// The discard Undo has no key of its own, so its button must be in the Tab order.
#[gpui_kit::test]
fn tab_from_the_shell_reaches_a_toasts_action_button(cx: &mut TestAppContext) {
    let (s, _col) = launched(cx);
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx)
    })
    .unwrap();
    show(cx, s.win, |w, cx| {
        apinata_app::undo_toast::show_undo_toast("Deleted a.yml", 7, |_, _| {}, w, cx);
    });
    assert!(crate::keyboard_reach::tab_to(cx, s.win, "undo-delete"));
}

// How the text of a toast of `kind` asks to be spoken.
fn live(kind: Option<ToastKind>) -> Option<gpui_kit::accesskit::Live> {
    use gpui_kit::Element as _;
    let mut node = gpui_kit::accesskit::Node::new(gpui_kit::Role::Status);
    ui::notice_text("Could not save", kind).write_a11y_info(&mut node);
    assert_eq!(node.label(), Some("Could not save"));
    node.live()
}

#[test]
fn only_an_error_interrupts_what_the_reader_is_saying() {
    use gpui_kit::accesskit::Live;
    assert_eq!(live(Some(ToastKind::Error)), Some(Live::Assertive));
    assert_eq!(live(Some(ToastKind::Warning)), Some(Live::Polite));
    assert_eq!(live(None), Some(Live::Polite));
}
