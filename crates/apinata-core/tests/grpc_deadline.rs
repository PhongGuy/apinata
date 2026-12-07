//! A gRPC call's deadline and cancel: DEADLINE_EXCEEDED in the log, `grpc-timeout` on the
//! wire, CANCELLED on request, and exactly one ending, also when the connection drops.

use crate::common::grpc_server::{echo_descriptor_set, grpc_server};
use crate::common::{ROOT, bounded, request};
use crate::grpc_call::{MESSAGES, finish, kinds, plain};
use crate::grpc_target::open;
use apinata_core::{
    ContextOptions, GrpcError, GrpcEventKind, GrpcOptions, GrpcSchema, GrpcState, prepare_grpc,
};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

/// Saved message 5: `{"text":"sleep"}` (the server waits 30 s).
const SLEEP: &str = "    - title: sleep\n      message: '{\"text\":\"sleep\"}'\n";

fn with_deadline(deadline: Option<Duration>) -> GrpcOptions {
    GrpcOptions::new(GrpcSchema::from_descriptor_set(&echo_descriptor_set()).expect("schema"))
        .deadline(deadline)
}

#[tokio::test]
async fn a_passed_deadline_ends_with_deadline_exceeded() {
    let server = grpc_server().await;
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        &format!("{MESSAGES}{SLEEP}"),
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let started = Instant::now();
    let s = plain()
        .call_grpc(&target, with_deadline(Some(Duration::from_millis(300))))
        .await
        .expect("opens");
    s.send_saved(5, &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    let end = events.last().expect("end");
    match &end.kind {
        GrpcEventKind::Trailers { status, .. } => assert_eq!(*status, 4),
        other => panic!("{other:?}"),
    }
    assert_eq!(end.data, "DEADLINE_EXCEEDED: the deadline passed");
    assert!(server.seen.all()[0].get("grpc-timeout").is_some());
}

#[tokio::test]
async fn a_call_inside_its_deadline_completes_and_without_one_sends_no_timeout() {
    let server = grpc_server().await;
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain()
        .call_grpc(&target, with_deadline(Some(Duration::from_secs(20))))
        .await
        .expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    assert_eq!(finish(&s).await.last().expect("end").data, "OK");
    let s = plain()
        .call_grpc(&target, with_deadline(None))
        .await
        .expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    assert_eq!(finish(&s).await.last().expect("end").data, "OK");
    let seen = server.seen.all();
    assert!(seen[0].get("grpc-timeout").is_some());
    assert!(seen[1].get("grpc-timeout").is_none());
}

#[tokio::test]
async fn cancel_ends_a_live_call_once_with_cancelled() {
    let server = grpc_server().await;
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Bidi",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain()
        .call_grpc(&target, with_deadline(None))
        .await
        .expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    bounded(s.cancel()).await;
    assert_eq!(s.state(), GrpcState::Ended);
    bounded(s.cancel()).await;
    let events = s.events_since(0).events;
    let ends = kinds(&events)
        .iter()
        .filter(|k| **k == "Trailers" || **k == "Error")
        .count();
    assert_eq!(ends, 1, "{events:?}");
    let end = events.last().expect("end");
    assert_eq!(end.data, "CANCELLED: the call was cancelled");
    assert!(matches!(
        end.kind,
        GrpcEventKind::Trailers { status: 1, .. }
    ));
}

#[tokio::test]
async fn a_send_blocked_on_a_stalled_server_gives_way_at_the_deadline() {
    // Accepts and holds connections, never reading or answering, so the h2 window fills.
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
    let url = format!("grpc://127.0.0.1:{port}");
    let (_d, c, ctx) = open(
        ROOT,
        &url,
        "/echo.Echo/ClientStream",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain()
        .call_grpc(&target, with_deadline(Some(Duration::from_millis(500))))
        .await
        .expect("opens");
    let big = format!("{{\"text\": \"{}\"}}", "a".repeat(8000));
    let outcome = bounded(async {
        for _ in 0..64 {
            if let Err(e) = s.send_text(big.clone(), &ctx).await {
                return e;
            }
        }
        panic!("64 sends of 8 KB all went through a server that reads nothing");
    })
    .await;
    assert!(matches!(outcome, GrpcError::Ended), "{outcome:?}");
    let events = finish(&s).await;
    assert_eq!(
        events.last().expect("end").data,
        "DEADLINE_EXCEEDED: the deadline passed"
    );
}

#[tokio::test]
async fn a_deadline_that_has_already_passed_fails_before_connecting() {
    let server = grpc_server().await;
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let e = plain()
        .call_grpc(&target, with_deadline(Some(Duration::ZERO)))
        .await
        .expect_err("no time left");
    assert!(matches!(e, GrpcError::DeadlineExceeded), "{e:?}");
    assert!(server.seen.all().is_empty());
}

#[tokio::test]
async fn cancel_after_the_end_changes_nothing() {
    let server = grpc_server().await;
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain()
        .call_grpc(&target, with_deadline(None))
        .await
        .expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    let before = finish(&s).await;
    bounded(s.cancel()).await;
    assert_eq!(s.events_since(0).events, before);
}

#[tokio::test]
async fn a_connection_dropped_mid_call_ends_once_with_an_error() {
    // Reads what the client sends until its first message shows up, then hangs up.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        if let Ok((mut tcp, _)) = listener.accept().await {
            let mut seen = Vec::new();
            let mut chunk = [0u8; 4096];
            let read = async {
                while !seen.windows(2).any(|w| w == b"hi") {
                    match tcp.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => seen.extend_from_slice(&chunk[..n]),
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(5), read).await;
        }
    });
    let url = format!("grpc://127.0.0.1:{port}");
    let (_d, c, ctx) = open(
        ROOT,
        &url,
        "/echo.Echo/ClientStream",
        MESSAGES,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain()
        .call_grpc(&target, with_deadline(None))
        .await
        .expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    let events = finish(&s).await;
    let ends: Vec<_> = kinds(&events)
        .into_iter()
        .filter(|k| *k == "Trailers" || *k == "Error")
        .collect();
    assert_eq!(ends, ["Error"], "{events:?}");
    assert_eq!(s.state(), GrpcState::Ended);
    assert!(matches!(s.send_saved(0, &ctx).await, Err(GrpcError::Ended)));
}
