//! The MCP server never spawns an MCP item and sends HTTP ones only from run_folder:
//! send_request, ws_exchange, generate_code and graphql_schema refuse it, run_folder skips
//! one without saved calls, and read_request shows it without HTTP-only sections.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::json;
use std::path::{Path, PathBuf};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn mock() -> MockServer {
    let mock = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock)
        .await;
    mock
}

/// `a.yml`, a GET of `<mock>/a`; `tools.yml`, an http MCP item at `<mock>/mcp`; and
/// `local.yml`, a stdio MCP item whose command would create the returned marker.
async fn start(mock: &MockServer) -> (TestServer, tempfile::TempDir, PathBuf) {
    let uri = mock.uri();
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("spawned");
    let http = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{uri}/a\"\n"
    );
    let tools = format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 2\n\nmcp:\n  transport: http\n  url: \"{uri}/mcp\"\n  auth: inherit\n"
    );
    let local = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 3\n\nmcp:\n  transport: stdio\n  command: touch\n  args:\n    - '{}'\n",
        marker.display()
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &http),
        ("tools.yml", &tools),
        ("local.yml", &local),
    ])
    .await;
    (server, dir, marker)
}

/// The paths the mock has served, in order.
async fn served(mock: &MockServer) -> Vec<String> {
    let requests = mock.received_requests().await.expect("recorded");
    requests.iter().map(|r| r.url.path().to_owned()).collect()
}

fn not_spawned(marker: &Path) {
    assert!(!marker.exists(), "the command ran");
}

#[tokio::test]
async fn send_request_refuses_both_transports() {
    let mock = mock().await;
    let (server, _d, marker) = start(&mock).await;
    // run_folder skips an item that runs a local command, so only the HTTP item is pointed there.
    let expected = [
        (
            "tools.yml",
            "`tools.yml` is an MCP request; call one of its tools with mcp_call, or run its saved calls and checks with run_folder on `tools.yml`; nothing was sent",
        ),
        (
            "local.yml",
            "`local.yml` is an MCP request that runs a local command; it is not run here; nothing was started",
        ),
    ];
    for (item, text) in expected {
        let e = server.err("send_request", json!({"path": item})).await;
        assert_eq!(e, text);
    }
    assert!(served(&mock).await.is_empty());
    not_spawned(&marker);
}

#[tokio::test]
async fn ws_exchange_refuses_an_mcp_item() {
    let mock = mock().await;
    let (server, _d, marker) = start(&mock).await;
    let e = server
        .err("ws_exchange", json!({"path": "local.yml"}))
        .await;
    assert!(
        e.contains("MCP requests cannot be opened as WebSocket connections")
            && e.ends_with("nothing was sent"),
        "{e}"
    );
    not_spawned(&marker);
}

#[tokio::test]
async fn generate_code_and_graphql_schema_refuse_an_mcp_item() {
    let mock = mock().await;
    let (server, _d, _m) = start(&mock).await;
    let e = server
        .err(
            "generate_code",
            json!({"path": "tools.yml", "target": "curl"}),
        )
        .await;
    assert!(
        e.contains("MCP requests cannot be sent as HTTP requests"),
        "{e}"
    );
    let _ = server
        .err("graphql_schema", json!({"path": "tools.yml"}))
        .await;
    assert!(served(&mock).await.is_empty());
}

#[tokio::test]
async fn run_folder_skips_mcp_items_without_calls_and_runs_the_rest() {
    let mock = mock().await;
    let (server, _d, marker) = start(&mock).await;
    let result = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(result["load_errors"], json!([]), "{result}");
    let skipped: Vec<&str> = result["skipped_files"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|s| s.as_str().expect("a skip note"))
        .collect();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    for item in ["tools.yml", "local.yml"] {
        assert!(
            skipped
                .iter()
                .any(|s| s.contains(item) && s.contains("it has no saved calls")),
            "{item}: {skipped:?}"
        );
    }
    assert_eq!(served(&mock).await, ["/a"]);
    not_spawned(&marker);
}

#[tokio::test]
async fn read_request_shows_an_mcp_item_without_http_sections() {
    let mock = mock().await;
    let (server, _d, _m) = start(&mock).await;
    let doc = server
        .ok("read_request", json!({"path": "tools.yml"}))
        .await;
    assert_eq!(doc["method"], "MCP");
    assert_eq!(doc["params"], json!([]));
    assert_eq!(doc["assertions"], json!([]));
    assert!(doc.get("settings").is_none(), "{doc}");
    assert!(doc.get("websocket").is_none(), "{doc}");
}
