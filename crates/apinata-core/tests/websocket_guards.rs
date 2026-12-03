//! The guards around a session: the 16 MiB cap, the ring under a flood, a peer that stops
//! reading, masking of echoed secrets, and the handshake's one session-log entry.

use crate::common::ws_peer::{Frame, Script, Then, peer};
use crate::common::{ROOT, bounded};
use crate::websocket_session::{Item, closed, item_with, until};
use apinata_core::{
    ClosedBy, ContextOptions, ExecOptions, Executor, GlobalProxy, NetworkSettings, SessionLog,
    WsError, WsEventKind, WsOptions, WsSession, WsState, prepare_ws,
};
use std::time::Duration;

const SECRET: &str = "s3cr3t-t0ken-value";
const MESSAGE_SECRET: &str = "m3ssage-only-secret";
const KEY_HEADER: &str = "  headers:\n    - name: X-Key\n      value: \"{{token}}\"\n";

fn exec_with(log: Option<SessionLog>) -> Executor {
    let mut options = ExecOptions::new().network(NetworkSettings::new().proxy(GlobalProxy::Off));
    if let Some(log) = log {
        options = options.session_log(log);
    }
    Executor::new(options).expect("executor")
}

async fn connect_with(exec: &Executor, it: &Item, options: WsOptions) -> WsSession {
    let target = prepare_ws(&it.file, &it.ctx).expect("resolves");
    match bounded(exec.connect_ws(&target, options)).await {
        Ok(s) => s,
        Err(e) => panic!("connect failed: {e}"),
    }
}

#[tokio::test]
async fn a_message_over_16_mib_ends_the_session_with_an_error() {
    let p = peer(Script::open(Then::Say(vec![Frame::Text(
        "x".repeat((16 << 20) + 1),
    )])))
    .await;
    let it = item_with(ROOT, &p.ws("/ws"), "", "", ContextOptions::new());
    let s = connect_with(&exec_with(None), &it, WsOptions::new()).await;
    let events = until(&s, closed).await;
    let n = events.len();
    assert_eq!(events[n - 2].kind, WsEventKind::Error);
    assert_eq!(
        events[n - 2].data,
        "the server sent a message over the 16 MiB limit"
    );
    assert!(matches!(
        &events[n - 1].kind,
        WsEventKind::Closed {
            by: ClosedBy::Dropped,
            ..
        }
    ));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, WsEventKind::Received { .. }))
    );
}

#[tokio::test]
async fn a_flood_keeps_the_newest_events_and_counts_the_rest() {
    let p = peer(Script::open(Then::Say(vec![Frame::Flood {
        count: 300,
        size: 100,
    }])))
    .await;
    let it = item_with(ROOT, &p.ws("/ws"), "", "", ContextOptions::new());
    let s = connect_with(&exec_with(None), &it, WsOptions::new().ring(100, 1 << 20)).await;
    // Connecting is seq 0 and Opened seq 1, so the 300th frame is seq 301.
    until(&s, |e| e.last().is_some_and(|e| e.seq == 301)).await;
    let all = s.events_since(0);
    assert_eq!(
        (all.events.len(), all.dropped, all.events[0].seq),
        (100, 202, 202)
    );
    let tail = s.events_since(250);
    assert_eq!((tail.events.len(), tail.dropped), (52, 0));
}

#[tokio::test]
async fn a_peer_that_stops_reading_times_the_send_out_and_closes() {
    let p = peer(Script::open(Then::Stall)).await;
    let it = item_with(ROOT, &p.ws("/ws"), "", "", ContextOptions::new());
    let options = WsOptions::new().send_timeout(Duration::from_millis(300));
    let s = connect_with(&exec_with(None), &it, options).await;
    let chunk = "y".repeat(1 << 20);
    // Bounded, so a removed send timeout fails this test instead of hanging it.
    let pump = async {
        let mut outcome = Ok(0);
        for _ in 0..256 {
            outcome = bounded(s.send_text(chunk.clone(), &it.ctx)).await;
            if outcome.is_err() {
                break;
            }
        }
        outcome
    };
    let outcome = tokio::time::timeout(Duration::from_secs(5), pump)
        .await
        .expect("the send timeout fires");
    assert_eq!(outcome, Err(WsError::TimedOut { ms: 300 }));
    let events = until(&s, closed).await;
    assert!(
        events
            .iter()
            .any(|e| e.kind == WsEventKind::Error && e.data.contains("timed out"))
    );
    assert_eq!(s.state(), WsState::Closed);
}

#[tokio::test]
async fn echoed_secrets_are_masked_before_the_ring() {
    let greeting = format!("token is {SECRET}");
    let p = peer(Script::open(Then::Say(vec![Frame::Text(greeting)]))).await;
    let options = ContextOptions::new()
        .sensitive_env_var("token", SECRET)
        .sensitive_env_var("other", MESSAGE_SECRET);
    let it = item_with(ROOT, &p.ws("/ws"), KEY_HEADER, "", options);
    let s = connect_with(&exec_with(None), &it, WsOptions::new()).await;
    bounded(s.send_text("again {{token}} and {{other}}".to_owned(), &it.ctx))
        .await
        .expect("sent");
    let text = WsEventKind::Received { binary: false };
    let events = until(&s, |e| e.iter().filter(|e| e.kind == text).count() == 2).await;
    let received: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == text)
        .map(|e| e.data.as_str())
        .collect();
    assert_eq!(
        received,
        ["token is [redacted]", "again [redacted] and [redacted]"]
    );
    let sent = events
        .iter()
        .find(|e| matches!(e.kind, WsEventKind::Sent { .. }))
        .expect("sent");
    assert_eq!(sent.data, "again [redacted] and [redacted]");
    assert_eq!(
        sent.size,
        format!("again {SECRET} and {MESSAGE_SECRET}").len() as u64
    );
    for e in &events {
        let shown = format!("{e:?}");
        assert!(
            !shown.contains(SECRET) && !shown.contains(MESSAGE_SECRET),
            "{shown}"
        );
    }
}

#[tokio::test]
async fn the_handshake_is_logged_as_one_network_entry_without_the_secret() {
    let p = peer(Script::open(Then::Echo)).await;
    let options = ContextOptions::new().sensitive_env_var("token", SECRET);
    let it = item_with(ROOT, &p.ws("/ws"), KEY_HEADER, "", options);
    let log = SessionLog::new();
    let s = connect_with(&exec_with(Some(log.clone())), &it, WsOptions::new()).await;
    bounded(s.send_text("ping".to_owned(), &it.ctx))
        .await
        .expect("sent");
    // Wait for the echo, so a change that logged received messages would show up below.
    let text = WsEventKind::Received { binary: false };
    until(&s, |e| e.iter().any(|e| e.kind == text)).await;
    let entries = log.network_since(0).entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].method.as_str(), entries[0].status),
        ("GET", Some(101))
    );
    assert_eq!(entries[0].url, p.http("/ws"));
    assert!(
        entries[0]
            .request_headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("x-key"))
    );
    assert!(!format!("{:?}", entries[0].request_headers).contains(SECRET));
}
