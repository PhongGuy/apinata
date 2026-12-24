//! The HTTP failure modes a person meets when pointing an MCP item at the wrong server.

use crate::common::mcp::{connect, http_item, mcp_exec, mcp_item};
use crate::common::{ROOT, bounded};
use apinata_core::{ContextOptions, McpError};
use tokio::net::TcpListener;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn server(post: ResponseTemplate, get: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(post)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(get)
        .mount(&server)
        .await;
    server
}

fn endpoint_stream() -> ResponseTemplate {
    // A string body would set its own text/plain type over an inserted one.
    ResponseTemplate::new(200).set_body_raw(
        "event: endpoint\ndata: /messages?sessionId=1\n\n",
        "text/event-stream",
    )
}

#[tokio::test]
async fn an_http_sse_server_is_named_as_the_older_transport() {
    let s = server(ResponseTemplate::new(405), endpoint_stream()).await;
    let it = http_item(&format!("{}/sse", s.uri()), "", "");
    let err = connect(&it, &mcp_exec()).await.expect_err("legacy");
    assert!(matches!(err, McpError::LegacySse { .. }), "{err:?}");
    assert_eq!(
        err.to_string(),
        "this server uses the older HTTP+SSE transport, which is not supported"
    );
}

#[tokio::test]
async fn a_404_without_an_endpoint_stream_is_a_plain_connect_error() {
    let s = server(ResponseTemplate::new(404), ResponseTemplate::new(404)).await;
    let it = http_item(&format!("{}/mcp", s.uri()), "", "");
    let err = connect(&it, &mcp_exec()).await.expect_err("refused");
    assert!(
        matches!(&err, McpError::Connect { message, .. } if message.contains("404")),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_bearer_challenge_says_oauth_is_not_supported_yet() {
    let challenge = ResponseTemplate::new(401).insert_header(
        "www-authenticate",
        "Bearer resource_metadata=\"http://127.0.0.1/.well-known/oauth-protected-resource\"",
    );
    let s = server(challenge, ResponseTemplate::new(404)).await;
    let url = format!("{}/mcp", s.uri());
    let err = connect(&http_item(&url, "", ""), &mcp_exec())
        .await
        .expect_err("oauth");
    assert!(matches!(err, McpError::OAuthRequired { .. }), "{err:?}");
    assert_eq!(
        err.to_string(),
        format!("the server at {url} wants OAuth sign-in, which is not supported yet")
    );
}

#[tokio::test]
async fn a_basic_challenge_is_a_credentials_error_not_oauth() {
    let challenge =
        ResponseTemplate::new(401).insert_header("www-authenticate", "Basic realm=\"t\"");
    let s = server(challenge, ResponseTemplate::new(404)).await;
    let err = connect(&http_item(&format!("{}/mcp", s.uri()), "", ""), &mcp_exec())
        .await
        .expect_err("refused");
    assert!(
        matches!(&err, McpError::Connect { message, .. } if message.contains("401")),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_reserved_header_is_refused_before_any_request() {
    let s = server(ResponseTemplate::new(500), ResponseTemplate::new(404)).await;
    let under = "  headers:\n    - name: accept\n      value: text/plain\n";
    let err = connect(
        &http_item(&format!("{}/mcp", s.uri()), under, ""),
        &mcp_exec(),
    )
    .await
    .expect_err("refused");
    assert!(
        matches!(&err, McpError::ReservedHeader { name } if name == "accept"),
        "{err:?}"
    );
    assert!(s.received_requests().await.unwrap_or_default().is_empty());
}

#[tokio::test]
async fn the_mcp_post_carries_the_item_headers_and_no_accept_encoding() {
    let s = server(ResponseTemplate::new(500), ResponseTemplate::new(404)).await;
    // Repeated names fold as for an HTTP send, so the last row is the one sent.
    let under = "  headers:\n    - name: X-Team\n      value: core\n    - name: X-Team\n      value: edge\n";
    let _ = connect(
        &http_item(&format!("{}/mcp", s.uri()), under, ""),
        &mcp_exec(),
    )
    .await;
    let seen = s.received_requests().await.unwrap_or_default();
    let post = seen
        .iter()
        .find(|r| r.method.as_str() == "POST")
        .expect("a POST");
    assert_eq!(
        post.headers.get("x-team").and_then(|v| v.to_str().ok()),
        Some("edge")
    );
    assert!(post.headers.get("accept-encoding").is_none());
    assert!(post.headers.get("user-agent").is_none());
}

#[tokio::test]
async fn the_mcp_post_carries_a_non_ascii_header_value_as_its_utf8_bytes() {
    let s = server(ResponseTemplate::new(500), ResponseTemplate::new(404)).await;
    let under = "  headers:\n    - name: X-Team\n      value: caf\u{e9}\n";
    let _ = connect(
        &http_item(&format!("{}/mcp", s.uri()), under, ""),
        &mcp_exec(),
    )
    .await;
    let seen = s.received_requests().await.unwrap_or_default();
    let post = seen
        .iter()
        .find(|r| r.method.as_str() == "POST")
        .expect("a POST");
    assert_eq!(post.headers["x-team"].as_bytes(), "caf\u{e9}".as_bytes());
}

#[tokio::test]
async fn a_server_that_never_answers_times_out_at_the_connect_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let it = http_item(
        &format!("http://127.0.0.1:{port}/mcp"),
        "",
        "settings:\n  timeout: 300\n",
    );
    let err = bounded(connect(&it, &mcp_exec()))
        .await
        .expect_err("timed out");
    assert!(matches!(err, McpError::TimedOut { ms: 300 }), "{err:?}");
}

#[tokio::test]
async fn a_secret_echoed_in_an_error_body_is_masked() {
    let echo = ResponseTemplate::new(400).set_body_string("bad token s3cr3t-t0ken-value");
    let s = server(echo, ResponseTemplate::new(404)).await;
    let under = format!(
        "  url: \"{}/mcp\"\n  auth:\n    type: bearer\n    token: \"{{{{token}}}}\"\n",
        s.uri()
    );
    let options = ContextOptions::new().sensitive_env_var("token", "s3cr3t-t0ken-value");
    let err = connect(&mcp_item(ROOT, "http", &under, "", options), &mcp_exec())
        .await
        .expect_err("refused");
    let text = err.to_string();
    assert!(!text.contains("s3cr3t-t0ken-value"), "{text}");
    assert!(text.contains("[redacted]"), "{text}");
}

#[tokio::test]
async fn a_probe_that_hangs_ends_at_the_same_connect_timeout() {
    let hanging = ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(30));
    let s = server(ResponseTemplate::new(405), hanging).await;
    let it = http_item(
        &format!("{}/mcp", s.uri()),
        "",
        "settings:\n  timeout: 300\n",
    );
    let started = std::time::Instant::now();
    let err = bounded(connect(&it, &mcp_exec()))
        .await
        .expect_err("timed out");
    assert!(matches!(err, McpError::TimedOut { ms: 300 }), "{err:?}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn an_unknown_protocol_version_is_named() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|r: &wiremock::Request| {
            let asked: serde_json::Value = r.body_json().expect("json");
            let reply = crate::common::mcp::initialize_reply(&asked["id"], "2023-01-01");
            ResponseTemplate::new(200).set_body_json(reply)
        })
        .mount(&s)
        .await;
    let it = http_item(&format!("{}/mcp", s.uri()), "", "");
    let err = connect(&it, &mcp_exec()).await.expect_err("refused");
    let McpError::Connect { message, .. } = &err else {
        panic!("{err:?}");
    };
    assert_eq!(
        message,
        "the server chose MCP version 2023-01-01, which is not supported"
    );
}
