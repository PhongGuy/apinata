//! gRPC edits through the actor, and the draft it hands a gRPC tab.

use crate::support::*;

use apinata_app::command::{Command, Edit, GrpcPrepared, Target};
use apinata_core::GrpcMethodType;
use gpui_kit::TestAppContext;

fn edit(rel: &str, edit: Edit) -> Command {
    Command::Edit {
        target: Target::Request(ip(rel)),
        edit,
    }
}

fn prepared(cx: &mut TestAppContext, rel: &str) -> Result<GrpcPrepared, String> {
    let col = grpc_collection("grpc://127.0.0.1:1");
    let model = open(cx, &col);
    let (reply, answer) = async_channel::bounded(1);
    send(
        cx,
        &model,
        Command::GrpcPrepare {
            item: ip(rel),
            reply,
        },
    );
    cx.run_until_parked();
    answer.try_recv().expect("answered")
}

#[gpui_kit::test]
fn a_method_edit_writes_its_path_and_type_together(cx: &mut TestAppContext) {
    let col = grpc_collection("grpc://127.0.0.1:1");
    let model = open(cx, &col);
    let path = "/demo.Demo/Watch".to_owned();
    let kind = Some(GrpcMethodType::ServerStreaming);
    send(cx, &model, edit("g.yml", Edit::GrpcMethod { path, kind }));
    cx.run_until_parked();
    let s = snap(cx, &model);
    let view = &s.content.requests[&ip("g.yml")];
    let grpc = view.grpc.as_ref().expect("a gRPC view");
    assert_eq!(grpc.method, "/demo.Demo/Watch");
    assert_eq!(grpc.method_type, Some(GrpcMethodType::ServerStreaming));
    assert!(view.dirty);
}

#[gpui_kit::test]
fn a_proto_path_edit_sets_and_clears_the_file(cx: &mut TestAppContext) {
    let col = grpc_collection("grpc://127.0.0.1:1");
    let model = open(cx, &col);
    send(
        cx,
        &model,
        edit(
            "r.yml",
            Edit::GrpcProtoPath(Some("protos/svc.proto".into())),
        ),
    );
    cx.run_until_parked();
    let proto = |cx: &mut TestAppContext| {
        snap(cx, &model).content.requests[&ip("r.yml")]
            .grpc
            .as_ref()
            .expect("a gRPC view")
            .proto_path
            .clone()
    };
    assert_eq!(proto(cx).as_deref(), Some("protos/svc.proto"));
    send(cx, &model, edit("r.yml", Edit::GrpcProtoPath(None)));
    cx.run_until_parked();
    assert_eq!(proto(cx), None);
}

#[gpui_kit::test]
fn prepare_hands_the_draft_with_the_collections_protobuf(cx: &mut TestAppContext) {
    let p = prepared(cx, "g.yml").expect("prepared");
    assert_eq!(
        p.file.grpc_proto_path().as_deref(),
        Some("protos/svc.proto")
    );
    assert_eq!(p.protobuf.proto_files, ["protos/svc.proto"]);
    assert_eq!(p.protobuf.import_paths.len(), 1);
    assert_eq!(p.protobuf.import_paths[0].path, "vendor");
    assert!(p.protobuf.import_paths[0].enabled);
}

#[gpui_kit::test]
fn prepare_refuses_another_kind_and_a_missing_item(cx: &mut TestAppContext) {
    let col = grpc_collection("grpc://127.0.0.1:1");
    std::fs::write(col.path().join("a.yml"), request("a", "http://x/0")).unwrap();
    let model = open(cx, &col);
    for (rel, want) in [
        ("a.yml", "a.yml is not a gRPC request"),
        ("none.yml", "no request at none.yml"),
    ] {
        let (reply, answer) = async_channel::bounded(1);
        send(
            cx,
            &model,
            Command::GrpcPrepare {
                item: ip(rel),
                reply,
            },
        );
        cx.run_until_parked();
        let got = answer.try_recv().expect("answered");
        assert_eq!(got.err().as_deref(), Some(want), "{rel}");
    }
}
