//! Escape with focus in the sidebar cancels the active tab's running request, for every kind,
//! once the sidebar's own Escape (clearing the filter or a selection) has nothing to do.

use crate::grpc_call_tab::{act, call, phase, setup as grpc_setup};
use crate::support::*;

use apinata_app::grpc_call_model::GrpcCallPhase;
use apinata_app::request_editor::{RequestEditor, SendRequest};
use apinata_app::tab_area::SendActive;
use apinata_app::ws_model::WsPhase;
use apinata_core::Outcome;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext};
use std::time::Duration;
use wiremock::ResponseTemplate;

// Puts keyboard focus on the sidebar's tree, as clicking a row there does.
fn focus_sidebar_tree(cx: &mut TestAppContext, s: &Started) {
    let tree = s
        .shell
        .read_with(cx, |v, cx| v.sidebar().read(cx).tree().clone());
    cx.update_window(s.win, |_, w, cx| tree.update(cx, |t, cx| t.focus(w, cx)))
        .unwrap();
    frame(cx, s.win);
}

fn escape(cx: &mut TestAppContext, s: &Started) {
    cx.simulate_keystrokes(s.win, "escape");
    cx.run_until_parked();
    frame(cx, s.win);
}

/// A slow HTTP request in the active tab, sent and seen arriving at the server.
pub fn http_running(
    cx: &mut TestAppContext,
) -> (
    wiremock::MockServer,
    tempfile::TempDir,
    Started,
    Entity<RequestEditor>,
) {
    http_ready(cx);
    let slow = ResponseTemplate::new(200).set_delay(Duration::from_secs(30));
    let server = mock_server(cx, slow);
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    let ed = s
        .shell
        .read_with(cx, |v, cx| v.tab_area().read(cx).editor(tab).cloned())
        .expect("a request editor");
    cx.update_window(s.win, |_, w, cx| {
        ed.update(cx, |e, cx| e.send(&SendRequest, w, cx))
    })
    .unwrap();
    wait_real(cx, |cx| served(cx, &server).len() == 1);
    frame(cx, s.win);
    (server, col, s, ed)
}

#[gpui_kit::test]
fn escape_in_the_sidebar_cancels_a_running_http_request(cx: &mut TestAppContext) {
    let (_server, _col, s, ed) = http_running(cx);
    focus_sidebar_tree(cx, &s);
    escape(cx, &s);
    let model = ed.read_with(cx, |e, _| e.send_model().clone());
    assert_eq!(finished(cx, &model).outcome, Outcome::Cancelled);
}

#[gpui_kit::test]
fn escape_in_the_sidebar_cancels_a_running_grpc_call(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = grpc_setup(cx, "bidi.yml");
    let m = call(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == GrpcCallPhase::Open);
    focus_sidebar_tree(cx, &s);
    escape(cx, &s);
    wait_real(cx, |cx| {
        matches!(phase(cx, &m), GrpcCallPhase::Ended { status: 1, .. })
    });
}

#[gpui_kit::test]
fn escape_in_the_sidebar_disconnects_a_websocket(cx: &mut TestAppContext) {
    http_ready(cx);
    let peer = ws_scripted(cx, ws_script::Script::open(ws_script::Then::Echo));
    let col = ws_collection(&peer.ws("/ws"));
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("echo.yml"), true, cx))
            .expect("a request");
    frame(cx, s.win);
    let m = s.shell.read_with(cx, |v, cx| {
        let ed = v.tab_area().read(cx).editor(tab).expect("an editor");
        ed.read(cx).ws_model().clone()
    });
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| *m.phase() == WsPhase::Open));
    focus_sidebar_tree(cx, &s);
    escape(cx, &s);
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_live()));
}

// The sidebar keeps its own Escape: a typed filter is cleared first and the request runs on;
// the Escape after that hands focus to the tree, and only the next one cancels.
#[gpui_kit::test]
fn the_sidebar_filter_takes_escape_before_the_request(cx: &mut TestAppContext) {
    let (_server, _col, s, ed) = http_running(cx);
    let filter = s
        .shell
        .read_with(cx, |v, cx| v.sidebar().read(cx).filter().clone());
    cx.update_window(s.win, |_, w, cx| filter.update(cx, |i, cx| i.focus(w, cx)))
        .unwrap();
    cx.update_window(s.win, |_, w, cx| w.input("zz", cx))
        .unwrap();
    frame(cx, s.win);
    let sending =
        |cx: &mut TestAppContext| ed.read_with(cx, |e, cx| e.send_model().read(cx).is_sending());
    escape(cx, &s);
    assert_eq!(filter.read_with(cx, |i, _| i.value().to_string()), "");
    assert!(sending(cx), "the filter took the first Escape");
    escape(cx, &s);
    let in_filter = cx
        .update_window(s.win, |_, w, cx| filter.focus_handle(cx).is_focused(w))
        .unwrap();
    assert!(!in_filter, "the second Escape left the filter for the tree");
    assert!(sending(cx), "the empty filter's Escape only moved focus");
    escape(cx, &s);
    let model = ed.read_with(cx, |e, _| e.send_model().clone());
    assert_eq!(finished(cx, &model).outcome, Outcome::Cancelled);
}
