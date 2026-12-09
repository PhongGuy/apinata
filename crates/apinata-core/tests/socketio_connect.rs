//! A Socket.IO item connected through the executor: the opening rows against a real server,
//! a refused namespace, and handshakes that fail with a named reason.

use crate::common::bounded;
use crate::common::sio_peer::{Step, open_packet, sio_peer};
use crate::common::sio_server::{CHAT_TOKEN, sio_server};
use crate::common::ws_server::ws_exec;
use crate::socketio_target::{SioItem, sio_item};
use apinata_core::HttpVersionPolicy::Auto;
use apinata_core::{
    ClosedBy, ContextOptions, EmitSource, ExecError, WsError, WsEvent, WsEventKind, WsOptions,
    WsSession, WsState, prepare_sio,
};
use std::time::{Duration, Instant};

pub async fn connect(it: &SioItem) -> Result<WsSession, ExecError> {
    let target = prepare_sio(&it.file, &it.ctx).expect("resolves");
    bounded(ws_exec(Auto).connect_sio(&target, WsOptions::new())).await
}

/// The `/chat` item with this token in its connect auth.
pub fn chat_item(http: &str, token: &str) -> SioItem {
    let body = format!("  namespace: /chat\n  connectAuth: '{{\"token\": \"{token}\"}}'\n");
    sio_item(http, &body, "", ContextOptions::new())
}

pub async fn until(s: &WsSession, done: impl Fn(&[WsEvent]) -> bool) -> Vec<WsEvent> {
    let wait = async {
        loop {
            let events = s.events_since(0).events;
            if done(&events) {
                return events;
            }
            s.changed().await;
        }
    };
    match tokio::time::timeout(Duration::from_secs(5), wait).await {
        Ok(events) => events,
        Err(_) => panic!("timed out; events: {:?}", s.events_since(0).events),
    }
}

fn message(e: ExecError) -> String {
    match e {
        ExecError::Handshake { message, .. } => message,
        other => panic!("not a handshake error: {other:?}"),
    }
}

#[tokio::test]
async fn a_namespace_connect_logs_the_opening_then_connected() {
    let server = sio_server().await;
    let it = chat_item(&server.http(), CHAT_TOKEN);
    let s = connect(&it).await.expect("connects");
    let events = until(&s, |e| e.len() >= 3).await;
    assert_eq!(events[0].kind, WsEventKind::Connecting);
    assert_eq!(
        events[0].data,
        format!(
            "ws://127.0.0.1:{}/socket.io/?EIO=4&transport=websocket",
            server.port
        )
    );
    assert!(matches!(
        events[1].kind,
        WsEventKind::Opened { status: 101, .. }
    ));
    let WsEventKind::Connected { sid } = &events[2].kind else {
        panic!("{:?}", events[2].kind);
    };
    assert!(!sid.is_empty());
    assert_eq!(events[2].data, "/chat");
    assert_eq!(s.state(), WsState::Open);
    bounded(s.close()).await;
}

#[tokio::test]
async fn a_refused_namespace_is_a_connect_error_row_and_a_closed_session() {
    let server = sio_server().await;
    let it = chat_item(&server.http(), "wrong-token");
    let s = connect(&it).await.expect("a refusal is still a session");
    let kinds: Vec<WsEventKind> = s
        .events_since(0)
        .events
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(kinds.len(), 4, "{kinds:?}");
    assert_eq!(
        kinds[2],
        WsEventKind::ConnectError {
            message: "bad token".to_owned()
        }
    );
    assert_eq!(
        kinds[3],
        WsEventKind::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Client
        }
    );
    assert_eq!(s.state(), WsState::Closed);
    let source = EmitSource::AdHoc {
        event: "e".to_owned(),
        args: "[]".to_owned(),
        ack: false,
    };
    assert_eq!(bounded(s.emit(source, &it.ctx)).await, Err(WsError::Closed));
}

#[tokio::test]
async fn the_connect_packet_carries_the_namespace_and_auth() {
    let steps = |reply: &str| {
        vec![
            Step::Text(open_packet(25_000, 20_000)),
            Step::Expect("40"),
            Step::Text(reply.to_owned()),
        ]
    };
    let root = sio_peer(None, steps("40{\"sid\":\"p\"}")).await;
    let it = sio_item(&root.http(), "", "", ContextOptions::new());
    let s = connect(&it).await.expect("connects");
    let lines = root
        .seen
        .until(|l| l.iter().any(|x| x.starts_with("recv: 40")))
        .await;
    assert_eq!(lines[0], "path: /socket.io/?EIO=4&transport=websocket");
    assert!(lines.contains(&"recv: 40".to_owned()), "{lines:?}");
    drop(s);

    let chat = sio_peer(None, steps("40/chat,{\"sid\":\"p\"}")).await;
    let it = chat_item(&chat.http(), "x-tok-1");
    let s = connect(&it).await.expect("connects");
    let lines = chat
        .seen
        .until(|l| l.iter().any(|x| x.starts_with("recv: 40")))
        .await;
    assert!(
        lines.contains(&"recv: 40/chat,{\"token\":\"x-tok-1\"}".to_owned()),
        "{lines:?}"
    );
    drop(s);
}

#[tokio::test]
async fn hostile_handshakes_fail_with_a_named_reason() {
    let open = open_packet(25_000, 20_000);
    let cases: Vec<(Option<u16>, Vec<Step>, &str)> = vec![
        (None, Vec::new(), "no Engine.IO open packet"),
        (
            None,
            vec![Step::Text(open.clone())],
            "did not answer the connect",
        ),
        (
            None,
            vec![
                Step::Text(open.clone()),
                Step::Expect("40"),
                Step::Text("40".to_owned()),
            ],
            "Socket.IO v2",
        ),
        (Some(400), Vec::new(), "WebSocket transport"),
        (
            None,
            vec![Step::Text("42[\"early\"]".to_owned())],
            "open packet",
        ),
        (
            None,
            vec![Step::Text(open.clone()), Step::Drop],
            "closed the connection",
        ),
        (
            None,
            vec![
                Step::Text(open.clone()),
                Step::Expect("40"),
                Step::Text("42[\"x\"]".to_owned()),
            ],
            "unexpected packet",
        ),
    ];
    for (refuse, steps, want) in cases {
        let peer = sio_peer(refuse, steps).await;
        let it = sio_item(
            &peer.http(),
            "",
            "settings:\n  timeout: 400\n",
            ContextOptions::new(),
        );
        let started = Instant::now();
        let text = message(connect(&it).await.expect_err("refused"));
        assert!(text.contains(want), "{want:?} not in {text:?}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{want}: {:?}",
            started.elapsed()
        );
    }
}

#[tokio::test]
async fn a_hidden_value_across_the_handshake_cut_leaves_no_prefix() {
    // The auth token sits across byte 64 of the echoed text, where the error cuts it; the
    // cut lands 1, 4 and 10 characters in, and no character of it may show.
    let token = "Qq7Kp3VwX9mR2tLs8nYb";
    let open = open_packet(25_000, 20_000);
    for kept in [1, 4, 10] {
        // The open-packet error echoes `42["` first; the namespace error echoes `/` first.
        let cases = vec![
            vec![Step::Text(format!(
                "42[\"{}{token}\"]",
                "x".repeat(60 - kept)
            ))],
            vec![
                Step::Text(open.clone()),
                Step::Expect("40"),
                Step::Text(format!(
                    "40/{}{token},{{\"sid\":\"p\"}}",
                    "x".repeat(63 - kept)
                )),
            ],
        ];
        for steps in cases {
            let peer = sio_peer(None, steps).await;
            let it = chat_item(&peer.http(), token);
            let text = message(connect(&it).await.expect_err("refused"));
            assert!(text.contains("xxx"), "{kept}: {text:?}");
            assert!(!text.contains(&token[..1]), "{kept}: {text:?}");
        }
    }
}

#[tokio::test]
async fn pings_and_noops_during_the_namespace_connect_are_handled() {
    let steps = vec![
        Step::Text(open_packet(25_000, 20_000)),
        Step::Expect("40"),
        Step::Text("6".to_owned()),
        Step::Text("2".to_owned()),
        Step::Expect("3"),
        Step::Text("40/chat,{\"sid\":\"p\"}".to_owned()),
    ];
    let peer = sio_peer(None, steps).await;
    let it = chat_item(&peer.http(), "tok-pn-1");
    let s = connect(&it).await.expect("connects");
    let events = until(&s, |e| e.len() >= 3).await;
    assert!(
        matches!(&events[2].kind, WsEventKind::Connected { sid } if sid == "p"),
        "{events:?}"
    );
    assert_eq!(s.state(), WsState::Open);
    let lines = peer.seen.until(|l| l.iter().any(|x| x == "recv: 3")).await;
    let pong = lines.iter().position(|x| x == "recv: 3");
    let connect_at = lines.iter().position(|x| x.starts_with("recv: 40"));
    assert!(connect_at.is_some() && connect_at < pong, "{lines:?}");
    bounded(s.close()).await;
}

#[tokio::test]
async fn a_failed_handshake_reports_at_its_deadline_when_the_server_stops_reading() {
    // The old close waited for a reply the silent server never sends; well under that wait.
    let open = open_packet(25_000, 20_000);
    let cases = vec![
        (vec![Step::Hang], "no Engine.IO open packet within 400 ms"),
        (
            vec![Step::Text(open), Step::Hang],
            "did not answer the connect within 400 ms",
        ),
    ];
    for (steps, want) in cases {
        let peer = sio_peer(None, steps).await;
        let it = sio_item(
            &peer.http(),
            "",
            "settings:\n  timeout: 400\n",
            ContextOptions::new(),
        );
        let started = Instant::now();
        let text = message(connect(&it).await.expect_err("timed out"));
        let waited = started.elapsed();
        assert!(text.contains(want), "{want:?} not in {text:?}");
        assert!(waited < Duration::from_millis(900), "{want}: {waited:?}");
    }
}

#[tokio::test]
async fn a_refused_namespace_returns_promptly_when_the_server_stops_reading() {
    let steps = vec![
        Step::Text(open_packet(25_000, 20_000)),
        Step::Expect("40"),
        Step::Text("44{\"message\":\"no\"}".to_owned()),
        Step::Hang,
    ];
    let peer = sio_peer(None, steps).await;
    let it = sio_item(&peer.http(), "", "", ContextOptions::new());
    let started = Instant::now();
    let s = connect(&it).await.expect("refused session");
    let waited = started.elapsed();
    assert_eq!(s.state(), WsState::Closed);
    assert!(waited < Duration::from_millis(500), "{waited:?}");
}
