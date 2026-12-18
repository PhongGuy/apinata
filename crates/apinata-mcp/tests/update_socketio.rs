//! read_request shows a Socket.IO request's own section and update_request writes it as the
//! app's editors do.

use crate::common;
use crate::session_echo::{SIO_BARE, echo_of, refused, stamp, via_core};

use apinata_core::{SioMessage, SioSettings};
use common::{ROOT, TestServer, request};
use serde_json::json;

const SIO_FULL: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 2\n\nsocketio:\n  url: http://127.0.0.1:9/sio\n  path: /ws/\n  namespace: /admin\n  connectAuth: '{\"token\": \"{{token}}\"}'\n  message:\n    - title: hello\n      selected: true\n      event: greet\n      args: '[\"hi\"]'\n      ack: false\n  auth: inherit\n\nsettings:\n  timeout: 1500\n  ackTimeout: 2000\n";

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("chat.yml", SIO_FULL),
        ("bare.yml", SIO_BARE),
        ("get.yml", &request("Get", 9, "GET", "http://127.0.0.1:9/")),
    ])
    .await
}

#[tokio::test]
async fn a_socketio_read_shows_its_section_and_other_kinds_do_not() {
    let server = start().await;
    let doc = server.ok("read_request", json!({"path": "chat.yml"})).await;
    assert_eq!(
        doc["socketio"],
        json!({
            "path": "/ws/",
            "namespace": "/admin",
            "connect_auth": "{\"token\": \"{{token}}\"}",
            "settings": {"timeout_ms": 1500, "ack_timeout_ms": 2000},
            "messages": [{"title": "hello", "selected": true, "event": "greet",
                          "args": "[\"hi\"]", "ack": false}]
        })
    );
    let bare = server.ok("read_request", json!({"path": "bare.yml"})).await;
    assert_eq!(
        bare["socketio"],
        json!({"path": "/socket.io/", "namespace": "/", "connect_auth": null,
               "settings": {"timeout_ms": 0, "ack_timeout_ms": 10000}, "messages": []})
    );
    let http = server.ok("read_request", json!({"path": "get.yml"})).await;
    assert!(http.get("socketio").is_none(), "{http}");
    assert!(bare.get("websocket").is_none(), "{bare}");
}

#[tokio::test]
async fn every_part_is_written_as_core_writes_it() {
    let server = start().await;
    let section = json!({
        "path": "/io/",
        "namespace": "/chat",
        "connect_auth": "{\"k\": 1}",
        "settings": {"timeout_ms": 500, "ack_timeout_ms": 700},
        "messages": [
            {"title": "join", "selected": false, "event": "join", "args": "[\"room\"]", "ack": true},
            {"title": "say", "selected": true, "event": "say", "args": "[{\"t\": \"hi\"}]", "ack": false}
        ]
    });
    for (rel, text) in [("chat.yml", SIO_FULL), ("bare.yml", SIO_BARE)] {
        let saved = server
            .ok("update_request", json!({"path": rel, "socketio": section}))
            .await;
        assert_eq!(saved["socketio"], section, "{rel}");
        let expected = via_core(text, |r| {
            r.set_sio_path("/io/").expect("path");
            r.set_sio_namespace("/chat").expect("namespace");
            r.set_sio_connect_auth(Some("{\"k\": 1}")).expect("auth");
            r.set_sio_settings(SioSettings::new(500, 700))
                .expect("settings");
            let mut join = SioMessage::new("join", "join", "[\"room\"]");
            join.ack = true;
            let mut say = SioMessage::new("say", "say", "[{\"t\": \"hi\"}]");
            say.selected = true;
            r.set_sio_messages(&[join, say]).expect("messages");
        });
        assert_eq!(stamp(&server, rel).0, expected, "{rel}");
    }
}

#[tokio::test]
async fn a_null_connect_auth_removes_it() {
    let server = start().await;
    let mut doc = echo_of(&server, "chat.yml").await;
    doc["socketio"]["connect_auth"] = json!(null);
    let saved = server.ok("update_request", doc).await;
    assert_eq!(saved["socketio"]["connect_auth"], json!(null));
    let expected = via_core(SIO_FULL, |r| r.set_sio_connect_auth(None).expect("auth"));
    assert_eq!(stamp(&server, "chat.yml").0, expected);
}

#[tokio::test]
async fn a_section_without_connect_auth_is_refused_and_writes_nothing() {
    let server = start().await;
    let before = stamp(&server, "chat.yml");
    let mut doc = echo_of(&server, "chat.yml").await;
    let section = doc["socketio"].as_object_mut().expect("a section");
    section.remove("connect_auth");
    assert!(refused(&server, "update_request", doc).await);
    assert_eq!(stamp(&server, "chat.yml"), before);
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "update_request")
        .expect("listed");
    // The schema's required list is written by hand; hold it to every key of the section.
    let doc = &tool.input_schema["$defs"]["SocketioDoc"];
    let mut required: Vec<&str> = (doc["required"].as_array().expect("required").iter())
        .filter_map(|name| name.as_str())
        .collect();
    required.sort_unstable();
    let mut keys: Vec<&str> = (doc["properties"].as_object().expect("properties").keys())
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(required, keys);
    assert!(required.contains(&"connect_auth"), "{required:?}");
}

#[tokio::test]
async fn an_echoed_socketio_read_writes_nothing() {
    let server = start().await;
    // A lone mapping is one saved event, as older files write it.
    let lone = "info:\n  name: Lone\n  type: socketio\n  seq: 5\n\nsocketio:\n  url: http://127.0.0.1:9/sio\n  message:\n    title: one\n    event: greet\n    args: '[]'\n  auth: inherit\n";
    server.write("lone.yml", lone);
    for rel in ["chat.yml", "bare.yml", "lone.yml"] {
        let before = stamp(&server, rel);
        let doc = echo_of(&server, rel).await;
        assert!(doc["socketio"].is_object(), "{doc}");
        server.ok("update_request", doc).await;
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn a_socketio_section_on_another_kind_is_refused_and_writes_nothing() {
    let server = start().await;
    let section = echo_of(&server, "bare.yml").await["socketio"].clone();
    let before = stamp(&server, "get.yml");
    let err = server
        .err(
            "update_request",
            json!({"path": "get.yml", "name": "Renamed", "socketio": section}),
        )
        .await;
    assert!(
        err.contains("`socketio` cannot be set on HTTP requests"),
        "{err}"
    );
    assert_eq!(stamp(&server, "get.yml"), before);
}

#[tokio::test]
async fn an_unknown_key_in_the_section_is_refused_and_writes_nothing() {
    let server = start().await;
    let before = stamp(&server, "chat.yml");
    let mut in_section = echo_of(&server, "chat.yml").await;
    in_section["socketio"]["transports"] = json!(["websocket"]);
    let mut in_settings = echo_of(&server, "chat.yml").await;
    in_settings["socketio"]["settings"]["retries"] = json!(3);
    let mut in_message = echo_of(&server, "chat.yml").await;
    in_message["socketio"]["messages"][0]["binary"] = json!(true);
    for (what, mut doc) in [
        ("section", in_section),
        ("settings", in_settings),
        ("message", in_message),
    ] {
        doc["name"] = json!("Renamed");
        assert!(refused(&server, "update_request", doc).await, "{what}");
    }
    assert_eq!(stamp(&server, "chat.yml"), before);
}
