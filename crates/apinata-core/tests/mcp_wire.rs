//! What rmcp's streamable-HTTP client sends on its own, observed with wiremock: the headers of
//! its first POST and whether a failed initialize is retried.

use rmcp::ServiceExt as _;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use std::time::Duration;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Starts a server answering every POST with `status`, connects rmcp's client to it with a
/// plain reqwest client, and returns the requests the server saw.
async fn first_contact(status: u16) -> Vec<wiremock::Request> {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;
    let config = StreamableHttpClientTransportConfig::with_uri(format!("{}/mcp", server.uri()));
    let transport = StreamableHttpClientTransport::with_client(reqwest::Client::new(), config);
    let outcome = tokio::time::timeout(Duration::from_secs(10), ().serve(transport)).await;
    assert!(
        matches!(outcome, Ok(Err(_))),
        "the connect failed without hanging"
    );
    server.received_requests().await.unwrap_or_default()
}

#[tokio::test]
async fn the_first_post_carries_only_rmcps_own_headers() {
    let seen = first_contact(500).await;
    let mut names: Vec<String> = seen[0].headers.keys().map(|k| k.to_string()).collect();
    names.sort();
    assert_eq!(seen[0].method.as_str(), "POST");
    assert_eq!(names, EXPECTED_HEADERS);
}

#[tokio::test]
async fn a_failed_initialize_is_not_retried() {
    for status in [500, 503, 404] {
        let seen = first_contact(status).await;
        assert_eq!(seen.len(), 1, "status {status}: {seen:?}");
    }
}

#[tokio::test]
async fn the_fixture_answers_rmcps_own_client() {
    let server = crate::common::mcp_server::mcp_server(Default::default()).await;
    let config = StreamableHttpClientTransportConfig::with_uri(server.url.clone());
    let transport = StreamableHttpClientTransport::with_client(reqwest::Client::new(), config);
    let client = ().serve(transport).await.expect("connects");
    let tools = client.peer().list_all_tools().await.expect("tools");
    assert_eq!(tools.len(), 6);
    client.cancel().await.expect("closes");
}

#[tokio::test]
async fn the_fixture_replies_with_sse() {
    let server = crate::common::mcp_server::mcp_server(Default::default()).await;
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}
    });
    let reply = reqwest::Client::new()
        .post(&server.url)
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .body(init.to_string())
        .send()
        .await
        .expect("answered");
    let kind = reply
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(kind.starts_with("text/event-stream"), "{kind}");
}

/// The first POST's header names with a default reqwest client and no item headers.
/// `accept-encoding` comes from the workspace reqwest's decoder features on `Client::new()`;
/// core's base builder turns those off, so a real MCP connect sends no `accept-encoding`.
const EXPECTED_HEADERS: &[&str] = &[
    "accept",
    "accept-encoding",
    "content-length",
    "content-type",
    "host",
];
