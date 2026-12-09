//! send_request, ws_exchange and generate_code refuse a gRPC item (send_request points at grpc_call),
//! run_folder runs it beside the rest, and read_request shows it with its metadata and no HTTP sections.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::json;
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

/// `a.yml`, a GET of `<mock>/a`, and `rpc.yml`, a gRPC item whose URL is the mock.
async fn start(mock: &MockServer) -> TestServer {
    let uri = mock.uri();
    let http = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{uri}/a\"\n"
    );
    let grpc = format!(
        "info:\n  name: Greeter\n  type: grpc\n  seq: 2\n\ngrpc:\n  url: \"{uri}\"\n  method: /helloworld.Greeter/SayHello\n  metadata:\n    - name: x-trace\n      value: abc\n  auth: inherit\n"
    );
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &http),
        ("rpc.yml", &grpc),
    ])
    .await
}

/// The paths the mock has served, in order.
async fn served(mock: &MockServer) -> Vec<String> {
    let requests = mock.received_requests().await.expect("recorded");
    requests.iter().map(|r| r.url.path().to_owned()).collect()
}

#[tokio::test]
async fn send_request_points_a_grpc_item_to_grpc_call() {
    let mock = mock().await;
    let server = start(&mock).await;
    let e = server.err("send_request", json!({"path": "rpc.yml"})).await;
    assert_eq!(
        e,
        "`rpc.yml` is a gRPC request; call it with grpc_call; nothing was sent"
    );
    assert!(served(&mock).await.is_empty());
}

#[tokio::test]
async fn ws_exchange_and_generate_code_refuse_a_grpc_item() {
    let mock = mock().await;
    let server = start(&mock).await;
    let e = server.err("ws_exchange", json!({"path": "rpc.yml"})).await;
    assert!(
        e.contains("gRPC requests cannot be opened as WebSocket connections")
            && e.ends_with("nothing was sent"),
        "{e}"
    );
    let e = server
        .err(
            "generate_code",
            json!({"path": "rpc.yml", "target": "curl"}),
        )
        .await;
    assert!(
        e.contains("gRPC requests cannot be sent as HTTP requests"),
        "{e}"
    );
    assert!(served(&mock).await.is_empty());
}

#[tokio::test]
async fn run_folder_runs_a_grpc_item_beside_the_rest() {
    let mock = mock().await;
    let server = start(&mock).await;
    let result = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(result["load_errors"], json!([]), "{result}");
    assert!(result.get("skipped_files").is_none(), "{result}");
    let paths: Vec<&str> = result["results"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|r| r["path"].as_str().expect("a path"))
        .collect();
    assert_eq!(paths, ["a.yml", "rpc.yml"]);
    // The mock speaks no gRPC, so the item errors rather than passing.
    assert_eq!(result["results"][1]["outcome"], "errored", "{result}");
    assert!(served(&mock).await.contains(&"/a".to_owned()));
}

#[tokio::test]
async fn read_request_shows_a_grpc_item_with_its_metadata_and_no_http_sections() {
    let mock = mock().await;
    let server = start(&mock).await;
    let doc = server.ok("read_request", json!({"path": "rpc.yml"})).await;
    assert_eq!(doc["method"], "gRPC");
    assert_eq!(
        doc["headers"],
        json!([{"name": "x-trace", "value": "abc", "enabled": true}])
    );
    assert_eq!(doc["params"], json!([]));
    assert_eq!(doc["assertions"], json!([]));
    assert!(doc.get("settings").is_none(), "{doc}");
    assert!(doc.get("websocket").is_none(), "{doc}");
}
