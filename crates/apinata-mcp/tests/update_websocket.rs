//! update_request writes a WebSocket request's settings and messages as the app's editors do.

use crate::common;
use crate::read_request::WS_ITEM;
use crate::session_echo::{WS_BARE, echo_of, refused, stamp, via_core};

use apinata_core::{WsMessage, WsSettings};
use common::{ROOT, TestServer, request};
use serde_json::json;

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("feed.yml", WS_ITEM),
        ("bare.yml", WS_BARE),
        ("get.yml", &request("Get", 9, "GET", "http://127.0.0.1:9/")),
    ])
    .await
}

#[tokio::test]
async fn settings_are_written_as_core_writes_them() {
    let server = start().await;
    for (rel, text) in [("feed.yml", WS_ITEM), ("bare.yml", WS_BARE)] {
        let mut doc = echo_of(&server, rel).await;
        doc["websocket"]["settings"] = json!({"timeout_ms": 3000, "keep_alive_interval_ms": 250});
        let saved = server.ok("update_request", doc).await;
        assert_eq!(
            saved["websocket"]["settings"],
            json!({"timeout_ms": 3000, "keep_alive_interval_ms": 250})
        );
        let expected = via_core(text, |r| {
            r.set_ws_settings(WsSettings::new(3000, 250)).expect("set");
        });
        assert_eq!(stamp(&server, rel).0, expected, "{rel}");
    }
}

#[tokio::test]
async fn messages_are_written_as_core_writes_them() {
    let server = start().await;
    let messages = json!([
        {"title": "ping", "selected": false, "type": "text", "data": "ping"},
        {"title": "sub", "selected": true, "type": "json", "data": "{\"op\": \"sub\"}"}
    ]);
    let saved = server
        .ok(
            "update_request",
            json!({"path": "feed.yml", "websocket": {
                "settings": {"timeout_ms": 1500, "keep_alive_interval_ms": 10000},
                "messages": messages}}),
        )
        .await;
    assert_eq!(saved["websocket"]["messages"], messages);
    let expected = via_core(WS_ITEM, |r| {
        let mut sub = WsMessage::new("sub", "json", "{\"op\": \"sub\"}");
        sub.selected = true;
        r.set_ws_messages(&[WsMessage::new("ping", "text", "ping"), sub])
            .expect("set");
    });
    assert_eq!(stamp(&server, "feed.yml").0, expected);
}

#[tokio::test]
async fn an_echoed_websocket_read_writes_nothing() {
    let server = start().await;
    // A lone mapping is one untitled message, as older files write it.
    let flat = "info:\n  name: Flat\n  type: websocket\n  seq: 5\n\nwebsocket:\n  url: ws://127.0.0.1:9/\n  message:\n    type: text\n    data: hello\n";
    server.write("flat.yml", flat);
    for rel in ["feed.yml", "bare.yml", "flat.yml"] {
        let before = stamp(&server, rel);
        let doc = echo_of(&server, rel).await;
        assert!(doc["websocket"].is_object(), "{doc}");
        server.ok("update_request", doc).await;
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn a_websocket_section_on_another_kind_is_refused_and_writes_nothing() {
    let server = start().await;
    let before = stamp(&server, "get.yml");
    let err = server
        .err(
            "update_request",
            json!({"path": "get.yml", "name": "Renamed", "websocket": {
                "settings": {"timeout_ms": 1, "keep_alive_interval_ms": 1}, "messages": []}}),
        )
        .await;
    assert!(
        err.contains("`websocket` cannot be set on HTTP requests"),
        "{err}"
    );
    assert_eq!(stamp(&server, "get.yml"), before);
}

#[tokio::test]
async fn an_unknown_key_in_the_section_is_refused_and_writes_nothing() {
    let server = start().await;
    let before = stamp(&server, "feed.yml");
    let args = json!({"path": "feed.yml", "websocket": {
        "settings": {"timeout_ms": 1, "keep_alive_interval_ms": 1, "retries": 3}, "messages": []}});
    assert!(refused(&server, "update_request", args).await);
    let mut in_section = echo_of(&server, "feed.yml").await;
    in_section["websocket"]["subprotocols"] = json!(["v1"]);
    let mut in_message = echo_of(&server, "feed.yml").await;
    assert!(in_message["websocket"]["messages"][0].is_object());
    in_message["websocket"]["messages"][0]["binary"] = json!(true);
    for (what, mut doc) in [("section", in_section), ("message", in_message)] {
        doc["name"] = json!("Renamed");
        assert!(refused(&server, "update_request", doc).await, "{what}");
    }
    assert_eq!(stamp(&server, "feed.yml"), before);
}
