//! The Vim key map in the message card editors of gRPC and Socket.IO tabs: every card body,
//! including cards added or restored after the tab opened, takes Vim's Normal mode keys.

use crate::support::*;

use apinata_app::app::AppState;
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::settings::EditorKeymap;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};

const TWO: &str = "info:\n  name: Two\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: localhost:50051\n  method: /pkg.Service/Call\n  methodType: bidi-streaming\n  message:\n    - title: one\n      message: \"{1}\"\n    - title: two\n      message: \"{2}\"\n";

fn vim(cx: &mut TestAppContext, on: bool) {
    let settings = cx.update(|cx| cx.global::<AppState>().settings.clone());
    let keymap = if on {
        EditorKeymap::Vim
    } else {
        EditorKeymap::Default
    };
    settings.update(cx, |p, cx| p.update(cx, |s| s.editor_keymap = keymap));
    cx.run_until_parked();
}

// Opens `rel` from a started app with the Vim key map set as asked, showing its Messages in a
// window tall enough that every card and Add are on screen.
fn open(
    cx: &mut TestAppContext,
    col: &tempfile::TempDir,
    rel: &str,
    on: bool,
) -> (Started, AnyWindowHandle, Entity<RequestEditor>) {
    let st = started(cx, col);
    vim(cx, on);
    let (win, editor) = editor_for(cx, &st.ws, &st.root, rel, false);
    gpui_kit::VisualTestContext::from_window(win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(2000.)));
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Messages as usize), cx)
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    (st, win, editor)
}

// Focuses one card editor, then sends Home and `x`: Normal mode deletes the first character,
// while a plain editor would type an `x` there.
fn x_at_start(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    scope: &'static str,
    id: (&'static str, usize),
) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.within(scope).click(id, cx))
        .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(win, "home x");
    cx.run_until_parked();
    frame(cx, win);
}

fn grpc_bodies(cx: &mut TestAppContext, st: &Started) -> Vec<String> {
    let view = view_of(cx, &st.ws, &st.root, "g.yml");
    let grpc = view.grpc.clone().expect("a gRPC view");
    grpc.messages.into_iter().map(|m| m.message).collect()
}

fn sio_args(cx: &mut TestAppContext, st: &Started) -> Vec<String> {
    let view = view_of(cx, &st.ws, &st.root, "chat.yml");
    let sio = view.sio.clone().expect("a Socket.IO view");
    sio.messages.into_iter().map(|m| m.args).collect()
}

fn grpc_collection() -> tempfile::TempDir {
    write_tree(&[("opencollection.yml", ROOT), ("g.yml", TWO)])
}

#[gpui_kit::test]
fn every_grpc_card_body_takes_vim_keys(cx: &mut TestAppContext) {
    let col = grpc_collection();
    let (st, win, _editor) = open(cx, &col, "g.yml", true);
    for ix in 0..2usize {
        assert!(shown(cx, win, ("grpc-message-vim-mode", ix)), "{ix}");
        x_at_start(cx, win, "grpc-messages", ("grpc-message-body", ix));
    }
    assert_eq!(grpc_bodies(cx, &st), ["1}", "2}"]);
}

#[gpui_kit::test]
fn the_vim_preference_reaches_open_grpc_cards(cx: &mut TestAppContext) {
    let col = grpc_collection();
    let (st, win, _editor) = open(cx, &col, "g.yml", false);
    assert!(!present(cx, win, ("grpc-message-vim-mode", 0usize)));
    vim(cx, true);
    x_at_start(cx, win, "grpc-messages", ("grpc-message-body", 1usize));
    assert_eq!(grpc_bodies(cx, &st), ["{1}", "2}"]);
}

#[gpui_kit::test]
fn added_and_restored_grpc_cards_take_vim_keys(cx: &mut TestAppContext) {
    let col = grpc_collection();
    let (st, win, editor) = open(cx, &col, "g.yml", true);
    cx.update_window(win, |_, w, cx| {
        w.within("grpc-messages").click("grpc-message-add", cx)
    })
    .unwrap();
    cx.run_until_parked();
    x_at_start(cx, win, "grpc-messages", ("grpc-message-body", 2usize));
    assert_eq!(grpc_bodies(cx, &st), ["{1}", "{2}", "}"]);

    // Removing the first card and undoing it rebuilds the cards from the restored list.
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("grpc-messages")
            .click(("grpc-message-remove", 0usize), cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.undo_edit(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(grpc_bodies(cx, &st), ["{1}", "{2}", "}"]);
    for ix in 0..3usize {
        x_at_start(cx, win, "grpc-messages", ("grpc-message-body", ix));
    }
    assert_eq!(grpc_bodies(cx, &st), ["1}", "2}", ""]);
}

#[gpui_kit::test]
fn every_socketio_card_args_editor_takes_vim_keys(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let (st, win, _editor) = open(cx, &col, "chat.yml", true);
    for ix in 0..3usize {
        assert!(shown(cx, win, ("sio-message-vim-mode", ix)), "{ix}");
        x_at_start(cx, win, "sio-messages", ("sio-message-args", ix));
    }
    assert_eq!(sio_args(cx, &st), ["\"hi\"]", "{\"n\": 1}]", "]"]);
    // Four cards, each with the row kept under its editor, need a taller window to be in view.
    cx.simulate_window_resize(
        win,
        gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(2600.)),
    );
    frame(cx, win);
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("sio-messages").click("sio-message-add", cx)
    })
    .unwrap();
    cx.run_until_parked();
    x_at_start(cx, win, "sio-messages", ("sio-message-args", 3usize));
    assert_eq!(sio_args(cx, &st)[3], "]");
}
