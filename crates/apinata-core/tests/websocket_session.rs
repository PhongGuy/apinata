//! A WebSocket item connected through the executor to the scripted peer: the opening events,
//! messages sent and received, every way a connection ends, and failed handshakes.

use crate::common::ws_peer::{Frame, Peer, Reply, Script, Then, peer};
use crate::common::ws_server::ws_exec;
use crate::common::{ROOT, bounded, request, write_tree};
use crate::network_support::{custom_proxy, http_proxy, root_with};
use apinata_core::HttpVersionPolicy::Auto;
use apinata_core::{
    ClosedBy, Collection, ContextOptions, ExecError, RequestFile, ResolveError, VarContext,
    WsDirection, WsError, WsEvent, WsEventKind, WsOptions, WsSession, WsState, prepare_ws,
};
use std::time::Duration;
use tempfile::TempDir;

const MESSAGES: &str = "  message:\n    - title: first\n      selected: true\n      message:\n        type: text\n        data: \"hello {{who}}\"\n";

/// The WebSocket item `w.yml` and its context, the collection directory kept alive.
pub struct Item {
    _dir: TempDir,
    pub file: RequestFile,
    pub ctx: VarContext,
}

pub fn item_with(root: &str, url: &str, under: &str, top: &str, options: ContextOptions) -> Item {
    let text =
        format!("info:\n  name: w\n  type: websocket\nwebsocket:\n  url: \"{url}\"\n{under}{top}");
    let dir = write_tree(&[("opencollection.yml", root), ("w.yml", &text)]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, options).expect("context");
    let file = request(&c, "w.yml").clone();
    Item {
        _dir: dir,
        file,
        ctx,
    }
}

/// `item_with` where the variable `who` is `me`.
pub fn item(root: &str, url: &str, under: &str, top: &str) -> Item {
    item_with(
        root,
        url,
        under,
        top,
        ContextOptions::new().env_var("who", "me"),
    )
}

pub async fn connect(it: &Item, options: WsOptions) -> Result<WsSession, ExecError> {
    let target = prepare_ws(&it.file, &it.ctx).expect("resolves");
    bounded(ws_exec(Auto).connect_ws(&target, options)).await
}

async fn open(p: &Peer, path: &str, under: &str) -> (Item, WsSession) {
    let it = item(ROOT, &p.ws(path), under, "");
    match connect(&it, WsOptions::new()).await {
        Ok(s) => (it, s),
        Err(e) => panic!("connect failed: {e}"),
    }
}

/// The events once `done` holds, waiting at most five seconds.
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

pub fn closed(events: &[WsEvent]) -> bool {
    matches!(
        events.last().map(|e| &e.kind),
        Some(WsEventKind::Closed { .. })
    )
}

fn refusal(result: Result<WsSession, ExecError>) -> ExecError {
    match result {
        Ok(_) => panic!("connected"),
        Err(e) => e,
    }
}

#[tokio::test]
async fn binary_frames_show_as_hex_and_the_servers_close_is_reported() {
    let frames = vec![
        Frame::Binary(vec![0xde, 0xad, 0xbe, 0xef]),
        Frame::Close(4001, "bye"),
    ];
    let p = peer(Script::open(Then::Say(frames))).await;
    let (_it, s) = open(&p, "/ws", "").await;
    let events = until(&s, closed).await;
    let binary = events
        .iter()
        .find(|e| e.kind == WsEventKind::Received { binary: true })
        .expect("binary");
    assert_eq!((binary.data.as_str(), binary.size), ("de ad be ef", 4));
    let want = WsEventKind::Closed {
        code: Some(4001),
        reason: "bye".to_owned(),
        by: ClosedBy::Server,
    };
    assert_eq!(events.last().expect("closed").kind, want);
    assert_eq!(s.state(), WsState::Closed);
}

#[tokio::test]
async fn a_connection_dropped_without_a_close_frame_is_reported_as_dropped() {
    let frames = vec![Frame::Text("bye".to_owned()), Frame::Drop];
    let p = peer(Script::open(Then::Say(frames))).await;
    let (_it, s) = open(&p, "/ws", "").await;
    let events = until(&s, closed).await;
    let [.., why, last] = events.as_slice() else {
        panic!("{events:?}")
    };
    assert_eq!(why.kind, WsEventKind::Error, "{events:?}");
    assert!(
        why.data.starts_with("the connection was lost"),
        "{}",
        why.data
    );
    assert!(matches!(
        &last.kind,
        WsEventKind::Closed {
            code: None,
            by: ClosedBy::Dropped,
            ..
        }
    ));
    assert_eq!(s.state(), WsState::Closed);
}

#[tokio::test]
async fn close_and_drop_both_close_politely() {
    let p = peer(Script::open(Then::Echo)).await;
    let (_it, s) = open(&p, "/ws", "").await;
    bounded(s.close()).await;
    assert_eq!(s.state(), WsState::Closed);
    let want = WsEventKind::Closed {
        code: Some(1000),
        reason: String::new(),
        by: ClosedBy::Client,
    };
    assert_eq!(s.events_since(0).events.last().expect("closed").kind, want);
    let (_it2, second) = open(&p, "/ws", "").await;
    drop(second);
    let normal = |l: &[String]| l.iter().filter(|l| *l == "close: 1000").count();
    let lines = p.seen.until(|l| normal(l) == 2).await;
    assert_eq!(normal(&lines), 2, "{lines:?}");
}

#[tokio::test]
async fn a_refused_or_unanswered_handshake_fails_the_connect() {
    let p = peer(Script::open(Then::Echo).route("/deflate", Reply::Extension)).await;
    let err = refusal(connect(&item(ROOT, &p.ws("/missing"), "", ""), WsOptions::new()).await);
    assert!(
        matches!(err, ExecError::Handshake { status: 404, .. }),
        "{err}"
    );
    let err = refusal(connect(&item(ROOT, &p.ws("/deflate"), "", ""), WsOptions::new()).await);
    assert!(err.to_string().contains("permessage-deflate"), "{err}");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((tcp, _)) = listener.accept().await {
            held.push(tcp);
        }
    });
    let top = "settings:\n  timeout: 300\n  keepAliveInterval: 0\n";
    let silent = item(ROOT, &format!("ws://127.0.0.1:{port}/ws"), "", top);
    let started = std::time::Instant::now();
    let outcome = tokio::time::timeout(Duration::from_secs(10), connect(&silent, WsOptions::new()));
    let err = refusal(outcome.await.expect("the handshake timeout fires"));
    assert!(matches!(err, ExecError::Timeout { .. }), "{err}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_redirected_handshake_opens_at_the_new_place() {
    let p = peer(Script::open(Then::Echo).route("/old", Reply::Redirect(301, "/ws"))).await;
    let (_it, s) = open(&p, "/old", "").await;
    let events = s.events_since(0).events;
    assert_eq!(
        (&events[0].kind, events[0].data.as_str()),
        (&WsEventKind::Connecting, p.ws("/old").as_str())
    );
    assert!(
        matches!(
            &events[1].kind,
            WsEventKind::Opened {
                status: 101,
                protocol: None,
                ..
            }
        ),
        "{:?}",
        events[1]
    );
    assert_eq!(events[1].data, "101 Switching Protocols");
    assert_eq!(p.seen.with_prefix("path: "), vec!["/old", "/ws"]);
}

#[tokio::test]
async fn plain_ws_through_an_http_proxy_is_refused_before_connecting() {
    let p = peer(Script::open(Then::Echo)).await;
    let proxy = http_proxy(None).await;
    let root = root_with(&custom_proxy(
        "http",
        "127.0.0.1",
        &proxy.port.to_string(),
        None,
        "",
    ));
    let err = refusal(connect(&item(&root, &p.ws("/ws"), "", ""), WsOptions::new()).await);
    assert!(
        matches!(&err, ExecError::InvalidRequest { message, .. }
            if message == "a ws:// connection cannot pass through an HTTP proxy; \
                           use wss:// or bypass the proxy for this host"),
        "{err}"
    );
    assert!(proxy.seen.lines().is_empty());
    assert!(p.seen.lines().is_empty());
}

#[tokio::test]
async fn a_saved_message_is_sent_and_its_echo_logged_after_the_opening_events() {
    let p = peer(Script::open(Then::Echo)).await;
    let (it, s) = open(&p, "/ws", MESSAGES).await;
    let seq = bounded(s.send_saved(0, &it.ctx)).await.expect("sent");
    let events = until(&s, |e| e.len() == 4).await;
    assert_eq!(seq, 2);
    let directions: Vec<WsDirection> = events.iter().map(|e| e.direction).collect();
    assert_eq!(
        directions,
        [
            WsDirection::Info,
            WsDirection::Info,
            WsDirection::Outgoing,
            WsDirection::Incoming
        ]
    );
    assert_eq!(
        (&events[0].kind, events[0].data.as_str()),
        (&WsEventKind::Connecting, p.ws("/ws").as_str())
    );
    assert!(
        matches!(
            &events[1].kind,
            WsEventKind::Opened {
                status: 101,
                protocol: None,
                ..
            }
        ),
        "{:?}",
        events[1]
    );
    assert_eq!(events[1].data, "101 Switching Protocols");
    let sent = WsEventKind::Sent {
        title: Some("first".to_owned()),
        message_type: "text".to_owned(),
        warnings: Vec::new(),
    };
    assert_eq!(
        (&events[2].kind, events[2].data.as_str(), events[2].size),
        (&sent, "hello me", 8)
    );
    assert_eq!(
        (&events[3].kind, events[3].data.as_str(), events[3].size),
        (&WsEventKind::Received { binary: false }, "hello me", 8)
    );
    assert_eq!(s.state(), WsState::Open);
}

#[tokio::test]
async fn sending_after_the_server_closed_is_refused() {
    let p = peer(Script::open(Then::Say(vec![Frame::Close(1000, "")]))).await;
    let (it, s) = open(&p, "/ws", MESSAGES).await;
    until(&s, closed).await;
    assert_eq!(
        bounded(s.send_text("late".to_owned(), &it.ctx)).await,
        Err(WsError::Closed)
    );
    assert_eq!(
        bounded(s.send_saved(0, &it.ctx)).await,
        Err(WsError::Closed)
    );
}

#[tokio::test]
async fn typed_text_resolves_and_an_undefined_variable_sends_nothing() {
    let p = peer(Script::open(Then::Echo)).await;
    let (it, s) = open(&p, "/ws", "").await;
    bounded(s.send_text("hi {{who}}".to_owned(), &it.ctx))
        .await
        .expect("sent");
    let err = bounded(s.send_text("{{nope}}".to_owned(), &it.ctx))
        .await
        .expect_err("refused");
    assert!(
        matches!(&err, WsError::Resolve(ResolveError::UndefinedVariable { name, .. }) if name == "nope"),
        "{err:?}"
    );
    let events = until(&s, |e| {
        e.iter().any(|e| e.kind == WsEventKind::Error)
            && e.iter()
                .any(|e| e.kind == WsEventKind::Received { binary: false })
    })
    .await;
    let error = events
        .iter()
        .find(|e| e.kind == WsEventKind::Error)
        .expect("error event");
    assert!(error.data.contains("nope"), "{}", error.data);
    p.seen
        .until(|l| l.iter().any(|l| l.starts_with("recv: ")))
        .await;
    assert_eq!(p.seen.with_prefix("recv: "), vec!["hi me"]);
}

#[tokio::test]
async fn an_undefined_saved_variable_hints_the_error_but_not_the_event_text() {
    let ghost = "  message:\n    - title: g\n      message:\n        type: text\n        data: \"{{ghost}}\"\n";
    let p = peer(Script::open(Then::Echo)).await;
    let (it, s) = open(&p, "/ws", ghost).await;
    let err = bounded(s.send_saved(0, &it.ctx))
        .await
        .expect_err("refused");
    let WsError::Resolve(e) = err else {
        panic!("{err:?}")
    };
    assert!(e.hint().is_some(), "{e:?}");
    let events = s.events_since(0).events;
    let error = events
        .iter()
        .find(|e| e.kind == WsEventKind::Error)
        .expect("error event");
    assert_eq!(error.data, e.to_string());
    assert!(!error.data.contains("--env-var"), "{}", error.data);
}

#[tokio::test]
async fn a_failed_resolve_on_a_closed_session_records_nothing_after_closed() {
    let p = peer(Script::open(Then::Say(vec![Frame::Close(1000, "")]))).await;
    let (it, s) = open(&p, "/ws", "").await;
    let before = until(&s, closed).await.len();
    assert_eq!(
        bounded(s.send_text("{{nope}}".to_owned(), &it.ctx)).await,
        Err(WsError::Closed)
    );
    let after = s.events_since(0).events;
    assert_eq!(after.len(), before);
    assert!(closed(&after));
}

#[tokio::test(start_paused = true)]
#[should_panic(expected = "did not finish within 60 s")]
async fn a_bounded_wait_that_never_ends_fails_the_test() {
    bounded(std::future::pending::<()>()).await;
}
