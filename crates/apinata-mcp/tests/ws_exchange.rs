//! ws_exchange against the scripted peer: the events and each stop.

use crate::common::ws_peer::{Frame, Script, Then, peer};
use crate::common::{ROOT, TestServer};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub const MESSAGES: &str = "  message:\n    - title: first\n      selected: true\n      message:\n        type: text\n        data: \"hello {{who}}\"\n    - title: empty\n      selected: false\n      message:\n        type: text\n        data: \" \"\n    - title: second\n      selected: false\n      message:\n        type: json\n        data: '{\"n\":2}'\n";

/// A WebSocket item at `url`; `under` goes under `websocket:`, `top` after it.
pub fn ws_item(url: &str, under: &str, top: &str) -> String {
    format!(
        "info:\n  name: w\n  type: websocket\n  seq: 1\nwebsocket:\n  url: \"{url}\"\n{under}{top}"
    )
}

pub async fn start(url: &str, under: &str, top: &str) -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("w.yml", &ws_item(url, under, top)),
    ])
    .await
}

pub fn kinds(r: &Value) -> Vec<String> {
    r["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn an_exchange_sends_saved_messages_and_returns_the_events() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), MESSAGES, "").await;
    let args = json!({"path": "w.yml", "vars": {"who": "me"}, "until": {"idle_ms": 300}});
    let r = server.ok("ws_exchange", args).await;
    assert_eq!(r["url"], p.ws("/ws"));
    assert_eq!(r["end"], "idle");
    assert_eq!(
        (
            r["sent"].as_u64(),
            r["received"].as_u64(),
            r["dropped"].as_u64()
        ),
        (Some(2), Some(2), Some(0))
    );
    let k = kinds(&r);
    assert_eq!(&k[..2], ["connecting", "opened"]);
    assert_eq!(k.last().map(String::as_str), Some("closed"));
    let sent = r["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "sent")
        .unwrap();
    assert_eq!(
        (&sent["title"], &sent["message_type"], &sent["data"]),
        (&json!("first"), &json!("text"), &json!("hello me"))
    );
    assert_eq!(
        r["close"],
        json!({"code": 1000, "reason": "", "by": "client"})
    );
    let at = r["events"][0]["at"].as_str().unwrap();
    assert!(
        at.len() == 24 && at.ends_with('Z') && at.as_bytes()[10] == b'T',
        "{at}"
    );
    assert_eq!(p.seen.with_prefix("recv: "), ["hello me", "{\"n\":2}"]);
}

#[tokio::test]
async fn a_server_close_ends_the_exchange_with_its_code_and_reason() {
    let p = peer(Script::open(Then::Say(vec![
        Frame::Text("hi".to_owned()),
        Frame::Close(4001, "bye"),
    ])))
    .await;
    let server = start(&p.ws("/ws"), "", "").await;
    let r = server
        .ok("ws_exchange", json!({"path": "w.yml", "messages": []}))
        .await;
    assert_eq!(r["end"], "closed");
    assert_eq!(
        r["close"],
        json!({"code": 4001, "reason": "bye", "by": "server"})
    );
    assert_eq!(r["received"], 1);
}

#[tokio::test]
async fn count_and_max_ms_stop_an_exchange() {
    let frames = ["a", "b", "c"].map(|w| Frame::Text(w.to_owned())).to_vec();
    let p = peer(Script::open(Then::Say(frames))).await;
    let server = start(&p.ws("/ws"), "", "").await;
    let r = server
        .ok(
            "ws_exchange",
            json!({"path": "w.yml", "messages": [], "until": {"count": 2}}),
        )
        .await;
    assert_eq!(r["end"], "count");
    assert_eq!(kinds(&r).iter().filter(|k| *k == "received").count(), 2);

    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), "", "").await;
    let started = Instant::now();
    let args = json!({"path": "w.yml", "messages": [], "until": {"idle_ms": 10000, "max_ms": 500}});
    let r = server.ok("ws_exchange", args).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(r["end"], "max_time");
}
