//! Client-streaming and bidi calls: several messages, typed messages, half-close, and the
//! order of sends and replies.

use std::sync::Arc;
use std::time::Duration;

use crate::common::bounded;
use crate::common::grpc_server::grpc_server;
use crate::grpc_call::{finish, kinds, plain, start};
use apinata_core::{
    ContextOptions, GrpcError, GrpcEventKind, GrpcSession, GrpcState, ResolveError,
};

/// Waits until `n` replies are logged.
async fn replies(s: &GrpcSession, n: usize) {
    bounded(async {
        loop {
            let got = s
                .events_since(0)
                .events
                .iter()
                .filter(|e| e.kind == GrpcEventKind::Received)
                .count();
            if got >= n {
                return;
            }
            s.changed().await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_client_stream_sends_each_message_then_half_closes() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/ClientStream",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("first");
    s.send_saved(2, &ctx).await.expect("second");
    assert_eq!(s.state(), GrpcState::Open);
    s.half_close().await;
    s.half_close().await;
    let events = finish(&s).await;
    assert_eq!(
        kinds(&events),
        [
            "Connecting",
            "Sent",
            "Sent",
            "Headers",
            "Received",
            "Trailers"
        ]
    );
    assert_eq!(
        events[1].kind,
        GrpcEventKind::Sent {
            index: 0,
            warnings: Vec::new()
        }
    );
    assert_eq!(
        events[2].kind,
        GrpcEventKind::Sent {
            index: 1,
            warnings: Vec::new()
        }
    );
    assert_eq!(events[4].data, "{\"text\":\"hi,n\"}");
}

#[tokio::test]
async fn a_bidi_call_interleaves_sends_and_replies() {
    let server = grpc_server().await;
    let options = ContextOptions::new().env_var("who", "two");
    let (_d, ctx, s) = start(&plain(), &server.url(false), "/echo.Echo/Bidi", "", options).await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("first");
    replies(&s, 1).await;
    s.send_text("{\"text\": \"{{who}}\"}".to_owned(), &ctx)
        .await
        .expect("typed");
    replies(&s, 2).await;
    s.half_close().await;
    let events = finish(&s).await;
    let without_headers: Vec<&str> = kinds(&events)
        .into_iter()
        .filter(|k| *k != "Headers")
        .collect();
    assert_eq!(
        without_headers,
        [
            "Connecting",
            "Sent",
            "Received",
            "Sent",
            "Received",
            "Trailers"
        ]
    );
    let received: Vec<&str> = events
        .iter()
        .filter(|e| e.kind == GrpcEventKind::Received)
        .map(|e| e.data.as_str())
        .collect();
    assert_eq!(received, ["{\"text\":\"hi\"}", "{\"text\":\"two\"}"]);
}

#[tokio::test]
async fn a_send_after_half_close_is_refused() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/ClientStream",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    s.send_saved(0, &ctx).await.expect("first");
    s.half_close().await;
    assert!(matches!(
        s.send_saved(0, &ctx).await,
        Err(GrpcError::HalfClosed | GrpcError::Ended)
    ));
    finish(&s).await;
}

#[tokio::test]
async fn a_typed_message_with_an_unknown_variable_sends_nothing() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Bidi",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    let e = s
        .send_text("{\"text\": \"{{nope}}\"}".to_owned(), &ctx)
        .await
        .expect_err("undefined");
    assert!(
        matches!(
            &e,
            GrpcError::Resolve(ResolveError::UndefinedVariable { .. })
        ),
        "{e:?}"
    );
    assert_eq!(kinds(&s.events_since(0).events).last(), Some(&"Error"));
    s.half_close().await;
    let events = finish(&s).await;
    assert!(!kinds(&events).contains(&"Sent"), "{events:?}");
}

#[tokio::test]
async fn secrets_carried_by_separate_messages_stay_masked_in_every_later_event() {
    let server = grpc_server().await;
    let options = ContextOptions::new()
        .sensitive_env_var("first", "alpha-secret-one")
        .sensitive_env_var("second", "bravo-secret-two");
    let (_d, ctx, s) = start(&plain(), &server.url(false), "/echo.Echo/Bidi", "", options).await;
    let s = s.expect("opens");
    s.send_text("{\"text\": \"{{first}}\"}".to_owned(), &ctx)
        .await
        .expect("first");
    replies(&s, 1).await;
    s.send_text("{\"text\": \"{{second}}\"}".to_owned(), &ctx)
        .await
        .expect("second");
    replies(&s, 2).await;
    // The first value typed out literally carries no variable, yet stays masked once learned.
    s.send_text("{\"text\": \"alpha-secret-one\"}".to_owned(), &ctx)
        .await
        .expect("literal");
    replies(&s, 3).await;
    s.half_close().await;
    let events = finish(&s).await;
    let carried: Vec<&GrpcEventKind> = events
        .iter()
        .filter(|e| matches!(e.kind, GrpcEventKind::Sent { .. } | GrpcEventKind::Received))
        .map(|e| &e.kind)
        .collect();
    assert_eq!(carried.len(), 6, "{events:?}");
    for event in &events {
        for secret in ["alpha-secret-one", "bravo-secret-two"] {
            assert!(!event.data.contains(secret), "{event:?}");
        }
    }
}

/// A port that takes connections and never answers, so the request stream backs up.
fn silent_port() -> (std::net::TcpListener, u16) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    (listener, port)
}

#[tokio::test]
async fn half_close_does_not_wait_for_a_send_stuck_on_a_full_stream() {
    let (_listener, port) = silent_port();
    let (_d, ctx, s) = start(
        &plain(),
        &format!("grpc://127.0.0.1:{port}"),
        "/echo.Echo/ClientStream",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = Arc::new(s.expect("opens"));
    // Large messages fill the HTTP/2 window the silent peer never opens, then the queue.
    let big = format!("{{\"text\": \"{}\"}}", "x".repeat(20_000));
    let sender = {
        let s = Arc::clone(&s);
        tokio::spawn(async move { while s.send_text(big.clone(), &ctx).await.is_ok() {} })
    };
    let sent = || {
        s.events_since(0)
            .events
            .iter()
            .filter(|e| matches!(e.kind, GrpcEventKind::Sent { .. }))
            .count()
    };
    // A send is stuck once the count stops moving.
    bounded(async {
        let mut last = usize::MAX;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let now = sent();
            if now == last && now > 16 {
                return;
            }
            last = now;
        }
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), s.half_close())
        .await
        .expect("half_close returns while a send waits");
    assert_eq!(s.state(), GrpcState::HalfClosed);
    sender.abort();
    let _ = sender.await;
}

#[tokio::test]
async fn a_typed_scalar_is_refused_as_not_an_object() {
    let server = grpc_server().await;
    let (_d, ctx, s) = start(
        &plain(),
        &server.url(false),
        "/echo.Echo/Bidi",
        "",
        ContextOptions::new(),
    )
    .await;
    let s = s.expect("opens");
    let e = s.send_text("5".to_owned(), &ctx).await.expect_err("scalar");
    assert!(
        matches!(
            &e,
            GrpcError::Resolve(ResolveError::GrpcMessageNotObject { .. })
        ),
        "{e:?}"
    );
    s.half_close().await;
    finish(&s).await;
}
