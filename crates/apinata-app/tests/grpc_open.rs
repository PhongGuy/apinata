//! gRPC items as the snapshot shows them: request rows with a gRPC view, and the collection's
//! proto settings.

use crate::support::*;

use apinata_app::snapshot::RowKind;
use apinata_core::GrpcMethodType;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn a_grpc_item_is_a_request_row_with_its_view(cx: &mut TestAppContext) {
    let col = grpc_collection("grpc://127.0.0.1:1");
    let model = open(cx, &col);
    let s = snap(cx, &model);
    let row = s
        .content
        .rows
        .iter()
        .find(|r| r.path == ip("g.yml"))
        .expect("a row");
    assert_eq!(row.kind, RowKind::Request);
    assert_eq!(row.unsupported, None);
    let grpc = s.content.requests[&ip("g.yml")]
        .grpc
        .clone()
        .expect("a gRPC view");
    assert_eq!(grpc.method, "/demo.Demo/Get");
    assert_eq!(grpc.method_type, Some(GrpcMethodType::Unary));
    assert_eq!(grpc.proto_path.as_deref(), Some("protos/svc.proto"));
    assert!(!grpc.runs_nothing);
    assert_eq!(s.content.requests[&ip("g.yml")].method, "gRPC");
}

#[gpui_kit::test]
fn a_plain_string_message_shows_as_message_1(cx: &mut TestAppContext) {
    let text = "info:\n  name: Old\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: localhost:50051\n  method: /demo.Demo/Get\n  message: '{\"id\": \"a\"}'\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("old.yml", text)]);
    let model = open(cx, &col);
    let grpc = snap(cx, &model).content.requests[&ip("old.yml")]
        .grpc
        .clone()
        .expect("a gRPC view");
    assert_eq!(grpc.messages.len(), 1);
    assert_eq!(grpc.messages[0].title, "message 1");
    assert_eq!(grpc.messages[0].message, "{\"id\": \"a\"}");
}

#[gpui_kit::test]
fn an_item_with_assertions_runs_nothing(cx: &mut TestAppContext) {
    let text = format!(
        "{}\nruntime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n",
        grpc_item("A", "grpc://127.0.0.1:1", "")
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &text)]);
    let model = open(cx, &col);
    let grpc = snap(cx, &model).content.requests[&ip("a.yml")]
        .grpc
        .clone()
        .expect("a gRPC view");
    assert!(grpc.runs_nothing);
}

#[gpui_kit::test]
fn the_collection_view_carries_its_protobuf(cx: &mut TestAppContext) {
    let col = grpc_collection("grpc://127.0.0.1:1");
    let model = open(cx, &col);
    let s = snap(cx, &model);
    let p = s
        .content
        .collection
        .protobuf
        .clone()
        .expect("the collection's protobuf");
    assert_eq!(p.proto_files, ["protos/svc.proto"]);
    assert_eq!(p.import_paths[0].path, "vendor");
}
