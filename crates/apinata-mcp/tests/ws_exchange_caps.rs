//! ws_exchange bounds: the result's byte cap, the two-call limit and a client cancel.

use crate::common::ws_peer::{Frame, Script, Then, peer};
use crate::ws_exchange::start;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn a_flood_is_cut_at_256_kib_and_the_rest_counted() {
    let frames = vec![
        Frame::Flood {
            count: 150,
            size: 4096,
        },
        Frame::Close(1000, ""),
    ];
    let p = peer(Script::open(Then::Say(frames))).await;
    let server = start(&p.ws("/ws"), "", "").await;
    let r = server
        .ok("ws_exchange", json!({"path": "w.yml", "messages": []}))
        .await;
    let events = r["events"].as_array().unwrap();
    assert!(serde_json::to_vec(&r["events"]).unwrap().len() <= 256 * 1024);
    assert_eq!(r["received"], 150);
    assert!(r["dropped"].as_u64().unwrap() > 0, "{}", r["dropped"]);
    // connecting + opened + 150 received + closed
    assert_eq!(events.len() as u64 + r["dropped"].as_u64().unwrap(), 153);
    assert_eq!(r["close"]["by"], "server");
}

#[tokio::test]
async fn a_long_message_is_cut_to_16_kib_and_marked() {
    let p = peer(Script::open(Then::Say(vec![
        Frame::Text("x".repeat(40_000)),
        Frame::Close(1000, ""),
    ])))
    .await;
    let server = start(&p.ws("/ws"), "", "").await;
    let r = server
        .ok("ws_exchange", json!({"path": "w.yml", "messages": []}))
        .await;
    let got = r["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "received")
        .unwrap();
    // The cut may append a short marker, so allow for it beyond the 16 KiB of data.
    assert!(got["data"].as_str().unwrap().len() <= 16 * 1024 + 64);
    assert_eq!(
        (&got["truncated"], &got["size"]),
        (&json!(true), &json!(40_000))
    );
}

#[tokio::test]
async fn a_third_concurrent_exchange_is_refused_at_once() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), "", "").await;
    let slow =
        json!({"path": "w.yml", "messages": [], "until": {"idle_ms": 10000, "max_ms": 3000}});
    let first = server.start_call("ws_exchange", slow.clone()).await;
    let second = server.start_call("ws_exchange", slow.clone()).await;
    p.seen
        .until(|l| l.iter().filter(|l| l.starts_with("path: ")).count() >= 2)
        .await;
    let e = server.err("ws_exchange", slow).await;
    assert!(
        e.contains("already running") && e.ends_with("nothing was sent"),
        "{e}"
    );
    assert_eq!(
        e,
        "two ws_exchange calls are already running; retry when one has finished; nothing was sent"
    );
    first.await_response().await.expect("first finished");
    second.await_response().await.expect("second finished");
    assert_eq!(p.seen.with_prefix("path: ").len(), 2);
}

#[tokio::test]
async fn a_cancelled_exchange_closes_its_socket() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), "", "").await;
    let args =
        json!({"path": "w.yml", "messages": [], "until": {"idle_ms": 10000, "max_ms": 20000}});
    let handle = server.start_call("ws_exchange", args).await;
    p.seen
        .until(|l| l.iter().any(|l| l.starts_with("path: ")))
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    handle.cancel(None).await.expect("cancel sent");
    let seen = p
        .seen
        .until(|l| l.iter().any(|l| l.starts_with("close: ")))
        .await;
    assert!(seen.iter().any(|l| l == "close: 1000"), "{seen:?}");
}
