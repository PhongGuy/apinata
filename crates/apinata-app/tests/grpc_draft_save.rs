//! A gRPC draft made from New gRPC request, edited and saved: the bytes it writes and how the
//! collection reads them back.

use crate::support::*;

use apinata_app::command::Edit;
use apinata_app::save_draft::{self, SaveAs};
use apinata_app::sidebar::menu::MenuEntry;
use apinata_app::sidebar::model::NodeKind;
use apinata_core::{GrpcMessage, GrpcMethodType, ItemPath, KeyValue, RequestFile, RequestKind};
use gpui_kit::TestAppContext;

const BODY: &str = "{\n  \"name\": \"Ada\"\n}";

// The file the edits below save to: the draft's single message card holds the edited body,
// and `seq` counts the two requests beside it plus one.
const SAVED: &str = "info:
  name: Greet
  type: grpc
  seq: 3

grpc:
  url: grpc://127.0.0.1:9
  method: /demo.Demo/Get
  methodType: unary
  metadata:
    - name: x-trace
      value: \"1\"
  message:
    - title: message 1
      message: |-
        {
          \"name\": \"Ada\"
        }
  auth: inherit
";

// Opens a draft through the collection row's New gRPC request and returns its item path.
fn new_grpc_draft(cx: &mut TestAppContext, s: &Started) -> String {
    choose_menu(
        cx,
        s.win,
        "",
        NodeKind::Collection,
        MenuEntry::NewGrpcRequest,
    );
    frame(cx, s.win);
    let tabs = tab_names(cx, &s.ws);
    let [draft] = tabs.as_slice() else {
        panic!("{tabs:?}")
    };
    assert!(ip(draft).is_draft(), "{draft}");
    draft.clone()
}

// Edits every gRPC field the draft starts with, keeping its one message card, then saves it
// as `Greet` at the collection root.
fn edit_and_save(cx: &mut TestAppContext, s: &Started, draft: &str) {
    let messages = vec![GrpcMessage::new("message 1", BODY)];
    let method = Edit::GrpcMethod {
        path: "/demo.Demo/Get".into(),
        kind: Some(GrpcMethodType::Unary),
    };
    for edit in [
        Edit::Url("grpc://127.0.0.1:9".into()),
        method,
        Edit::Headers(vec![KeyValue::new("x-trace", "1")]),
        Edit::GrpcMessages(messages),
    ] {
        edit_item(cx, s, draft, edit);
    }
    wait_save(cx);
    let save_as = SaveAs {
        name: "Greet".into(),
        parent: ItemPath::root(),
        target: None,
    };
    cx.update(|cx| save_draft::send(&s.ws, &s.root, ip(draft), save_as, cx))
        .expect("sent");
    wait_save(cx);
}

#[gpui_kit::test]
fn a_saved_grpc_draft_writes_its_one_message_card(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_grpc_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    assert_eq!(tab_names(cx, &s.ws), ["Greet.yml"]);
    let text = std::fs::read_to_string(col.path().join("Greet.yml")).expect("saved");
    assert_eq!(text, SAVED);
}

#[gpui_kit::test]
fn core_reads_a_saved_grpc_draft_as_written(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_grpc_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    let file = RequestFile::load(col.path().join("Greet.yml")).expect("loads");
    assert_eq!(file.kind(), RequestKind::Grpc);
    assert_eq!((file.name(), file.url()), ("Greet", "grpc://127.0.0.1:9"));
    assert_eq!(file.grpc_method(), "/demo.Demo/Get");
    assert_eq!(file.grpc_method_type(), Some(GrpcMethodType::Unary));
    assert_eq!(file.grpc_proto_path(), None);
    assert_eq!(file.headers(), [KeyValue::new("x-trace", "1")]);
    assert_eq!(file.grpc_messages(), [GrpcMessage::new("message 1", BODY)]);
}

#[gpui_kit::test]
fn a_saved_grpc_draft_reopens_clean_with_its_edits(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let draft = new_grpc_draft(cx, &s);
    edit_and_save(cx, &s, &draft);
    let model = open(cx, &col);
    let snap = snap(cx, &model);
    let view = &snap.content.requests[&ip("Greet.yml")];
    assert_eq!(view.kind, RequestKind::Grpc);
    assert!(!view.draft && !view.dirty);
    assert_eq!(view.url, "grpc://127.0.0.1:9");
    assert_eq!(view.headers, [KeyValue::new("x-trace", "1")]);
    let grpc = view.grpc.as_ref().expect("a gRPC view");
    assert_eq!(grpc.method, "/demo.Demo/Get");
    assert_eq!(grpc.method_type, Some(GrpcMethodType::Unary));
    assert_eq!(grpc.messages, [GrpcMessage::new("message 1", BODY)]);
}
