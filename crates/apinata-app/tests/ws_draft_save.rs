//! A WebSocket draft made from New WebSocket request: the editor it opens in, the bytes it
//! writes once edited and saved, and how the collection reads them back.

use crate::support::*;

use apinata_app::command::Edit;
use apinata_app::save_draft::{self, SaveAs};
use apinata_app::sidebar::menu::MenuEntry;
use apinata_app::sidebar::model::NodeKind;
use apinata_core::{ItemPath, RequestFile, RequestKind, WsMessage};
use gpui_kit::TestAppContext;

// The file the edits below save to: the one message sits between the URL and auth, and `seq`
// counts the two requests beside it plus one.
const SAVED: &str = "info:
  name: Echo
  type: websocket
  seq: 3

websocket:
  url: ws://127.0.0.1:9/ws
  message:
    - title: hello
      selected: true
      message:
        type: text
        data: hi
  auth: inherit
";

fn hello() -> WsMessage {
    let mut m = WsMessage::new("hello", "text", "hi");
    m.selected = true;
    m
}

// Opens a draft through the collection row's New WebSocket request and returns its item path.
fn new_ws_draft(cx: &mut TestAppContext, s: &Started) -> String {
    choose_menu(
        cx,
        s.win,
        "",
        NodeKind::Collection,
        MenuEntry::NewWebsocketRequest,
    );
    frame(cx, s.win);
    let tabs = tab_names(cx, &s.ws);
    let [draft] = tabs.as_slice() else {
        panic!("{tabs:?}")
    };
    assert!(ip(draft).is_draft(), "{draft}");
    draft.clone()
}

// Fills the draft's URL and one message, then saves it as `Echo` at the root.
fn edit_and_save(cx: &mut TestAppContext, s: &Started, draft: &str) {
    for edit in [
        Edit::Url("ws://127.0.0.1:9/ws".into()),
        Edit::WsMessages(vec![hello()]),
    ] {
        edit_item(cx, s, draft, edit);
    }
    wait_save(cx);
    let save_as = SaveAs {
        name: "Echo".into(),
        parent: ItemPath::root(),
        target: None,
    };
    cx.update(|cx| save_draft::send(&s.ws, &s.root, ip(draft), save_as, cx))
        .expect("sent");
    wait_save(cx);
}

#[gpui_kit::test]
fn a_new_websocket_draft_opens_in_the_websocket_editor(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_ws_draft(cx, &s);
    let view = view_of(cx, &s.ws, &s.root, &draft);
    assert_eq!(view.kind, RequestKind::Websocket);
    for id in ["ws-tag", "ws-connect", "ws-messages"] {
        assert!(present(cx, s.win, id), "{id}");
    }
    assert!(!present(cx, s.win, "sio-connect"));
}

#[gpui_kit::test]
fn a_saved_websocket_draft_writes_the_fixed_key_order(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_ws_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    let text = std::fs::read_to_string(col.path().join("Echo.yml")).expect("saved");
    assert_eq!(text, SAVED);
}

#[gpui_kit::test]
fn core_reads_a_saved_websocket_draft_as_written(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_ws_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    assert_eq!(tab_names(cx, &s.ws), ["Echo.yml"]);
    let file = RequestFile::load(col.path().join("Echo.yml")).expect("loads");
    assert_eq!(file.kind(), RequestKind::Websocket);
    assert_eq!((file.name(), file.url()), ("Echo", "ws://127.0.0.1:9/ws"));
    assert_eq!(file.ws_messages(), [hello()]);
}

#[gpui_kit::test]
fn a_saved_websocket_draft_reopens_clean_with_its_edits(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_ws_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    let model = open(cx, &col);
    let snap = snap(cx, &model);
    let view = &snap.content.requests[&ip("Echo.yml")];
    assert_eq!(view.kind, RequestKind::Websocket);
    assert!(!view.draft && !view.dirty);
    assert_eq!(view.url, "ws://127.0.0.1:9/ws");
    let ws = view.ws.as_ref().expect("a WebSocket view");
    assert_eq!(ws.messages, [hello()]);
}
