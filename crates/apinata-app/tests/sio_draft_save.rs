//! A Socket.IO draft made from New Socket.IO request, edited and saved: the bytes it writes and
//! how the collection reads them back.

use crate::support::*;

use apinata_app::command::Edit;
use apinata_app::save_draft::{self, SaveAs};
use apinata_app::sidebar::menu::MenuEntry;
use apinata_app::sidebar::model::NodeKind;
use apinata_core::{ItemPath, RequestFile, RequestKind, SioMessage};
use gpui_kit::TestAppContext;

// The file the edits below save to: path and namespace sit between the URL and auth, the one
// event follows, and `seq` counts the two requests beside it plus one.
const SAVED: &str = "info:
  name: Chat
  type: socketio
  seq: 3

socketio:
  url: http://127.0.0.1:9
  path: /io/
  namespace: /chat
  auth: inherit
  message:
    - title: hello
      selected: true
      event: chat message
      args: '[\"hi\"]'
      ack: true
";

fn hello() -> SioMessage {
    let mut m = SioMessage::new("hello", "chat message", "[\"hi\"]");
    m.selected = true;
    m.ack = true;
    m
}

// Opens a draft through the collection row's New Socket.IO request and returns its item path.
fn new_sio_draft(cx: &mut TestAppContext, s: &Started) -> String {
    choose_menu(
        cx,
        s.win,
        "",
        NodeKind::Collection,
        MenuEntry::NewSocketIoRequest,
    );
    frame(cx, s.win);
    let tabs = tab_names(cx, &s.ws);
    let [draft] = tabs.as_slice() else {
        panic!("{tabs:?}")
    };
    assert!(ip(draft).is_draft(), "{draft}");
    draft.clone()
}

// Fills the draft's URL, path, namespace and one event, then saves it as `Chat` at the root.
fn edit_and_save(cx: &mut TestAppContext, s: &Started, draft: &str) {
    for edit in [
        Edit::Url("http://127.0.0.1:9".into()),
        Edit::SioPath("/io/".into()),
        Edit::SioNamespace("/chat".into()),
        Edit::SioMessages(vec![hello()]),
    ] {
        edit_item(cx, s, draft, edit);
    }
    wait_save(cx);
    let save_as = SaveAs {
        name: "Chat".into(),
        parent: ItemPath::root(),
        target: None,
    };
    cx.update(|cx| save_draft::send(&s.ws, &s.root, ip(draft), save_as, cx))
        .expect("sent");
    wait_save(cx);
}

#[gpui_kit::test]
fn a_saved_socketio_draft_writes_the_fixed_key_order(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_sio_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    assert_eq!(tab_names(cx, &s.ws), ["Chat.yml"]);
    let text = std::fs::read_to_string(col.path().join("Chat.yml")).expect("saved");
    assert_eq!(text, SAVED);
}

#[gpui_kit::test]
fn core_reads_a_saved_socketio_draft_as_written(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_sio_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    let file = RequestFile::load(col.path().join("Chat.yml")).expect("loads");
    assert_eq!(file.kind(), RequestKind::SocketIo);
    assert_eq!((file.name(), file.url()), ("Chat", "http://127.0.0.1:9"));
    assert_eq!(file.sio_path(), "/io/");
    assert_eq!(file.sio_namespace(), "/chat");
    assert_eq!(file.sio_connect_auth(), None);
    assert_eq!(file.sio_messages(), [hello()]);
}

#[gpui_kit::test]
fn a_saved_socketio_draft_reopens_clean_with_its_edits(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_sio_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    let model = open(cx, &col);
    let snap = snap(cx, &model);
    let view = &snap.content.requests[&ip("Chat.yml")];
    assert_eq!(view.kind, RequestKind::SocketIo);
    assert!(!view.draft && !view.dirty);
    assert_eq!(view.url, "http://127.0.0.1:9");
    let sio = view.sio.as_ref().expect("a Socket.IO view");
    assert_eq!(
        (sio.path.as_str(), sio.namespace.as_str()),
        ("/io/", "/chat")
    );
    assert_eq!(sio.connect_auth, None);
    assert_eq!(sio.messages, [hello()]);
}
