//! The Socket.IO tab's pane: its sections, tag and namespace field, edits that reach the file,
//! and undo.

use crate::support::*;

use apinata_app::request_editor::Section;
use gpui_kit::AppContext as _;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;

fn sio(
    cx: &mut TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) -> apinata_app::snapshot::SioView {
    view_of(cx, ws, root, "chat.yml")
        .sio
        .clone()
        .expect("a Socket.IO view")
}

fn click(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_socketio_tab_shows_its_own_sections(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "chat.yml", false);
    for s in [
        Section::Messages,
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Docs,
        Section::Settings,
    ] {
        assert!(shown(cx, win, ("section", s as usize)), "{s:?} is offered");
    }
    for s in [
        Section::Params,
        Section::Body,
        Section::Script,
        Section::Assertions,
        Section::Method,
    ] {
        assert!(
            !shown(cx, win, ("section", s as usize)),
            "{s:?} is not offered"
        );
    }
    assert_eq!(editor.read_with(cx, |e, _| e.section()), Section::Messages);
    assert!(shown(cx, win, "sio-messages"));
    assert!(!present(cx, win, "ws-messages"), "never the WebSocket list");
    assert!(shown(cx, win, "sio-tag"));
    assert!(!present(cx, win, "method"));
    assert!(shown(cx, win, "sio-namespace"));
    click(cx, win, ("section", Section::Settings as usize));
    assert!(shown(cx, win, "sio-path"));
    assert!(!present(cx, win, "ws-timeout"));
}

#[gpui_kit::test]
fn opening_a_socketio_tab_leaves_the_file_clean(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "chat.yml", false);
    click(cx, win, ("section", Section::Settings as usize));
    click(cx, win, ("section", Section::Messages as usize));
    assert!(!view_of(cx, &ws, &root, "chat.yml").dirty);
}

#[gpui_kit::test]
fn edits_from_the_pane_reach_the_draft(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "chat.yml", false);
    type_at_end(cx, win, None, "sio-namespace", "2");
    cx.run_until_parked();
    assert_eq!(sio(cx, &ws, &root).namespace, "/chat2");
    type_at_end(
        cx,
        win,
        Some("sio-messages"),
        ("sio-message-event", 0usize),
        "!",
    );
    cx.run_until_parked();
    assert_eq!(sio(cx, &ws, &root).messages[0].event, "echo!");
    click(cx, win, ("section", Section::Settings as usize));
    type_at_end(cx, win, Some("settings"), "sio-timeout", "5");
    cx.run_until_parked();
    assert_eq!(sio(cx, &ws, &root).settings.timeout, 5);
    assert!(view_of(cx, &ws, &root, "chat.yml").dirty);
}

#[gpui_kit::test]
fn undo_restores_the_events_and_the_namespace(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "chat.yml", false);
    let before = sio(cx, &ws, &root);
    // Tall enough that Add, below the fixture's three cards, is on screen.
    gpui_kit::VisualTestContext::from_window(win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(2000.)));
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("sio-messages").click("sio-message-add", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(sio(cx, &ws, &root).messages.len(), 4);
    type_at_end(cx, win, None, "sio-namespace", "x");
    cx.run_until_parked();
    for _ in 0..2 {
        cx.update_window(win, |_, w, cx| {
            editor.update(cx, |e, cx| e.undo_edit(w, cx))
        })
        .unwrap();
        cx.run_until_parked();
    }
    assert_eq!(sio(cx, &ws, &root), before);
}

#[gpui_kit::test]
fn a_never_connected_socketio_tab_has_no_composer(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "chat.yml", false);
    frame(cx, win);
    assert!(shown(cx, win, "sio-messages"));
    assert!(!present(cx, win, "ws-composer"));
    assert!(!present(cx, win, "ws-composer-send"));
}

// A pasted curl command would rewrite the item with HTTP edits a Socket.IO file refuses, so the
// URL bar takes it as typed text and does not offer it.
#[gpui_kit::test]
fn a_socketio_url_bar_takes_a_curl_paste_as_text(cx: &mut TestAppContext) {
    use apinata_app::request_editor::{SERVER_URL_PLACEHOLDER, URL_PLACEHOLDER};
    let col = sio_collection("http://127.0.0.1:9");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "chat.yml", false);
    let input = editor.read_with(cx, |e, _| e.url_input().clone());
    let hint = input.read_with(cx, |i, _| i.presentation().placeholder().to_string());
    assert_eq!(hint, SERVER_URL_PLACEHOLDER);
    assert_ne!(SERVER_URL_PLACEHOLDER, URL_PLACEHOLDER);
    let taken = cx
        .update_window(win, |_, w, cx| {
            editor.update(cx, |e, cx| e.paste_url("curl http://127.0.0.1:9/x", w, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!taken, "the paste is left to the text field");
    assert!(!view_of(cx, &ws, &root, "chat.yml").dirty);
}
