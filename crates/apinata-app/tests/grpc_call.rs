//! A tab's gRPC call: unary and server-streaming calls, their status, cancel and failures.

use crate::common::grpc_server::{Seen, echo_descriptor_set, route};
use crate::common::reflection_server::{RefServer, V1, spawn};
use crate::support::*;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::grpc_call_model::{
    GrpcCallModel, GrpcCallPhase, NO_MESSAGE, call_badge, call_deadline,
};
use apinata_app::grpc_model::{GrpcModel, SchemaInputs};
use apinata_app::workspace::Workspace;
use apinata_core::{GrpcEventKind, GrpcMethodType};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tower::Service as _;

pub(crate) struct Call {
    _col: TempDir,
    _state: TempDir,
    pub ws: Entity<Workspace>,
    pub root: PathBuf,
    pub model: Entity<GrpcCallModel>,
    pub schema: Entity<GrpcModel>,
}

// The caller runs `http_ready` first.
pub(crate) fn call_tab(cx: &mut TestAppContext, url: &str) -> Call {
    let col = echo_collection(url);
    let (state, ws, root) = open_dir(cx, &col);
    let schema = cx.new(|_| GrpcModel::new(ws.clone()));
    let model = cx.new(|_| GrpcCallModel::new(ws.clone(), schema.clone()));
    Call {
        _col: col,
        _state: state,
        ws,
        root,
        model,
        schema,
    }
}

pub(crate) fn start(cx: &mut TestAppContext, t: &Call, rel: &str) -> bool {
    let root = t.root.clone();
    t.model.update(cx, |m, cx| m.start(&root, ip(rel), cx))
}

pub(crate) fn phase(cx: &mut TestAppContext, t: &Call) -> GrpcCallPhase {
    t.model.read_with(cx, |m, _| m.phase().clone())
}

pub(crate) fn wait_phase(cx: &mut TestAppContext, t: &Call, ok: impl Fn(&GrpcCallPhase) -> bool) {
    wait_real(cx, |cx| {
        ok(&t.model.read_with(cx, |m, _| m.phase().clone()))
    });
}

pub(crate) fn settled(cx: &mut TestAppContext, t: &Call) -> GrpcCallPhase {
    wait_real(cx, |cx| !t.model.read_with(cx, |m, _| m.is_live()));
    phase(cx, t)
}

/// The data of every logged event of `kind`'s shape, oldest first.
pub(crate) fn data_of(cx: &mut TestAppContext, t: &Call, received: bool) -> Vec<String> {
    t.model.read_with(cx, |m, _| {
        m.log()
            .events()
            .filter(|e| match e.kind {
                GrpcEventKind::Received => received,
                GrpcEventKind::Sent { .. } => !received,
                _ => false,
            })
            .map(|e| e.data.clone())
            .collect()
    })
}

#[gpui_kit::test]
fn a_unary_call_logs_its_message_and_reply_and_ends_ok(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "unary.yml"));
    assert!(!start(cx, &t, "unary.yml"), "one call per tab");
    let end = settled(cx, &t);
    assert_eq!(
        end,
        GrpcCallPhase::Ended {
            status: 0,
            message: String::new()
        }
    );
    assert_eq!(data_of(cx, &t, false).len(), 1);
    let got = data_of(cx, &t, true);
    assert_eq!(got.len(), 1);
    assert!(got[0].contains("hi"), "{got:?}");
    assert_eq!(
        t.model.read_with(cx, |m, _| m.call_kind()),
        Some(GrpcMethodType::Unary)
    );
}

#[gpui_kit::test]
fn a_server_stream_logs_each_reply(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "stream.yml"));
    assert!(matches!(
        settled(cx, &t),
        GrpcCallPhase::Ended { status: 0, .. }
    ));
    let got = data_of(cx, &t, true);
    assert_eq!(got.len(), 3, "{got:?}");
    for (i, d) in got.iter().enumerate() {
        assert!(d.contains(&format!("t{i}")), "{got:?}");
    }
}

#[gpui_kit::test]
fn a_failing_unary_ends_with_its_status_and_trailers(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "fail.yml"));
    let end = settled(cx, &t);
    assert_eq!(
        end,
        GrpcCallPhase::Ended {
            status: 5,
            message: "no such thing".into()
        }
    );
    let trailers = t.model.read_with(cx, |m, _| {
        m.log().events().find_map(|e| match &e.kind {
            GrpcEventKind::Trailers { metadata, .. } => Some(metadata.clone()),
            _ => None,
        })
    });
    let trailers = trailers.expect("a Trailers row");
    assert!(
        trailers.iter().any(|(n, v)| n == "x-why" && v == "gone"),
        "{trailers:?}"
    );
}

#[test]
fn only_a_unary_call_takes_the_request_timeout() {
    let t = Some(Duration::from_secs(5));
    assert_eq!(call_deadline(GrpcMethodType::Unary, t), t);
    for kind in [
        GrpcMethodType::ServerStreaming,
        GrpcMethodType::ClientStreaming,
        GrpcMethodType::BidiStreaming,
    ] {
        assert_eq!(call_deadline(kind, t), None);
    }
    assert_eq!(call_deadline(GrpcMethodType::Unary, None), None);
}

#[test]
fn badges_name_the_phase_and_status() {
    assert_eq!(call_badge(&GrpcCallPhase::Idle), "Not sent");
    assert_eq!(call_badge(&GrpcCallPhase::Starting), "Starting");
    assert_eq!(
        call_badge(&GrpcCallPhase::HalfClosed),
        "Waiting for the reply"
    );
    let ok = GrpcCallPhase::Ended {
        status: 0,
        message: String::new(),
    };
    assert_eq!(call_badge(&ok), "OK");
    let nf = GrpcCallPhase::Ended {
        status: 5,
        message: "no such thing".into(),
    };
    assert_eq!(call_badge(&nf), "NOT_FOUND: no such thing");
    assert_eq!(
        call_badge(&GrpcCallPhase::Failed("down".into())),
        "Failed: down"
    );
}

#[gpui_kit::test]
fn cancel_ends_a_live_call_cancelled(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "sleep.yml"));
    wait_phase(cx, &t, |p| {
        matches!(p, GrpcCallPhase::Open | GrpcCallPhase::HalfClosed)
    });
    wait_real(cx, |_| !server.seen.all().is_empty());
    t.model.update(cx, |m, cx| m.cancel(cx));
    assert!(matches!(
        settled(cx, &t),
        GrpcCallPhase::Ended { status: 1, .. }
    ));
}

fn hanging(cx: &mut TestAppContext) -> RefServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(spawn(|_req: hyper::Request<hyper::body::Incoming>| {
        std::future::pending::<Result<http::Response<tonic::body::Body>, std::convert::Infallible>>(
        )
    }))
}

#[gpui_kit::test]
fn cancel_while_starting_returns_to_idle_and_nothing_lands(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = hanging(cx);
    let t = call_tab(cx, &server.url);
    assert!(start(cx, &t, "reflect.yml"));
    assert_eq!(phase(cx, &t), GrpcCallPhase::Starting);
    wait_real(cx, |_| !server.seen.paths().is_empty());
    t.model.update(cx, |m, cx| m.cancel(cx));
    assert_eq!(phase(cx, &t), GrpcCallPhase::Idle);
    for _ in 0..10 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(phase(cx, &t), GrpcCallPhase::Idle);
    assert_eq!(t.model.read_with(cx, |m, _| m.log().events().len()), 0);
}

#[gpui_kit::test]
fn an_unreachable_server_fails_with_a_reason(cx: &mut TestAppContext) {
    http_ready(cx);
    let t = call_tab(cx, "grpc://127.0.0.1:1");
    assert!(start(cx, &t, "unary.yml"));
    let GrpcCallPhase::Failed(reason) = settled(cx, &t) else {
        panic!("{:?}", phase(cx, &t))
    };
    assert!(!reason.is_empty());
}

#[gpui_kit::test]
fn a_method_the_schema_lacks_fails_before_sending(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "nope.yml"));
    let GrpcCallPhase::Failed(reason) = settled(cx, &t) else {
        panic!("{:?}", phase(cx, &t))
    };
    assert!(reason.contains("Nope"), "{reason}");
    assert!(server.seen.all().is_empty(), "nothing reached the server");
}

#[gpui_kit::test]
fn blank_messages_send_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "blank.yml"));
    assert_eq!(settled(cx, &t), GrpcCallPhase::Failed(NO_MESSAGE.into()));
    assert!(server.seen.all().is_empty());
}

// Serves the echo calls, but holds every reflection until `open` is set.
fn gated_echo(cx: &mut TestAppContext, open: Arc<AtomicBool>) -> RefServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let set: &'static [u8] = Box::leak(echo_descriptor_set().into_boxed_slice());
    let v1 = tonic_reflection::server::Builder::configure()
        .register_encoded_file_descriptor_set(set)
        .build_v1()
        .expect("v1");
    handle.block_on(spawn(move |req: hyper::Request<hyper::body::Incoming>| {
        let (mut v1, open) = (v1.clone(), Arc::clone(&open));
        async move {
            if req.uri().path() != V1 {
                return route(req, Seen::default()).await;
            }
            while !open.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            v1.call(req).await
        }
    }))
}

fn url_of(cx: &mut TestAppContext, t: &Call, rel: &str) -> String {
    t.ws.read_with(cx, |w, cx| {
        let s = w.snapshot(&t.root, cx).expect("open");
        SchemaInputs::of(&s, &ip(rel)).expect("a gRPC item").url
    })
}

#[gpui_kit::test]
fn a_url_edit_while_starting_leaves_the_call_on_the_url_sent(cx: &mut TestAppContext) {
    http_ready(cx);
    let first_open = Arc::new(AtomicBool::new(false));
    let first = gated_echo(cx, Arc::clone(&first_open));
    let other = gated_echo(cx, Arc::new(AtomicBool::new(true)));
    let t = call_tab(cx, &first.url);
    assert!(start(cx, &t, "reflect.yml"));
    wait_real(cx, |_| first.seen.paths().iter().any(|p| p == V1));
    let root = t.root.clone();
    t.ws.update(cx, |w, cx| {
        w.send(&root, edit_url("reflect.yml", &other.url), cx)
    });
    wait_real(cx, |cx| url_of(cx, &t, "reflect.yml") == other.url);
    assert_eq!(phase(cx, &t), GrpcCallPhase::Starting);
    first_open.store(true, Ordering::SeqCst);
    let end = settled(cx, &t);
    assert!(
        matches!(end, GrpcCallPhase::Ended { status: 0, .. }),
        "{end:?}"
    );
    assert!(
        first.seen.paths().iter().any(|p| p == "/echo.Echo/Unary"),
        "{:?}",
        first.seen.paths()
    );
    assert!(other.seen.paths().is_empty(), "{:?}", other.seen.paths());
}

#[gpui_kit::test]
fn a_proto_change_while_a_send_waits_follows_the_reload(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    std::fs::write(t.root.join("protos/echo2.proto"), ECHO_PROTO).unwrap();
    let root = t.root.clone();
    let mut inputs = t.ws.read_with(cx, |w, cx| {
        let s = w.snapshot(&root, cx).expect("open");
        SchemaInputs::of(&s, &ip("unary.yml")).expect("a gRPC item")
    });
    // The send joins the first compile; the edit and its note then replace that compile.
    assert!(start(cx, &t, "unary.yml"));
    let proto = Edit::GrpcProtoPath(Some("protos/echo2.proto".into()));
    let command = Command::Edit {
        target: Target::Request(ip("unary.yml")),
        edit: proto,
    };
    t.ws.update(cx, |w, cx| w.send(&root, command, cx));
    inputs.proto_path = Some("protos/echo2.proto".into());
    t.schema.update(cx, |m, cx| {
        m.note_inputs(&root, ip("unary.yml"), inputs, cx)
    });
    let end = settled(cx, &t);
    assert_eq!(
        end,
        GrpcCallPhase::Ended {
            status: 0,
            message: String::new()
        }
    );
    let got = data_of(cx, &t, true);
    assert!(got.len() == 1 && got[0].contains("hi"), "{got:?}");
}

// The single Error row a start that never opened a call leaves, with its whole reason.
fn failure_rows(cx: &mut TestAppContext, t: &Call) -> Vec<String> {
    t.model.read_with(cx, |m, _| {
        m.log()
            .events()
            .map(|e| match e.kind {
                GrpcEventKind::Error => e.data.clone(),
                _ => format!("unexpected {:?}", e.kind),
            })
            .collect()
    })
}

#[gpui_kit::test]
fn a_start_that_cannot_reach_the_server_logs_its_reason(cx: &mut TestAppContext) {
    http_ready(cx);
    let t = call_tab(cx, "grpc://127.0.0.1:1");
    // With no proto file the schema comes from the server, so the start itself fails.
    assert!(start(cx, &t, "reflect.yml"));
    let GrpcCallPhase::Failed(reason) = settled(cx, &t) else {
        panic!("{:?}", phase(cx, &t))
    };
    assert_eq!(failure_rows(cx, &t), vec![reason]);
}

#[gpui_kit::test]
fn a_start_for_an_unknown_method_logs_its_reason(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "nope.yml"));
    let GrpcCallPhase::Failed(reason) = settled(cx, &t) else {
        panic!("{:?}", phase(cx, &t))
    };
    assert_eq!(failure_rows(cx, &t), vec![reason]);
}

#[gpui_kit::test]
fn a_start_with_only_blank_messages_logs_why(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "blank.yml"));
    settled(cx, &t);
    assert_eq!(failure_rows(cx, &t), vec![NO_MESSAGE.to_owned()]);
}

#[gpui_kit::test]
fn a_retry_after_a_failed_start_drops_the_old_row(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    assert!(start(cx, &t, "blank.yml"));
    settled(cx, &t);
    assert!(start(cx, &t, "unary.yml"));
    assert!(matches!(
        settled(cx, &t),
        GrpcCallPhase::Ended { status: 0, .. }
    ));
    let errors = t.model.read_with(cx, |m, _| {
        m.log()
            .events()
            .filter(|e| e.kind == GrpcEventKind::Error)
            .count()
    });
    assert_eq!(errors, 0);
}
