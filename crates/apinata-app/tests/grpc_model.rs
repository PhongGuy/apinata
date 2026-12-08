//! A tab's schema: proto files compile by themselves, reflection only when asked, stale marks,
//! and loads dropped by an edit or a cancel.

use crate::common::reflection_server::{Offer, RefServer, spawn};
use crate::support::*;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::grpc_model::{GrpcModel, SchemaInputs, SchemaOrigin, SchemaState, URL_CHANGED};
use apinata_app::workspace::Workspace;
use apinata_core::{GrpcMethodType, GrpcSchema};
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

fn load(cx: &mut TestAppContext, t: &Tab, rel: &str) -> bool {
    let inputs = inputs(cx, t, rel);
    let root = t.root.clone();
    t.model
        .update(cx, |m, cx| m.load(&root, ip(rel), inputs, cx))
}

fn hanging(cx: &mut TestAppContext) -> RefServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(spawn(|_req: hyper::Request<hyper::body::Incoming>| {
        std::future::pending::<Result<http::Response<tonic::body::Body>, std::convert::Infallible>>(
        )
    }))
}

#[gpui_kit::test]
fn reflect_loads_the_servers_schema_and_a_url_edit_marks_it_stale(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::V1);
    let t = tab(cx, &server.url);
    assert!(load(cx, &t, "r.yml"));
    let state = settled(cx, &t);
    let SchemaState::Loaded {
        origin,
        stale: false,
        ..
    } = state
    else {
        panic!("{state:?}")
    };
    assert!(matches!(origin, SchemaOrigin::Reflection { .. }));
    let names: Vec<String> = t.model.read_with(cx, |m, _| {
        m.services().into_iter().map(|s| s.name).collect()
    });
    assert_eq!(names, ["echo.Echo"]);
    edit(cx, &t, "r.yml", Edit::Url("grpc://127.0.0.1:2".into()));
    note(cx, &t, "r.yml");
    let state = t.model.read_with(cx, |m, _| m.state().clone());
    assert!(
        matches!(state, SchemaState::Loaded { stale: true, .. }),
        "{state:?}"
    );
}

#[gpui_kit::test]
fn a_second_load_while_loading_is_refused_and_cancel_ends_it(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = hanging(cx);
    let t = tab(cx, &server.url);
    assert!(load(cx, &t, "r.yml"));
    assert!(!load(cx, &t, "r.yml"), "one load at a time");
    wait_real(cx, |_| !server.seen.paths().is_empty());
    t.model.update(cx, |m, cx| m.cancel_load(cx));
    assert!(matches!(
        t.model.read_with(cx, |m, _| m.state().clone()),
        SchemaState::None
    ));
    // A cancelled load never lands later.
    for _ in 0..10 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(matches!(
        t.model.read_with(cx, |m, _| m.state().clone()),
        SchemaState::None
    ));
}

#[gpui_kit::test]
fn a_url_edit_while_reflecting_drops_the_load(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = hanging(cx);
    let t = tab(cx, &server.url);
    assert!(load(cx, &t, "r.yml"));
    wait_real(cx, |_| !server.seen.paths().is_empty());
    edit(cx, &t, "r.yml", Edit::Url("grpc://127.0.0.1:2".into()));
    note(cx, &t, "r.yml");
    let state = t.model.read_with(cx, |m, _| m.state().clone());
    assert!(
        matches!(&state, SchemaState::Failed { message } if message == URL_CHANGED),
        "{state:?}"
    );
    assert!(!t.model.read_with(cx, |m, _| m.is_loading()));
}

fn for_send(cx: &mut TestAppContext, t: &Tab, rel: &str) -> Result<GrpcSchema, String> {
    let inputs = inputs(cx, t, rel);
    let root = t.root.clone();
    let task = t
        .model
        .update(cx, |m, cx| m.schema_for_send(&root, ip(rel), inputs, cx));
    await_task(cx, task)
}

// Awaits a background task while the foreground keeps running the model's own work.
fn await_task<T: Send + 'static>(cx: &mut TestAppContext, task: gpui_kit::Task<T>) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    cx.executor()
        .spawn(async move {
            let _ = tx.send(task.await);
        })
        .detach();
    let mut got = None;
    wait_real(cx, |_| {
        if got.is_none() {
            got = rx.try_recv().ok();
        }
        got.is_some()
    });
    got.expect("settled")
}

fn names(schema: &GrpcSchema) -> Vec<String> {
    schema.services().into_iter().map(|s| s.name).collect()
}

#[gpui_kit::test]
fn a_fresh_schema_is_handed_over_at_once(cx: &mut TestAppContext) {
    http_ready(cx);
    let t = tab(cx, "grpc://127.0.0.1:1");
    note(cx, &t, "g.yml");
    assert!(matches!(
        settled(cx, &t),
        SchemaState::Loaded { stale: false, .. }
    ));
    let schema = for_send(cx, &t, "g.yml").expect("the loaded schema");
    assert_eq!(names(&schema), ["demo.Demo"]);
    assert!(!t.model.read_with(cx, |m, _| m.is_loading()));
}

#[gpui_kit::test]
fn send_reflects_an_item_with_no_schema(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::V1);
    let t = tab(cx, &server.url);
    let schema = for_send(cx, &t, "r.yml").expect("reflected");
    assert_eq!(names(&schema), ["echo.Echo"]);
    assert!(!server.seen.paths().is_empty());
    let state = t.model.read_with(cx, |m, _| m.state().clone());
    assert!(matches!(
        state,
        SchemaState::Loaded {
            origin: SchemaOrigin::Reflection { .. },
            ..
        }
    ));
}

#[gpui_kit::test]
fn a_stale_schema_loads_again_for_send(cx: &mut TestAppContext) {
    http_ready(cx);
    let first = grpc_served(cx, Offer::V1);
    let second = grpc_served(cx, Offer::V1);
    let t = tab(cx, &first.url);
    assert!(load(cx, &t, "r.yml"));
    assert!(matches!(settled(cx, &t), SchemaState::Loaded { .. }));
    edit(cx, &t, "r.yml", Edit::Url(second.url.clone()));
    note(cx, &t, "r.yml");
    assert!(second.seen.paths().is_empty());
    for_send(cx, &t, "r.yml").expect("reflected again");
    assert!(
        !second.seen.paths().is_empty(),
        "the stale schema was not reused"
    );
}

#[gpui_kit::test]
fn send_joins_a_running_load(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::V1);
    let t = tab(cx, &server.url);
    assert!(load(cx, &t, "r.yml"));
    assert!(t.model.read_with(cx, |m, _| m.is_loading()));
    let schema = for_send(cx, &t, "r.yml").expect("the running load's schema");
    assert_eq!(names(&schema), ["echo.Echo"]);
}

#[gpui_kit::test]
fn a_failed_load_fails_the_send(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::Neither);
    let t = tab(cx, &server.url);
    let err = for_send(cx, &t, "r.yml").expect_err("no reflection");
    assert!(err.contains("reflection"), "{err}");
}

#[gpui_kit::test]
fn cancelling_the_load_fails_a_waiting_send(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = hanging(cx);
    let t = tab(cx, &server.url);
    let inputs = inputs(cx, &t, "r.yml");
    let root = t.root.clone();
    let task = t.model.update(cx, |m, cx| {
        m.schema_for_send(&root, ip("r.yml"), inputs, cx)
    });
    wait_real(cx, |_| !server.seen.paths().is_empty());
    t.model.update(cx, |m, cx| m.cancel_load(cx));
    let err = await_task(cx, task).expect_err("cancelled");
    assert_eq!(err, "the schema load was cancelled");
}
