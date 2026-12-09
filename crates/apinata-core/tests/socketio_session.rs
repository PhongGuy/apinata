//! A Socket.IO session against a real socketioxide server: emits, acks, binary events, server
//! ack requests, masking of the connect auth's echo, pings, and both disconnects.

use crate::common::bounded;
use crate::common::sio_server::{CHAT_TOKEN, SioServer, sio_server};
use crate::socketio_connect::{chat_item, connect, until};
use crate::socketio_target::SioItem;
use apinata_core::{ClosedBy, EmitSource, SioDisconnect, WsEvent, WsEventKind, WsSession, WsState};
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
            ack_id: None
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
