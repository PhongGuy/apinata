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

/// A server that answers each call's headers at once, never replies further, and reports on
/// `ended` when a request stream stops: `None` for a clean end, else the reset's error chain.
async fn watching_server() -> (String, tokio::sync::mpsc::UnboundedReceiver<Option<String>>) {
    use http_body_util::BodyExt as _;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (ended, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let ended = ended.clone();
            let service =
                hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let ended = ended.clone();
                    async move {
                        let mut body = req.into_body();
                        tokio::spawn(async move {
                            let reset = loop {
                                match body.frame().await {
                                    Some(Ok(_)) => {}
                                    Some(Err(e)) => break Some(chain(&e)),
                                    None => break None,
                                }
                            };
                            let _ = ended.send(reset);
                        });
                        let silent = futures_util::stream::pending::<
                            Result<hyper::body::Frame<bytes::Bytes>, std::convert::Infallible>,
                        >();
                        let res = http::Response::builder()
                            .header("content-type", "application/grpc")
                            .body(http_body_util::StreamBody::new(silent))
                            .expect("response");
                        Ok::<_, std::convert::Infallible>(res)
                    }
                });
            tokio::spawn(async move {
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .http2_only()
                .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                .await;
            });
        }
    });
    (format!("grpc://127.0.0.1:{port}"), rx)
}

/// `e` and its sources, joined.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    text
}

/// Opens `method` on the watching server with `deadline`, sends one message and waits for the
/// reply headers; then `end` ends the call and the server must see its request stream reset
/// while the session is still held.
async fn the_server_sees_the_stream_stop(method: &str, deadline: Option<Duration>, cancel: bool) {
    let (url, mut ended) = watching_server().await;
    let (_d, c, ctx) = open(ROOT, &url, method, MESSAGES, "", ContextOptions::new());
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain()
        .call_grpc(&target, with_deadline(deadline))
        .await
        .expect("opens");
    s.send_saved(0, &ctx).await.expect("sent");
    bounded(async {
        while !kinds(&s.events_since(0).events).contains(&"Headers") {
            s.changed().await;
        }
    })
    .await;
    if cancel {
        bounded(s.cancel()).await;
    }
    finish(&s).await;
    let reset = tokio::time::timeout(Duration::from_secs(5), ended.recv())
        .await
        .expect("the server's request stream stops after the call ends")
        .expect("reported")
        .expect("a reset, not a clean end of the request stream");
    // h2's text for RST_STREAM(CANCEL).
    assert!(reset.contains("stream no longer needed"), "{reset}");
    assert_eq!(s.state(), GrpcState::Ended);
}

#[tokio::test]
async fn cancel_stops_the_request_stream_at_the_server() {
    the_server_sees_the_stream_stop("/echo.Echo/Bidi", None, true).await;
    the_server_sees_the_stream_stop("/echo.Echo/ClientStream", None, true).await;
}

#[tokio::test]
async fn the_deadline_stops_the_request_stream_at_the_server() {
    let deadline = Some(Duration::from_secs(2));
    the_server_sees_the_stream_stop("/echo.Echo/Bidi", deadline, false).await;
    the_server_sees_the_stream_stop("/echo.Echo/ClientStream", deadline, false).await;
}

/// A server that answers each call's headers and then never reads the request body, so its
/// HTTP/2 receive window stays full once the client has sent a window's worth.
async fn stalled_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let service = hyper::service::service_fn(
                |req: hyper::Request<hyper::body::Incoming>| async move {
                    // Holding the body unread keeps the window closed for as long as the call lives.
                    let held = req.into_body();
                    let silent = futures_util::stream::once(async move {
                        let _held = held;
                        std::future::pending::<
                            Result<hyper::body::Frame<bytes::Bytes>, std::convert::Infallible>,
                        >()
                        .await
                    });
                    let res = http::Response::builder()
                        .header("content-type", "application/grpc")
                        .body(http_body_util::StreamBody::new(silent))
                        .expect("response");
                    Ok::<_, std::convert::Infallible>(res)
                },
            );
            tokio::spawn(async move {
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .http2_only()
                .serve_connection(hyper_util::rt::TokioIo::new(tcp), service)
                .await;
            });
        }
    });
    format!("grpc://127.0.0.1:{port}")
}

#[tokio::test]
async fn cancel_ends_a_call_whose_body_waits_for_the_send_window() {
    let url = stalled_server().await;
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
    // Far more than the 64 KiB initial window, so the body parks waiting for capacity.
    let big = format!("{{\"text\":\"{}\"}}", "x".repeat(4 * 1024 * 1024));
    s.send_text(big, &ctx).await.expect("queued");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(5), s.cancel())
        .await
        .expect("cancel returns promptly");
    tokio::time::timeout(Duration::from_secs(5), s.ended())
        .await
        .expect("the call ends promptly");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(s.state(), GrpcState::Ended);
    let events = s.events_since(0).events;
    assert_eq!(
        events.last().expect("end").data,
        "CANCELLED: the call was cancelled",
        "{events:?}"
    );
}
