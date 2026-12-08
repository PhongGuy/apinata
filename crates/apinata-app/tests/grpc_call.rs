//! A tab's gRPC call: unary and server-streaming calls, their status, cancel and failures.

use crate::common::reflection_server::{RefServer, spawn};
use crate::support::*;

use apinata_app::grpc_call_model::{
    GrpcCallModel, GrpcCallPhase, NO_MESSAGE, call_badge, call_deadline,
};
use apinata_app::grpc_model::GrpcModel;
use apinata_app::workspace::Workspace;
use apinata_core::{GrpcEventKind, GrpcMethodType};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::PathBuf;
use std::time::Duration;
use tempfile::TempDir;

pub(crate) struct Call {
    _col: TempDir,
    _state: TempDir,
    // Read by the later call tests that share this setup.
    #[allow(dead_code)]
    pub ws: Entity<Workspace>,
    pub root: PathBuf,
    pub model: Entity<GrpcCallModel>,
}

// The caller runs `http_ready` first.
pub(crate) fn call_tab(cx: &mut TestAppContext, url: &str) -> Call {
    let col = echo_collection(url);
    let (state, ws, root) = open_dir(cx, &col);
    let schema = cx.new(|_| GrpcModel::new(ws.clone()));
    let model = cx.new(|_| GrpcCallModel::new(ws.clone(), schema));
    Call {
        _col: col,
        _state: state,
        ws,
        root,
        model,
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
