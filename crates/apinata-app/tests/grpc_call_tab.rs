//! The gRPC tab end to end: Send and Start, Cancel and Escape, the log pane, the request
//! timeout, and closing the tab.

use crate::support::*;

use apinata_app::app::AppState;
use apinata_app::grpc_call_model::{GrpcCallModel, GrpcCallPhase};
use apinata_app::request_editor::Section;
use apinata_app::request_editor::{CancelRequest, RequestEditor};
use apinata_app::settings::Settings;
use apinata_app::tab_area::{SendActive, TabArea};
use apinata_app::tabs::TabId;
use apinata_core::GrpcEventKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Context, Entity, TestAppContext, Window};
use std::time::Duration;
use tempfile::TempDir;

pub(crate) fn setup(
    cx: &mut TestAppContext,
    rel: &str,
) -> (
    crate::common::grpc_server::GrpcServer,
    TempDir,
    Started,
    TabId,
) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let col = echo_collection(&server.url(false));
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip(rel), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (server, col, s, tab)
}

pub(crate) fn editor(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    })
}

pub(crate) fn call(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<GrpcCallModel> {
    let e = editor(cx, s, tab);
    cx.read(|app| e.read(app).grpc_call().clone())
}

pub(crate) fn act(
    cx: &mut TestAppContext,
    s: &Started,
    f: impl FnOnce(&mut TabArea, &mut Window, &mut Context<TabArea>),
) {
    let area = cx.read(|cx| s.shell.read(cx).tab_area().clone());
    cx.update_window(s.win, |_, w, cx| area.update(cx, |a, cx| f(a, w, cx)))
        .unwrap();
    cx.run_until_parked();
}

pub(crate) fn phase(cx: &mut TestAppContext, m: &Entity<GrpcCallModel>) -> GrpcCallPhase {
    m.read_with(cx, |m, _| m.phase().clone())
}

fn set(cx: &mut TestAppContext, f: impl FnOnce(&mut Settings)) {
    cx.update(|cx| {
        let s = cx.global::<AppState>().settings.clone();
        s.update(cx, |p, cx| p.update(cx, f));
    });
    cx.run_until_parked();
}

// The label the element with `id` carries in the next frame.
fn label(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Option<String> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn ctrl_enter_sends_a_unary_call_into_the_log_pane(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx, "unary.yml");
    assert!(shown(cx, s.win, "grpc-send"));
    assert!(
        shown(cx, s.win, "grpc-log-badge"),
        "the log pane replaces the HTTP response"
    );
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| {
        matches!(phase(cx, &m), GrpcCallPhase::Ended { status: 0, .. })
    });
    frame(cx, s.win);
    assert!(shown(cx, s.win, ("grpc-row", 0usize)));
    assert!(
        shown(cx, s.win, "grpc-send"),
        "Send is back once the call ended"
    );
}

#[gpui_kit::test]
fn a_failed_start_shows_its_reason_in_the_log_badge(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = echo_collection("grpc://127.0.0.1:1");
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("unary.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| matches!(phase(cx, &m), GrpcCallPhase::Failed(_)));
    let badge = label(cx, &s, "grpc-log-badge").unwrap_or_default();
    assert!(badge.starts_with("Failed: "), "{badge}");
    assert!(badge.len() > "Failed: ".len(), "{badge}");
    assert!(
        shown(cx, s.win, "grpc-send"),
        "Send is back after a failed start"
    );
}

#[gpui_kit::test]
fn a_stream_tab_starts_then_cancel_ends_it(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx, "bidi.yml");
    assert!(shown(cx, s.win, "grpc-start"));
    assert!(!shown(cx, s.win, "grpc-send"));
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == GrpcCallPhase::Open);
    frame(cx, s.win);
    assert!(shown(cx, s.win, "grpc-cancel"));
    assert!(shown(cx, s.win, "grpc-log-end-stream"));
    let e = editor(cx, &s, tab);
    assert!(cx.read(|app| e.read(app).session_live(app)));
    act(cx, &s, |a, w, cx| a.cancel_active(&CancelRequest, w, cx));
    wait_real(cx, |cx| {
        matches!(phase(cx, &m), GrpcCallPhase::Ended { status: 1, .. })
    });
    assert!(
        !e.update(cx, |e, cx| e.cancel_running(cx)),
        "nothing left to cancel"
    );
}

#[gpui_kit::test]
fn a_unary_call_ends_at_the_request_timeout(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx, "sleep.yml");
    set(cx, |st| st.request_timeout_secs = 1);
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| {
        matches!(phase(cx, &m), GrpcCallPhase::Ended { status: 4, .. })
    });
}

#[gpui_kit::test]
fn a_stream_outlives_the_request_timeout(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx, "bidi.yml");
    set(cx, |st| st.request_timeout_secs = 1);
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == GrpcCallPhase::Open);
    let until = std::time::Instant::now() + Duration::from_millis(1600);
    while std::time::Instant::now() < until {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(phase(cx, &m), GrpcCallPhase::Open);
}

#[gpui_kit::test]
fn closing_the_tab_frees_the_call(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx, "bidi.yml");
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == GrpcCallPhase::Open);
    let weak = m.downgrade();
    drop(m);
    act(cx, &s, |a, w, cx| a.close(vec![tab], w, cx));
    wait_real(cx, |_| weak.upgrade().is_none());
}

#[gpui_kit::test]
fn card_sends_and_end_stream_complete_a_client_stream(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx, "client.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click(("section", Section::Messages as usize), cx)
    })
    .unwrap();
    frame(cx, s.win);
    assert!(!shown(cx, s.win, ("grpc-message-send", 0usize)));
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == GrpcCallPhase::Open);
    frame(cx, s.win);
    for (id, ix) in [("grpc-message-send", 0usize), ("grpc-message-send", 1usize)] {
        cx.update_window(s.win, |_, w, cx| w.click((id, ix), cx))
            .unwrap();
        cx.run_until_parked();
    }
    cx.update_window(s.win, |_, w, cx| w.click("grpc-log-end-stream", cx))
        .unwrap();
    wait_real(cx, |cx| {
        matches!(phase(cx, &m), GrpcCallPhase::Ended { status: 0, .. })
    });
    frame(cx, s.win);
    assert!(
        !shown(cx, s.win, ("grpc-message-send", 0usize)),
        "the cards lose Send once the stream ends"
    );
    let replies: Vec<String> = m.read_with(cx, |m, _| {
        m.log()
            .events()
            .filter(|e| e.kind == GrpcEventKind::Received)
            .map(|e| e.data.clone())
            .collect()
    });
    assert!(replies.iter().any(|d| d.contains("a,b")), "{replies:?}");
}

// Core's echo service with tonic-reflection's v1 service beside it, so a call with no proto
// file reflects the schema from the same server it then calls.
fn reflecting_echo(cx: &mut TestAppContext) -> crate::common::reflection_server::RefServer {
    use crate::common::grpc_server::{Seen, echo_descriptor_set, route};
    use crate::common::reflection_server::{V1, spawn};
    use tower::Service as _;
    let set: &'static [u8] = Box::leak(echo_descriptor_set().into_boxed_slice());
    let v1 = tonic_reflection::server::Builder::configure()
        .register_encoded_file_descriptor_set(set)
        .build_v1()
        .expect("v1");
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(spawn(move |req: hyper::Request<hyper::body::Incoming>| {
        let mut v1 = v1.clone();
        async move {
            if req.uri().path() == V1 {
                v1.call(req).await
            } else {
                route(req, Seen::default()).await
            }
        }
    }))
}

#[gpui_kit::test]
fn a_reflected_server_stream_shows_every_reply(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = reflecting_echo(cx);
    let item = echo_item(
        "Reflect",
        &server.url,
        "ServerStream",
        "server-streaming",
        "",
        &["{\"text\":\"t\",\"count\":3}"],
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("reflect.yml", &item)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| {
            w.open_item(&s.root, ip("reflect.yml"), true, cx)
        })
        .expect("opens");
    frame(cx, s.win);
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| {
        matches!(
            phase(cx, &m),
            GrpcCallPhase::Ended { .. } | GrpcCallPhase::Failed(_)
        )
    });
    assert!(
        matches!(phase(cx, &m), GrpcCallPhase::Ended { status: 0, .. }),
        "{:?}",
        phase(cx, &m)
    );
    let replies: Vec<String> = m.read_with(cx, |m, _| {
        m.log()
            .events()
            .filter(|e| e.kind == GrpcEventKind::Received)
            .map(|e| e.data.clone())
            .collect()
    });
    assert_eq!(replies.len(), 3, "{replies:?}");
    assert!(
        server
            .seen
            .paths()
            .iter()
            .any(|p| p == crate::common::reflection_server::V1)
    );
}

// The send slot's tooltip says what a click does, as its label does.
fn slot_tip(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Option<String> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.try_find(id)
            .and_then(|e| e.description().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_stream_tabs_start_button_is_named_start_in_its_tooltip(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab) = setup(cx, "bidi.yml");
    assert_eq!(slot_tip(cx, &s, "grpc-start").as_deref(), Some("Start"));
}

#[gpui_kit::test]
fn a_unary_tabs_send_button_keeps_send_in_its_tooltip(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab) = setup(cx, "unary.yml");
    assert_eq!(slot_tip(cx, &s, "grpc-send").as_deref(), Some("Send"));
}

#[gpui_kit::test]
fn a_failed_start_shows_a_row_in_the_log(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = echo_collection("grpc://127.0.0.1:1");
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| {
            w.open_item(&s.root, ip("reflect.yml"), true, cx)
        })
        .expect("opens");
    frame(cx, s.win);
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| matches!(phase(cx, &m), GrpcCallPhase::Failed(_)));
    frame(cx, s.win);
    assert!(shown(cx, s.win, ("grpc-row", 0usize)));
}
