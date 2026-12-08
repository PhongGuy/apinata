//! grpc_call bounds: 100 received messages, 64 KiB per event and 1 MiB in all, two calls at
//! once, and a client cancel.

use crate::common::grpc_server::{GrpcServer, grpc_server};
use crate::common::reflection_server::spawn;
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{data_of, grpc_item, kinds, start};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tonic::Status;

const SLEEP: &str = "{\"text\":\"sleep\"}";
const NAP: &str = "{\"text\":\"nap\"}";
const FULL: &str =
    "two grpc_call calls are already running; retry when one has finished; nothing was sent";

/// Waits until the server has seen `n` calls, for at most ten seconds.
async fn wait_for_calls(s: &GrpcServer, n: usize) {
    let started = Instant::now();
    while s.seen.all().len() < n {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the server saw {} calls",
            s.seen.all().len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_stream_past_100_replies_stops_at_100() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/ServerStream", "", "").await;
    let args = json!({"path": "g.yml", "data": ["{\"text\":\"m\",\"count\":150}"]});
    let r = server.ok("grpc_call", args).await;
    assert_eq!(r["end"], "count");
    assert_eq!(r["received"], 100);
    assert_eq!(data_of(&r, "received").len(), 100);
    assert_eq!(data_of(&r, "received")[99], "{\"text\":\"m99\"}");
    assert!(
        r.get("status").is_none() && r.get("status_name").is_none(),
        "{r}"
    );
}

#[tokio::test]
async fn large_replies_are_cut_and_the_result_stays_under_1_mib() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/ServerStream", "", "").await;
    let big = json!({"text": "x".repeat(100_000), "count": 20}).to_string();
    let r = server
        .ok("grpc_call", json!({"path": "g.yml", "data": [big]}))
        .await;
    assert_eq!((&r["end"], &r["received"]), (&json!("status"), &json!(20)));
    let events = r["events"].as_array().unwrap();
    assert!(serde_json::to_vec(events).unwrap().len() <= 1024 * 1024);
    let dropped = r["dropped"].as_u64().unwrap();
    assert!(dropped > 0, "{dropped}");
    // connecting, headers, sent, 20 received, trailers: kept plus dropped is every event.
    assert_eq!(events.len() as u64 + dropped, 24);
    let first = events.iter().find(|e| e["kind"] == "received").unwrap();
    assert_eq!(first["truncated"], true);
    assert!(
        first["data"].as_str().unwrap().len() <= 64 * 1024 + 32,
        "{}",
        first["data"].as_str().unwrap().len()
    );
    assert!(kinds(&r).len() < 24);
}

#[tokio::test]
async fn a_third_concurrent_call_is_refused_at_once() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Unary", "", "").await;
    let slow = json!({"path": "g.yml", "data": [SLEEP], "max_ms": 3000});
    let first = server.start_call("grpc_call", slow.clone()).await;
    let second = server.start_call("grpc_call", slow.clone()).await;
    wait_for_calls(&s, 2).await;
    let e = server.err("grpc_call", slow).await;
    assert_eq!(e, FULL);
    first.await_response().await.expect("first finished");
    second.await_response().await.expect("second finished");
    assert_eq!(s.seen.all().len(), 2);
}

#[tokio::test]
async fn a_cancelled_call_ends_and_frees_its_slot() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Unary", "", "").await;
    let sleep = json!({"path": "g.yml", "data": [SLEEP], "max_ms": 20000});
    let cancelled = server.start_call("grpc_call", sleep.clone()).await;
    let _held = server.start_call("grpc_call", sleep).await;
    wait_for_calls(&s, 2).await;
    cancelled.cancel(None).await.expect("cancel sent");
    // One slot stays held, so a call succeeds only once the cancelled one has given its back.
    let nap = json!({"path": "g.yml", "data": [NAP]});
    let started = Instant::now();
    loop {
        let r = server.call("grpc_call", nap.clone()).await;
        if r.is_error != Some(true) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the cancelled call kept its slot"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_cancel_during_schema_loading_sends_nothing_and_frees_its_slot() {
    // The first two reflection requests never answer; later ones are refused at once, so a
    // third call fails fast once a slot is free instead of hanging.
    let asked = Arc::new(AtomicUsize::new(0));
    let rs = spawn(move |_req| {
        let asked = Arc::clone(&asked);
        async move {
            if asked.fetch_add(1, Ordering::SeqCst) < 2 {
                std::future::pending::<()>().await;
            }
            Ok(Status::unimplemented("no such method").into_http())
        }
    })
    .await;
    let item = grpc_item(&rs.url, "/echo.Echo/Unary", false, "", "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("g.yml", &item)]).await;
    let args = json!({"path": "g.yml", "data": [NAP]});
    let cancelled = server.start_call("grpc_call", args.clone()).await;
    let _held = server.start_call("grpc_call", args.clone()).await;
    let started = Instant::now();
    while rs.seen.paths().len() < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "reflection not reached"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cancelled.cancel(None).await.expect("cancel sent");
    let started = Instant::now();
    loop {
        let e = server.err("grpc_call", args.clone()).await;
        if e != FULL {
            assert!(e.ends_with("the call was not made"), "{e}");
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the cancelled call kept its slot"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let paths = rs.seen.paths();
    assert!(
        paths.iter().all(|p| p.contains("ServerReflection")),
        "{paths:?}"
    );
}
