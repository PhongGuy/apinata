//! Closing a session tab ends what it has not opened or called yet and leaves the rest to its
//! drop. Each test holds the tab's model, as a drawn frame does until the next draw.

use crate::common::reflection_server::Offer;
use crate::mcp_launch_connect::settle_real;
use crate::planning_close::{Close, close};
use crate::support::ws_script::{Script, Then};
use crate::support::*;

use std::sync::atomic::Ordering;

use apinata_app::grpc_call_model::GrpcCallPhase;
use apinata_app::grpc_model::SchemaInputs;
use apinata_app::mcp_launch::CANCEL;
use apinata_app::mcp_model::{McpCallOutcome, McpListing, McpModel, McpPhase};
use apinata_app::request_editor::RequestEditor;
use apinata_app::ws_model::WsPhase;
use apinata_core::McpEventKind;
use gpui_kit::{Entity, TestAppContext};

fn opened(cx: &mut TestAppContext, s: &Started, rel: &str) -> Entity<RequestEditor> {
    let tab = open_tab(cx, &s.ws, &s.root, rel);
    frame(cx, s.win);
    editor_of(cx, s, tab)
}

#[gpui_kit::test]
fn closing_a_websocket_tab_while_it_connects_opens_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(Then::Echo));
    let col = ws_collection(&peer.ws("/ws"));
    let s = started(cx, &col);
    let model = opened(cx, &s, "echo.yml").read_with(cx, |e, _| e.ws_model().clone());
    assert!(model.update(cx, |m, cx| m.connect(&s.root, ip("echo.yml"), cx)));
    close(cx, &s, Close::Tab);
    assert_eq!(model.read_with(cx, |m, _| m.phase().clone()), WsPhase::Idle);
    settle_real(cx);
    assert_eq!(peer.seen.lines(), Vec::<String>::new());
}

#[gpui_kit::test]
fn closing_a_socketio_tab_while_it_connects_opens_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(Then::Echo));
    let col = sio_collection(&peer.http(""));
    let s = started(cx, &col);
    let model = opened(cx, &s, "chat.yml").read_with(cx, |e, _| e.ws_model().clone());
    assert!(model.update(cx, |m, cx| m.connect_sio(&s.root, ip("chat.yml"), cx)));
    close(cx, &s, Close::Tab);
    assert_eq!(model.read_with(cx, |m, _| m.phase().clone()), WsPhase::Idle);
    settle_real(cx);
    assert_eq!(peer.seen.lines(), Vec::<String>::new());
}

#[gpui_kit::test]
fn closing_a_tab_leaves_its_open_websocket_to_the_drop(cx: &mut TestAppContext) {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(Then::Echo));
    let col = ws_collection(&peer.ws("/ws"));
    let s = started(cx, &col);
    let model = opened(cx, &s, "echo.yml").read_with(cx, |e, _| e.ws_model().clone());
    assert!(model.update(cx, |m, cx| m.connect(&s.root, ip("echo.yml"), cx)));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| *m.phase() == WsPhase::Open)
    });
    close(cx, &s, Close::Tab);
    settle_real(cx);
    assert_eq!(model.read_with(cx, |m, _| m.phase().clone()), WsPhase::Open);
}

fn mcp_phase(cx: &mut TestAppContext, model: &Entity<McpModel>) -> McpPhase {
    model.read_with(cx, |m, _| m.phase().clone())
}

/// The fixture, a started app over `tools.yml` pointing at it, and the tab's model, idle.
fn mcp_tab(
    cx: &mut TestAppContext,
) -> (
    mcp_fixture::McpServer,
    tempfile::TempDir,
    Started,
    Entity<McpModel>,
) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let model = opened(cx, &s, "tools.yml").read_with(cx, |e, _| e.mcp_model().clone());
    (server, col, s, model)
}

/// Opens the session and starts a call of `slow`, which the server holds until it is cancelled.
fn call_slow(cx: &mut TestAppContext, s: &Started, model: &Entity<McpModel>) {
    assert!(model.update(cx, |m, cx| m.connect(&s.root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| {
            *m.phase() == McpPhase::Open && !m.tools().is_empty()
        })
    });
    model.update(cx, |m, cx| {
        m.select_tool("slow", cx);
        assert!(m.call(&s.root, ip("tools.yml"), cx));
    });
}

#[gpui_kit::test]
fn closing_an_mcp_tab_while_it_connects_opens_nothing(cx: &mut TestAppContext) {
    let (server, _col, s, model) = mcp_tab(cx);
    assert!(model.update(cx, |m, cx| m.connect(&s.root, ip("tools.yml"), cx)));
    close(cx, &s, Close::Tab);
    assert_eq!(mcp_phase(cx, &model), McpPhase::Idle);
    settle_real(cx);
    assert!(server.seen.client_capabilities.lock().unwrap().is_none());
}

#[gpui_kit::test]
fn closing_an_mcp_tab_that_waits_for_approval_starts_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let marker = spot.path().join("pid");
    let col = stdio_collection(&marker, &[]);
    let s = started(cx, &col);
    let model = opened(cx, &s, "local.yml").read_with(cx, |e, _| e.mcp_model().clone());
    assert!(model.update(cx, |m, cx| m.connect(&s.root, ip("local.yml"), cx)));
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, CANCEL)
    });
    assert_eq!(mcp_phase(cx, &model), McpPhase::Approving);
    close(cx, &s, Close::Tab);
    assert_eq!(mcp_phase(cx, &model), McpPhase::Idle);
    settle_real(cx);
    frame(cx, s.win);
    assert!(!present(cx, s.win, CANCEL), "its question goes with it");
    assert!(!marker.exists(), "the command ran");
}

#[gpui_kit::test]
fn closing_an_mcp_tab_drops_a_call_that_is_not_sent_yet(cx: &mut TestAppContext) {
    let (server, _col, s, model) = mcp_tab(cx);
    call_slow(cx, &s, &model);
    close(cx, &s, Close::Tab);
    assert!(!model.read_with(cx, |m, _| m.is_calling()));
    settle_real(cx);
    assert_eq!(server.seen.waiting.load(Ordering::SeqCst), 0);
    assert_eq!(mcp_phase(cx, &model), McpPhase::Open);
}

/// The call before it was sent, which must not make the prompt count as sent too.
#[gpui_kit::test]
fn closing_an_mcp_tab_drops_an_unsent_prompt_after_a_finished_call(cx: &mut TestAppContext) {
    let (_server, _col, s, model) = mcp_tab(cx);
    assert!(model.update(cx, |m, cx| m.connect(&s.root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| {
            !m.tools().is_empty() && matches!(m.prompts(), McpListing::Listed(_))
        })
    });
    model.update(cx, |m, cx| {
        m.select_tool("whoami", cx);
        assert!(m.call(&s.root, ip("tools.yml"), cx));
    });
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_calling()));
    let last = model.read_with(cx, |m, _| m.last_call().cloned());
    assert!(
        matches!(last, Some(McpCallOutcome::Done { .. })),
        "{last:?}"
    );
    model.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "rust".into(), cx);
        assert!(m.get_prompt(&s.root, ip("tools.yml"), cx));
    });
    close(cx, &s, Close::Tab);
    assert!(!model.read_with(cx, |m, _| m.is_calling()));
    settle_real(cx);
    let get = McpEventKind::Sent {
        method: Some("prompts/get".into()),
    };
    assert!(!model.read_with(cx, |m, _| m.log().events().any(|e| e.kind == get)));
    assert_eq!(mcp_phase(cx, &model), McpPhase::Open);
}

#[gpui_kit::test]
fn closing_an_mcp_tab_leaves_a_sent_call_to_the_drop(cx: &mut TestAppContext) {
    let (server, _col, s, model) = mcp_tab(cx);
    call_slow(cx, &s, &model);
    wait_real(cx, |_| server.seen.waiting.load(Ordering::SeqCst) == 1);
    close(cx, &s, Close::Tab);
    settle_real(cx);
    assert!(model.read_with(cx, |m, _| m.is_calling()));
    assert!(!server.seen.cancelled.load(Ordering::SeqCst));
}

#[gpui_kit::test]
fn closing_a_grpc_tab_while_its_call_starts_calls_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let col = echo_collection(&server.url(false));
    let s = started(cx, &col);
    let model = opened(cx, &s, "unary.yml").read_with(cx, |e, _| e.grpc_call().clone());
    assert!(model.update(cx, |m, cx| m.start(&s.root, ip("unary.yml"), cx)));
    close(cx, &s, Close::Tab);
    let phase = model.read_with(cx, |m, _| m.phase().clone());
    assert_eq!(phase, GrpcCallPhase::Idle);
    settle_real(cx);
    assert!(server.seen.all().is_empty());
}

#[gpui_kit::test]
fn closing_a_grpc_tab_drops_the_reflection_its_call_waits_for(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::V1);
    let col = echo_collection(&server.url);
    let s = started(cx, &col);
    let (call, schema) = opened(cx, &s, "reflect.yml")
        .read_with(cx, |e, _| (e.grpc_call().clone(), e.grpc_model().clone()));
    assert!(call.update(cx, |m, cx| m.start(&s.root, ip("reflect.yml"), cx)));
    assert!(schema.read_with(cx, |m, _| m.is_loading()));
    close(cx, &s, Close::Tab);
    let phase = call.read_with(cx, |m, _| m.phase().clone());
    assert_eq!(phase, GrpcCallPhase::Idle);
    assert!(!schema.read_with(cx, |m, _| m.is_loading()));
    settle_real(cx);
    assert!(server.seen.paths().is_empty());
}

#[gpui_kit::test]
fn closing_a_grpc_tab_drops_a_reflection_asked_for_by_itself(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_served(cx, Offer::V1);
    let col = echo_collection(&server.url);
    let s = started(cx, &col);
    let schema = opened(cx, &s, "reflect.yml").read_with(cx, |e, _| e.grpc_model().clone());
    let inputs = SchemaInputs::of(&ws_snap(cx, &s.ws, &s.root), &ip("reflect.yml")).unwrap();
    assert!(schema.update(cx, |m, cx| m.load(&s.root, ip("reflect.yml"), inputs, cx)));
    close(cx, &s, Close::Tab);
    assert!(!schema.read_with(cx, |m, _| m.is_loading()));
    settle_real(cx);
    assert!(server.seen.paths().is_empty());
}
