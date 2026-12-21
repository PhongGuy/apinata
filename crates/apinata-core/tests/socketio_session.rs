//! A Socket.IO session against a real socketioxide server: emits, acks, binary events, server
//! ack requests, masking of the connect auth's echo, pings, and both disconnects.

use crate::common::ROOT;
use crate::common::bounded;
use crate::common::sio_server::{CHAT_TOKEN, SioServer, sio_server};
use crate::common::ws_peer::{Script, Then, peer};
use crate::socketio_connect::{chat_item, connect, until};
use crate::socketio_target::{SioItem, sio_item};
use apinata_core::{
    ClosedBy, ContextOptions, EmitSource, SioDisconnect, UndefinedHint, WsError, WsEvent,
    WsEventKind, WsOptions, WsSession, WsState,
};
use std::time::Duration;

async fn chat(server: &SioServer) -> (SioItem, WsSession) {
    let it = chat_item(&server.http(), CHAT_TOKEN);
    let s = connect(&it).await.expect("connects");
    (it, s)
}

fn ad_hoc(event: &str, args: &str, ack: bool) -> EmitSource {
    EmitSource::AdHoc {
        event: event.to_owned(),
        args: args.to_owned(),
        ack,
    }
}

fn named<'a>(events: &'a [WsEvent], name: &str) -> Option<&'a WsEvent> {
    events
        .iter()
        .find(|e| matches!(&e.kind, WsEventKind::Event { event, .. } if event == name))
}

#[tokio::test]
async fn emits_echo_ack_binary_and_ack_requests_against_a_real_server() {
    let server = sio_server().await;
    let (it, s) = chat(&server).await;
    let echo = bounded(s.emit(ad_hoc("echo", "[\"hi\"]", false), &it.ctx))
        .await
        .expect("echo");
    let acked = bounded(s.emit(ad_hoc("ack me", "[{\"n\":1}]", true), &it.ctx))
        .await
        .expect("ack");
    bounded(s.emit(ad_hoc("bin", "[]", false), &it.ctx))
        .await
        .expect("bin");
    bounded(s.emit(ad_hoc("ask", "[]", false), &it.ctx))
        .await
        .expect("ask");
    let events = until(&s, |e| {
        named(e, "echoed").is_some()
            && named(e, "blob").is_some()
            && named(e, "question").is_some()
            && e.iter().any(|x| matches!(x.kind, WsEventKind::Ack { .. }))
    })
    .await;
    let emitted = events.iter().find(|e| e.seq == echo).expect("emitted row");
    assert_eq!(
        emitted.kind,
        WsEventKind::Emitted {
            title: None,
            event: "echo".to_owned(),
            ack_id: None,
            warnings: Vec::new(),
        }
    );
    assert_eq!(named(&events, "echoed").expect("echoed").data, "[\"hi\"]");
    let ack = events
        .iter()
        .find(|e| matches!(e.kind, WsEventKind::Ack { .. }))
        .expect("ack");
    assert_eq!(
        ack.kind,
        WsEventKind::Ack {
            id: 0,
            of_seq: acked
        }
    );
    assert_eq!(ack.data, "[{\"n\":1}]");
    let blob = named(&events, "blob").expect("blob");
    assert!(matches!(
        &blob.kind,
        WsEventKind::Event { args_preview, attachments: 1, .. }
            if args_preview == "[{\"_binary\":true,\"size\":3},1]"
    ));
    let question = named(&events, "question").expect("question");
    assert!(matches!(
        question.kind,
        WsEventKind::Event {
            ack_requested: true,
            ..
        }
    ));
    assert_eq!(question.data, "[\"?\"]");

    bounded(s.close()).await;
    let events = s.events_since(0).events;
    let tail: Vec<&WsEventKind> = events.iter().rev().take(2).map(|e| &e.kind).collect();
    assert!(
        matches!(
            tail[..],
            [
                WsEventKind::Closed {
                    by: ClosedBy::Client,
                    ..
                },
                WsEventKind::Disconnected {
                    reason: SioDisconnect::ClientDisconnect
                }
            ]
        ),
        "{tail:?}"
    );
}

#[tokio::test]
async fn the_connect_auth_echo_is_masked_and_pings_keep_the_session_open() {
    let server = sio_server().await;
    let (_it, s) = chat(&server).await;
    let events = until(&s, |e| named(e, "welcome").is_some()).await;
    let welcome = named(&events, "welcome").expect("welcome");
    assert!(!welcome.data.contains(CHAT_TOKEN), "{}", welcome.data);
    assert!(welcome.data.contains("[redacted]"), "{}", welcome.data);
    // The server pings every 500 ms and drops a client silent for 2 s.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(s.state(), WsState::Open);
    let events = s.events_since(0).events;
    assert!(
        events.iter().all(|e| !matches!(
            e.kind,
            WsEventKind::Error | WsEventKind::Disconnected { .. }
        )),
        "{events:?}"
    );
    bounded(s.close()).await;
}

#[tokio::test]
async fn a_server_side_disconnect_ends_the_session_normally() {
    let server = sio_server().await;
    let (it, s) = chat(&server).await;
    bounded(s.emit(ad_hoc("bye", "[]", false), &it.ctx))
        .await
        .expect("bye");
    let events = until(&s, |e| {
        matches!(e.last().map(|x| &x.kind), Some(WsEventKind::Closed { .. }))
    })
    .await;
    assert!(
        events.iter().any(|e| e.kind
            == WsEventKind::Disconnected {
                reason: SioDisconnect::ServerDisconnect
            }),
        "{events:?}"
    );
    assert!(matches!(
        events.last().expect("closed").kind,
        WsEventKind::Closed {
            by: ClosedBy::Server,
            ..
        }
    ));
}

#[tokio::test]
async fn emit_from_reads_the_given_draft_and_logs_its_refusal() {
    let server = sio_server().await;
    let (it, s) = chat(&server).await;
    // A later draft of the item; the session's own copy holds no saved events.
    let body = format!(
        "  namespace: /chat\n  connectAuth: '{{\"token\": \"{CHAT_TOKEN}\"}}'\n  message:\n    - title: greet\n      event: echo\n      args: '[\"fresh\"]'\n    - title: bad\n      event: echo\n      args: '{{\"not\": \"an array\"}}'\n"
    );
    let draft = sio_item(&server.http(), &body, "", ContextOptions::new());
    let seq = bounded(s.emit_from(&draft.file, EmitSource::Saved(0), &it.ctx))
        .await
        .expect("emits");
    let bad = bounded(s.emit_from(&draft.file, EmitSource::Saved(1), &it.ctx)).await;
    assert!(matches!(bad, Err(WsError::Resolve(_))), "{bad:?}");
    let events = until(&s, |e| {
        named(e, "echoed").is_some() && e.iter().any(|x| x.kind == WsEventKind::Error)
    })
    .await;
    let emitted = events.iter().find(|e| e.seq == seq).expect("emitted row");
    assert_eq!(
        emitted.kind,
        WsEventKind::Emitted {
            title: Some("greet".to_owned()),
            event: "echo".to_owned(),
            ack_id: None,
            warnings: Vec::new(),
        }
    );
    assert_eq!(
        named(&events, "echoed").expect("echoed").data,
        "[\"fresh\"]"
    );
    let emits = events
        .iter()
        .filter(|e| matches!(e.kind, WsEventKind::Emitted { .. }))
        .count();
    assert_eq!(emits, 1, "the bad args sent nothing");
    // `emit` still reads the copy taken at connect, which has no event 0.
    let old = bounded(s.emit(EmitSource::Saved(0), &it.ctx)).await;
    assert!(matches!(old, Err(WsError::Resolve(_))), "{old:?}");
}

#[tokio::test]
async fn emit_from_hints_from_the_draft_not_the_saved_file() {
    let server = sio_server().await;
    let (it, s) = chat(&server).await;
    // Only the draft writes `{{missing}}`; a hint built from the saved copy would withhold it.
    let body = format!(
        "  namespace: /chat\n  connectAuth: '{{\"token\": \"{CHAT_TOKEN}\"}}'\n  message:\n    - title: gap\n      event: echo\n      args: '[\"{{{{missing}}}}\"]'\n"
    );
    let draft = sio_item(&server.http(), &body, "", ContextOptions::new());
    let got = bounded(s.emit_from(&draft.file, EmitSource::Saved(0), &it.ctx)).await;
    let Err(WsError::Resolve(e)) = got else {
        panic!("{got:?}");
    };
    assert_eq!(e.hint(), Some(&UndefinedHint::Undeclared));
}

#[tokio::test]
async fn emit_from_refuses_another_kind_of_file_and_a_raw_session() {
    let server = sio_server().await;
    let (it, s) = chat(&server).await;
    let ws_file = crate::websocket_session::item(ROOT, "ws://127.0.0.1:9/ws", "", "");
    let got = bounded(s.emit_from(&ws_file.file, EmitSource::Saved(0), &it.ctx)).await;
    assert!(matches!(got, Err(WsError::NotSocketIo)), "{got:?}");
    let p = peer(Script::open(Then::Echo)).await;
    let raw_it = crate::websocket_session::item(ROOT, &p.ws("/ws"), "", "");
    let raw = crate::websocket_session::connect(&raw_it, WsOptions::new())
        .await
        .expect("connects");
    let got = bounded(raw.emit_from(&it.file, EmitSource::Saved(0), &raw_it.ctx)).await;
    assert!(matches!(got, Err(WsError::NotSocketIo)), "{got:?}");
}
