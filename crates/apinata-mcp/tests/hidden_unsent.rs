//! A tool error for a request that was never sent names the hidden characters the request
//! holds, and no such error holds a secret. An MCP item names its session's warning once.

use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{MESSAGES, start as grpc_start};
use crate::run_folder_mcp::mcp_item;
use crate::ws_exchange::start as ws_start;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CLIENT_SECRET: &str = "cs-77aa-SECRET";
/// A secret variable's value, which no tool result may hold.
const PIN: &str = "PIN-5d1e-SECRET";

const IN_URL: &str = "hidden character U+202E in the URL";
const IN_VALUE: &str = "hidden character U+200B in the value of header \"X-Token\"";
const IN_KEY: &str = "hidden character U+200B in the value of header \"X-Key\"";

/// A provider whose token endpoint answers 401.
async fn denying() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{\"error\":\"invalid_client\"}"))
        .mount(&s)
        .await;
    s
}

/// A local address nothing listens on.
fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    format!("http://{}", listener.local_addr().expect("addr"))
}

/// Client-credentials auth lines against `provider`, indented under an `auth:` key.
fn auth(provider: &str) -> String {
    format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{provider}/token\"\n    credentials:\n      clientId: app\n      clientSecret: {CLIENT_SECRET}\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    )
}

/// A GET with a hidden character in its URL and in `X-Token`, then `rest` under `http:`.
fn marked_get(name: &str, seq: u32, url: &str, rest: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}/a\u{202e}b\"\n  headers:\n    - name: X-Token\n      value: \"a\u{200b}b\"\n{rest}"
    )
}

/// An `X-Key` row with a zero-width space, under a kind's block as `name`.
fn key_row(name: &str) -> String {
    format!("  {name}:\n    - name: X-Key\n      value: \"a\u{200b}b\"\n")
}

fn ends_with_warnings(error: &str, warnings: &[&str]) -> bool {
    let tail: String = (warnings.iter())
        .map(|w| format!("; warning: {w}"))
        .collect();
    error.ends_with(&tail)
}

#[tokio::test]
async fn send_request_names_the_warnings_when_the_token_fetch_is_refused() {
    let s = denying().await;
    // A header named after a secret, and one holding it, must not bring the secret along.
    let rest = format!(
        "    - name: \"{{{{label}}}}\"\n      value: \"c\u{200b}d\"\n    - name: X-Pin\n      value: \"{{{{pin}}}}\"\n{}",
        auth(&s.uri())
    );
    let env = "name: dev\nvariables:\n  - name: pin\n    secret: true\n  - name: label\n    secret: true\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", env),
        ("r.yml", &marked_get("r", 1, &s.uri(), &rest)),
    ])
    .await;
    server.set_secret("dev", "pin", &format!("{PIN}\u{200b}"));
    server.set_secret("dev", "label", &format!("X-{PIN}"));
    let e = server
        .err(
            "send_request",
            json!({"path": "r.yml", "environment": "dev"}),
        )
        .await;
    assert!(e.contains("only the token request was sent"), "{e}");
    let wanted = [
        IN_URL,
        IN_VALUE,
        "hidden character U+200B in the value of header \"{{label}}\"",
        "hidden character U+200B in the value of header \"X-Pin\", from variable \"pin\"",
    ];
    assert!(ends_with_warnings(&e, &wanted), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
    assert!(!e.contains(PIN), "{e}");
}

#[tokio::test]
async fn send_request_names_the_warnings_when_the_token_endpoint_is_unreachable() {
    let r = marked_get("r", 1, "http://127.0.0.1:9", &auth(&closed_port()));
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("r.yml", &r)]).await;
    let e = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(ends_with_warnings(&e, &[IN_URL, IN_VALUE]), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
}

#[tokio::test]
async fn send_request_names_the_warnings_when_the_connect_fails_or_the_host_is_refused() {
    let r = marked_get("r", 1, &closed_port(), "");
    // A Host header naming another host is refused before anything is sent.
    let fronted = marked_get(
        "f",
        2,
        "http://127.0.0.1:9",
        "    - name: Host\n      value: other.test\n",
    );
    // A host the user has not approved is refused by the executor.
    let remote = marked_get("x", 3, "http://remote.example.test", "");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &r),
        ("f.yml", &fronted),
        ("x.yml", &remote),
    ])
    .await;
    for item in ["r.yml", "f.yml", "x.yml"] {
        let e = server.err("send_request", json!({"path": item})).await;
        assert!(ends_with_warnings(&e, &[IN_URL, IN_VALUE]), "{item}: {e}");
    }
    let clean = marked_get("c", 4, &closed_port(), "")
        .replace('\u{202e}', "")
        .replace('\u{200b}', "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("c.yml", &clean)]).await;
    let e = server.err("send_request", json!({"path": "c.yml"})).await;
    assert!(!e.contains("warning"), "{e}");
}

#[tokio::test]
async fn run_folder_names_the_warnings_when_a_token_fetch_fails() {
    let s = denying().await;
    let r = marked_get("r", 1, &s.uri(), &auth(&s.uri()));
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("r.yml", &r)]).await;
    let e = server.err("run_folder", json!({"path": ""})).await;
    assert!(e.contains("`r.yml`"), "{e}");
    assert!(ends_with_warnings(&e, &[IN_URL, IN_VALUE]), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
}

#[tokio::test]
async fn run_folder_lists_the_warnings_on_a_row_that_could_not_connect() {
    let r = marked_get("r", 1, &closed_port(), "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("r.yml", &r)]).await;
    let report = server.ok("run_folder", json!({"path": ""})).await;
    let row = &report["results"][0];
    assert_eq!(row["outcome"], "errored", "{report}");
    assert_eq!(row["warnings"], json!([IN_URL, IN_VALUE]), "{report}");
}

#[tokio::test]
async fn mcp_call_names_the_warning_when_the_token_fetch_fails() {
    let s = denying().await;
    let under = key_row("headers") + &auth(&s.uri());
    let calls = [("sum", "add", r#"{"a": 1, "b": 2}"#)];
    let m = mcp_item("m", 1, "http://127.0.0.1:9/mcp", &under, &calls, "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let e = server
        .err("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert!(ends_with_warnings(&e, &[IN_KEY]), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
}

#[tokio::test]
async fn mcp_call_lists_the_warning_on_a_row_that_could_not_connect() {
    let calls = [("sum", "add", r#"{"a": 1, "b": 2}"#)];
    let url = format!("{}/mcp", closed_port());
    let m = mcp_item("m", 1, &url, &key_row("headers"), &calls, "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server
        .ok("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert_eq!(r["item"]["outcome"], "errored", "{r}");
    assert_eq!(r["item"]["warnings"], json!([IN_KEY]), "{r}");
}

#[tokio::test]
async fn grpc_call_names_the_warning_when_the_token_fetch_fails() {
    let s = denying().await;
    let under = key_row("metadata") + MESSAGES + &auth(&s.uri());
    let server = grpc_start("http://127.0.0.1:9", "/echo.Echo/Unary", &under, "").await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(ends_with_warnings(&e, &[IN_KEY]), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
}

#[tokio::test]
async fn ws_exchange_names_the_warning_when_the_host_header_is_refused() {
    let under = "  headers:\n    - name: Host\n      value: other.test\n    - name: X-Key\n      value: \"a\u{200b}b\"\n";
    let server = ws_start("ws://127.0.0.1:9/ws", under, "").await;
    let e = server
        .err("ws_exchange", json!({"path": "w.yml", "messages": []}))
        .await;
    assert!(e.contains("Host header"), "{e}");
    assert!(ends_with_warnings(&e, &[IN_KEY]), "{e}");
}

#[tokio::test]
async fn ws_exchange_names_the_warning_when_no_token_is_cached() {
    let s = denying().await;
    let under = key_row("headers") + &auth(&s.uri());
    let server = ws_start("ws://127.0.0.1:9/ws", &under, "").await;
    let e = server
        .err("ws_exchange", json!({"path": "w.yml", "messages": []}))
        .await;
    assert!(ends_with_warnings(&e, &[IN_KEY]), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
}

#[tokio::test]
async fn run_folder_names_an_mcp_items_session_warning_once() {
    let s = mcp_server(McpScript::default()).await;
    let calls = [
        ("one", "add", r#"{"a": 1, "b": 2}"#),
        ("two", "add", r#"{"a": 2, "b": 2}"#),
        ("three", "add", r#"{"a": 3, "b": 2}"#),
    ];
    let m = mcp_item("m", 1, &s.url, &key_row("headers"), &calls, "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let report = server.ok("run_folder", json!({"path": ""})).await;
    let rows = report["results"].as_array().expect("results");
    assert_eq!(rows.len(), 3, "{report}");
    assert_eq!(rows[0]["warnings"], json!([IN_KEY]), "{report}");
    for row in &rows[1..] {
        let listed = &row["warnings"];
        assert!(listed.is_null() || *listed == json!([]), "{report}");
    }
}
