//! How a Socket.IO session's end reads: a refused namespace fails with the server's message, a
//! disconnect keeps its reason, and a plain WebSocket close is unchanged.

use crate::sio_connect::{connect_open, phase, sio_live};
use crate::support::*;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::ws_model::{WsModel, WsPhase, badge};
use apinata_core::{
    ClosedBy, SioDisconnect, SioMessage, WsBatch, WsDirection, WsEvent, WsEventKind,
};
use gpui_kit::{AppContext as _, TestAppContext};
use std::time::SystemTime;

fn info(seq: u64, kind: WsEventKind, data: &str) -> WsEvent {
    WsEvent::new(
        seq,
        SystemTime::now(),
        WsDirection::Info,
        kind,
        data.into(),
        0,
        false,
    )
}

fn closed(seq: u64, by: ClosedBy) -> WsEvent {
    let kind = WsEventKind::Closed {
        code: Some(1000),
        reason: String::new(),
        by,
    };
    info(seq, kind, "")
}

fn absorbed(cx: &mut TestAppContext, events: Vec<WsEvent>) -> WsPhase {
    let col = sio_collection("http://127.0.0.1:9");
    let (_state, ws, _root) = open_dir(cx, &col);
    let model = cx.new(|_| WsModel::new(ws));
    model.update(cx, |m, cx| m.absorb(&WsBatch::new(events, 0), cx));
    phase(cx, &model)
}

#[gpui_kit::test]
fn a_connect_error_then_close_is_a_failure(cx: &mut TestAppContext) {
    let refused = WsEventKind::ConnectError {
        message: "bad token".into(),
    };
    let got = absorbed(cx, vec![info(0, refused, ""), closed(1, ClosedBy::Client)]);
    assert_eq!(got, WsPhase::Failed("bad token".into()));
    assert_eq!(badge(&got), "Failed: bad token");
}

#[gpui_kit::test]
fn a_disconnect_then_close_keeps_its_reason(cx: &mut TestAppContext) {
    let row = WsEventKind::Disconnected {
        reason: SioDisconnect::PingTimeout,
    };
    let got = absorbed(cx, vec![info(0, row, ""), closed(1, ClosedBy::Server)]);
    assert_eq!(got, WsPhase::Disconnected(SioDisconnect::PingTimeout));
    assert_eq!(badge(&got), "Disconnected: ping timeout");
    let server = WsPhase::Disconnected(SioDisconnect::ServerDisconnect);
    assert_eq!(badge(&server), "Disconnected by server");
    let client = WsPhase::Disconnected(SioDisconnect::ClientDisconnect);
    assert_eq!(badge(&client), "Disconnected");
}

#[gpui_kit::test]
fn a_plain_close_is_unchanged(cx: &mut TestAppContext) {
    let got = absorbed(cx, vec![closed(0, ClosedBy::Server)]);
    assert!(
        matches!(
            got,
            WsPhase::Closed {
                code: Some(1000),
                ..
            }
        ),
        "{got:?}"
    );
}

#[gpui_kit::test]
fn a_refused_connect_fails_with_the_servers_message(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    let command = Command::Edit {
        target: Target::Request(ip("chat.yml")),
        edit: Edit::SioConnectAuth(Some("{\"token\": \"nope\"}".into())),
    };
    l.ws.update(cx, |w, cx| w.send(&l.root, command, cx));
    cx.run_until_parked();
    assert!(
        l.model
            .update(cx, |m, cx| m.connect_sio(&l.root, ip("chat.yml"), cx))
    );
    wait_real(cx, |cx| matches!(phase(cx, &l.model), WsPhase::Failed(_)));
    assert_eq!(phase(cx, &l.model), WsPhase::Failed("bad token".into()));
}

#[gpui_kit::test]
fn server_and_client_disconnects_end_as_disconnected(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    let command = Command::Edit {
        target: Target::Request(ip("chat.yml")),
        edit: Edit::SioMessages(vec![SioMessage::new("bye", "bye", "[]")]),
    };
    l.ws.update(cx, |w, cx| w.send(&l.root, command, cx));
    cx.run_until_parked();
    connect_open(cx, &l);
    l.model
        .update(cx, |m, cx| m.emit(&l.root, ip("chat.yml"), 0, cx));
    wait_real(cx, |cx| {
        phase(cx, &l.model) == WsPhase::Disconnected(SioDisconnect::ServerDisconnect)
    });
    connect_open(cx, &l);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| {
        phase(cx, &l.model) == WsPhase::Disconnected(SioDisconnect::ClientDisconnect)
    });
}
