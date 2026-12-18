//! Echoing a session-kind read back through update_request writes nothing, and the helpers the
//! kind-section modules share.

use crate::common;

use crate::update_mcp::MCP_STDIO;
use apinata_core::{RequestFile, SioSettings, WsSettings};
use common::{ROOT, TestServer, request};
use serde_json::{Value, json};
use std::fs;
use std::time::SystemTime;

pub const WS_BARE: &str = "info:\n  name: Feed\n  type: websocket\n  seq: 1\n\nwebsocket:\n  url: ws://127.0.0.1:9/feed\n";
pub const SIO_BARE: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 2\n\nsocketio:\n  url: http://127.0.0.1:9/sio\n  auth: inherit\n";
/// A gRPC item whose method type is an unknown name and whose proto path is blank, with one
/// assertion: the values an echo is most likely to disturb.
pub const GRPC_ODD: &str = "info:\n  name: Greeter\n  type: grpc\n  seq: 3\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /pkg.Greeter/Hello\n  methodType: duplex\n  protoFilePath: \"\"\n  metadata:\n    - name: x-trace\n      value: abc\n  message:\n    - title: message 1\n      message: \"{}\"\n  auth: inherit\n\nruntime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"0\"\n";

/// The bytes `text` holds after `edit` and a save through core, the writer the app uses.
pub fn via_core(text: &str, edit: impl FnOnce(&mut RequestFile)) -> String {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("r.yml");
    fs::write(&path, text).expect("write");
    let mut r = RequestFile::load(&path).expect("loads");
    edit(&mut r);
    r.save().expect("saves");
    fs::read_to_string(&path).expect("read back")
}

/// A collection file's bytes and modification time.
pub fn stamp(server: &TestServer, rel: &str) -> (String, SystemTime) {
    let path = server.root().join(rel);
    let modified = fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");
    (fs::read_to_string(&path).expect("read"), modified)
}

/// What an agent sends to echo a read: read_request's document plus `path`.
pub async fn echo_of(server: &TestServer, rel: &str) -> Value {
    let mut doc = server.ok("read_request", json!({"path": rel})).await;
    doc["path"] = json!(rel);
    doc
}

/// Whether the call was refused, as a tool error or as an argument error.
pub async fn refused(server: &TestServer, tool: &str, args: Value) -> bool {
    match server.try_call(tool, args).await {
        Err(_) => true,
        Ok(result) => result.is_error == Some(true),
    }
}

async fn sessions() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("ws.yml", WS_BARE),
        ("sio.yml", SIO_BARE),
        ("rpc.yml", GRPC_ODD),
    ])
    .await
}

/// `edit` through core leaves the file clean, and a save keeps its bytes and its mtime.
fn untouched(text: &str, edit: impl FnOnce(&mut RequestFile)) {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("r.yml");
    fs::write(&path, text).expect("write");
    let before = fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");
    let mut r = RequestFile::load(&path).expect("loads");
    edit(&mut r);
    assert!(!r.is_dirty(), "the edit left the file dirty");
    r.save().expect("saves");
    assert_eq!(fs::read_to_string(&path).expect("read"), text);
    let after = fs::metadata(&path)
        .expect("metadata")
        .modified()
        .expect("mtime");
    assert_eq!(after, before);
}

#[test]
fn websocket_settings_equal_to_what_a_bare_file_reads_write_nothing() {
    untouched(WS_BARE, |r| {
        assert_eq!(r.ws_settings(), WsSettings::new(0, 0));
        r.set_ws_settings(WsSettings::new(0, 0)).expect("set");
    });
}

#[test]
fn socketio_settings_equal_to_what_a_bare_file_reads_write_nothing() {
    untouched(SIO_BARE, |r| {
        assert_eq!(r.sio_settings(), SioSettings::new(0, 10000));
        r.set_sio_settings(SioSettings::new(0, 10000)).expect("set");
    });
}

#[tokio::test]
async fn the_shared_fields_of_an_echoed_session_read_write_nothing() {
    let server = sessions().await;
    for rel in ["ws.yml", "sio.yml", "rpc.yml"] {
        let before = stamp(&server, rel);
        let mut doc = echo_of(&server, rel).await;
        // The kind sections have their own modules; here only the fields every kind shares.
        let fields = doc.as_object_mut().expect("a document");
        for section in ["websocket", "socketio", "grpc"] {
            fields.remove(section);
        }
        assert!(
            doc.get("method").is_some() && doc.get("body").is_some(),
            "{doc}"
        );
        server.ok("update_request", doc).await;
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn a_changed_http_field_on_a_session_request_is_refused_and_writes_nothing() {
    let server = sessions().await;
    let changes = [
        ("method", json!("POST")),
        (
            "params",
            json!([{"name": "q", "value": "1", "kind": "query"}]),
        ),
        ("body", json!({"type": "text", "text": "x"})),
        ("sync_query", json!("url")),
    ];
    for rel in ["ws.yml", "sio.yml", "rpc.yml"] {
        let before = stamp(&server, rel);
        for (field, value) in &changes {
            let mut args = json!({"path": rel, "name": "Renamed"});
            args[*field] = value.clone();
            let err = server.err("update_request", args).await;
            let named = if *field == "sync_query" {
                "params"
            } else {
                *field
            };
            assert!(
                err.contains(&format!("`{named}` cannot be set on")),
                "{rel} {field}: {err}"
            );
        }
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn http_settings_on_a_session_request_are_refused_and_write_nothing() {
    let server = sessions().await;
    server.write("mcp.yml", MCP_STDIO);
    // The settings an HTTP read shows, so the refusal is for the kind and not for the shape.
    server.write("get.yml", &request("Get", 9, "GET", "http://127.0.0.1:9/"));
    let settings = echo_of(&server, "get.yml").await["settings"].clone();
    assert!(settings.is_object(), "{settings}");
    for rel in ["ws.yml", "sio.yml", "rpc.yml", "mcp.yml"] {
        let before = stamp(&server, rel);
        let mut echoed = echo_of(&server, rel).await;
        assert!(echoed.get("settings").is_none(), "{echoed}");
        echoed["settings"] = settings.clone();
        let bare = json!({"path": rel, "name": "Renamed", "settings": settings});
        for args in [bare, echoed] {
            let err = server.err("update_request", args).await;
            assert!(err.contains("`settings` cannot be set on"), "{rel}: {err}");
        }
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn assertions_on_a_socket_request_are_refused_and_write_nothing() {
    let server = sessions().await;
    for rel in ["ws.yml", "sio.yml"] {
        let before = stamp(&server, rel);
        let err = server
            .err(
                "update_request",
                json!({"path": rel, "name": "Renamed", "assertions": [
                    {"expression": "res.status", "operator": "eq", "value": "101"}]}),
            )
            .await;
        assert!(
            err.contains("`assertions` cannot be set on"),
            "{rel}: {err}"
        );
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn a_grpc_read_lists_its_assertions_and_an_echo_keeps_them() {
    let server = sessions().await;
    let doc = server.ok("read_request", json!({"path": "rpc.yml"})).await;
    assert_eq!(
        doc["assertions"],
        json!([{"expression": "res.status", "operator": "eq", "value": "0", "enabled": true}])
    );
    let ws = format!(
        "{WS_BARE}\nruntime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"101\"\n"
    );
    server.write("ws-asserts.yml", &ws);
    let doc = server
        .ok("read_request", json!({"path": "ws-asserts.yml"}))
        .await;
    assert_eq!(doc["assertions"], json!([]), "{doc}");
    // The empty list of that read is not an order to clear the assertions the file keeps.
    let before = stamp(&server, "ws-asserts.yml");
    let echo = echo_of(&server, "ws-asserts.yml").await;
    server.ok("update_request", echo).await;
    assert_eq!(stamp(&server, "ws-asserts.yml"), before);
}
