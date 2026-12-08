//! A tab's schema: proto files compile by themselves, reflection only when asked, stale marks,
//! and loads dropped by an edit or a cancel.

use crate::common::reflection_server::Offer;
use crate::support::*;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::grpc_model::{GrpcModel, SchemaInputs, SchemaOrigin, SchemaState};
use apinata_app::workspace::Workspace;
use apinata_core::GrpcMethodType;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::PathBuf;
use tempfile::TempDir;

struct Tab {
    _col: TempDir,
    _state: TempDir,
    ws: Entity<Workspace>,
    root: PathBuf,
    model: Entity<GrpcModel>,
}

// The caller runs `http_ready` first: a second one would replace the runtime a fixture runs on.
fn tab(cx: &mut TestAppContext, url: &str) -> Tab {
    let col = grpc_collection(url);
    let (state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| GrpcModel::new(ws.clone()));
    Tab {
        _col: col,
        _state: state,
        ws,
        root,
        model,
    }
}

fn inputs(cx: &mut TestAppContext, t: &Tab, rel: &str) -> SchemaInputs {
    t.ws.read_with(cx, |w, cx| {
        let s = w.snapshot(&t.root, cx).expect("open");
        SchemaInputs::of(&s, &ip(rel)).expect("a gRPC item")
    })
}

fn note(cx: &mut TestAppContext, t: &Tab, rel: &str) {
    let inputs = inputs(cx, t, rel);
    let root = t.root.clone();
    t.model
        .update(cx, |m, cx| m.note_inputs(&root, ip(rel), inputs, cx));
}

fn edit(cx: &mut TestAppContext, t: &Tab, rel: &str, edit: Edit) {
    let root = t.root.clone();
    let command = Command::Edit {
        target: Target::Request(ip(rel)),
        edit,
    };
    t.ws.update(cx, |w, cx| w.send(&root, command, cx));
    cx.run_until_parked();
}

fn settled(cx: &mut TestAppContext, t: &Tab) -> SchemaState {
    wait_real(cx, |cx| t.model.read_with(cx, |m, _| !m.is_loading()));
    t.model.read_with(cx, |m, _| m.state().clone())
}

#[gpui_kit::test]
fn a_proto_item_loads_on_its_first_inputs(cx: &mut TestAppContext) {
    http_ready(cx);
    let t = tab(cx, "grpc://127.0.0.1:1");
    note(cx, &t, "g.yml");
    let state = settled(cx, &t);
    let SchemaState::Loaded { origin, stale, .. } = state else {
        panic!("{state:?}")
    };
    assert_eq!(
        origin,
        SchemaOrigin::Protos {
            file: "protos/svc.proto".into()
        }
    );
    assert!(!stale);
    t.model.read_with(cx, |m, _| {
        let names: Vec<String> = m.services().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["demo.Demo"]);
        assert_eq!(
            m.method_kind("/demo.Demo/Watch"),
            Some(GrpcMethodType::ServerStreaming)
        );
        assert!(
            m.example_for("/demo.Demo/Get")
                .expect("an example")
                .contains("\"id\"")
        );
    });
}

#[gpui_kit::test]
fn a_changed_proto_path_loads_again(cx: &mut TestAppContext) {
    http_ready(cx);
    let t = tab(cx, "grpc://127.0.0.1:1");
    std::fs::write(
        t.root.join("protos/other.proto"),
        "syntax = \"proto3\";\npackage other;\nmessage M {}\nservice Other {\n  rpc Do(M) returns (M);\n}\n",
    )
    .unwrap();
    note(cx, &t, "g.yml");
    settled(cx, &t);
    edit(
        cx,
        &t,
        "g.yml",
        Edit::GrpcProtoPath(Some("protos/other.proto".into())),
    );
    note(cx, &t, "g.yml");
    let state = settled(cx, &t);
    assert!(
        matches!(&state, SchemaState::Loaded { origin: SchemaOrigin::Protos { file }, .. } if file == "protos/other.proto"),
        "{state:?}"
    );
}

#[gpui_kit::test]
fn a_proto_file_outside_the_collection_fails_naming_its_key(cx: &mut TestAppContext) {
    http_ready(cx);
    let t = tab(cx, "grpc://127.0.0.1:1");
    edit(
        cx,
        &t,
        "g.yml",
        Edit::GrpcProtoPath(Some("../x.proto".into())),
    );
    note(cx, &t, "g.yml");
    let state = settled(cx, &t);
    let SchemaState::Failed { message } = state else {
        panic!("{state:?}")
    };
    assert_eq!(
        message,
        "`grpc.protoFilePath` names a file outside the collection"
    );
}

#[gpui_kit::test]
fn clearing_the_proto_path_drops_the_proto_schema(cx: &mut TestAppContext) {
    http_ready(cx);
    let t = tab(cx, "grpc://127.0.0.1:1");
    note(cx, &t, "g.yml");
    edit(cx, &t, "g.yml", Edit::GrpcProtoPath(None));
    note(cx, &t, "g.yml");
    settle(cx);
    let state = t.model.read_with(cx, |m, _| m.state().clone());
    assert!(matches!(state, SchemaState::None), "{state:?}");
    assert!(!t.model.read_with(cx, |m, _| m.is_loading()));
}

#[gpui_kit::test]
fn reflection_never_starts_from_inputs(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::V1);
    let t = tab(cx, &server.url);
    note(cx, &t, "r.yml");
    settle(cx);
    assert!(matches!(
        t.model.read_with(cx, |m, _| m.state().clone()),
        SchemaState::None
    ));
    assert!(server.seen.paths().is_empty(), "{:?}", server.seen.paths());
}
