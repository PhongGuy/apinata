//! create_request makes WebSocket, Socket.IO, gRPC and MCP requests from the template the app
//! uses.

use crate::common;

use apinata_core::{Collection, ItemPath, RequestKind};
use common::{ROOT, TestServer};
use serde_json::json;
use std::fs;

const KINDS: [(&str, RequestKind); 4] = [
    ("websocket", RequestKind::Websocket),
    ("socketio", RequestKind::SocketIo),
    ("grpc", RequestKind::Grpc),
    ("mcp", RequestKind::Mcp),
];

/// The file core's own create writes for `kind` in an empty collection.
pub fn template(kind: RequestKind) -> String {
    let dir = tempfile::TempDir::new().expect("tempdir");
    fs::write(dir.path().join("opencollection.yml"), ROOT).expect("write");
    let mut c = Collection::open(dir.path()).expect("opens");
    let root = ItemPath::new("").expect("root");
    c.create_request_from_presets(&root, "New", Some(kind))
        .expect("created");
    fs::read_to_string(dir.path().join("New.yml")).expect("read")
}

#[tokio::test]
async fn a_created_session_request_has_the_apps_template_bytes() {
    for (name, kind) in KINDS {
        let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
        let made = server
            .ok(
                "create_request",
                json!({"parent": "", "name": "New", "kind": name}),
            )
            .await;
        assert_eq!(made, json!({"path": "New.yml"}), "{name}");
        let disk = fs::read_to_string(server.root().join("New.yml")).expect("read");
        assert_eq!(disk, template(kind), "{name}");
    }
}

#[tokio::test]
async fn a_created_session_request_takes_its_url() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let urls = [
        ("websocket", "ws://127.0.0.1:9/feed?x=1"),
        ("socketio", "http://127.0.0.1:9/chat"),
        ("grpc", "127.0.0.1:50051"),
    ];
    for (kind, url) in urls {
        let made = server
            .ok(
                "create_request",
                json!({"parent": "", "name": kind, "kind": kind, "url": url}),
            )
            .await;
        let doc = server
            .ok("read_request", json!({"path": made["path"]}))
            .await;
        assert_eq!(doc["url"], url, "{kind}");
    }
}

#[tokio::test]
async fn a_method_with_a_session_kind_is_refused_and_no_file_is_made() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    for (kind, _) in KINDS {
        let err = server
            .err(
                "create_request",
                json!({"parent": "", "name": "Bad", "kind": kind, "method": "POST"}),
            )
            .await;
        assert!(err.contains("no HTTP method"), "{kind}: {err}");
        assert!(!server.root().join("Bad.yml").exists(), "{kind}");
    }
}

#[tokio::test]
async fn a_url_with_kind_mcp_is_refused_and_no_file_is_made() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let err = server
        .err(
            "create_request",
            json!({"parent": "", "name": "Bad", "kind": "mcp", "url": "http://127.0.0.1:9/mcp"}),
        )
        .await;
    assert!(err.contains("without a URL"), "{err}");
    assert!(!server.root().join("Bad.yml").exists());
}

#[tokio::test]
async fn create_requests_description_names_the_session_kinds() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "create_request")
        .expect("listed");
    let text = tool.description.as_deref().unwrap_or_default();
    for word in ["`websocket`", "`socketio`", "`grpc`", "`mcp`", "`method`"] {
        assert!(text.contains(word), "{word}: {text}");
    }
}
