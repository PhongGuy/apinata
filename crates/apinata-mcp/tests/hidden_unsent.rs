//! A tool error for a request that was never sent names the hidden characters the request
//! holds, and no such error holds a secret. An MCP item names its session's warning once.

use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{MESSAGES, grpc_item, start as grpc_start};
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
    let clean = marked_get("c", 4, &closed_port(), "").replace(['\u{202e}', '\u{200b}'], "");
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

/// `X-Key` metadata with a zero-width space after a `host` entry naming another host.
const FRONTED: &str = "  metadata:\n    - name: host\n      value: other.test\n    - name: X-Key\n      value: \"a\u{200b}b\"\n";

#[tokio::test]
async fn grpc_methods_names_the_warning_when_the_host_metadata_is_refused() {
    let server = grpc_start("grpc://127.0.0.1:9", "/echo.Echo/Unary", FRONTED, "").await;
    let e = server.err("grpc_methods", json!({"path": "g.yml"})).await;
    assert!(e.contains("Host metadata"), "{e}");
    assert!(ends_with_warnings(&e, &[IN_KEY]), "{e}");
}

#[tokio::test]
async fn grpc_call_names_the_warning_when_the_host_metadata_is_refused() {
    let under = format!("{FRONTED}{MESSAGES}");
    let server = grpc_start("grpc://127.0.0.1:9", "/echo.Echo/Unary", &under, "").await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(e.contains("Host metadata"), "{e}");
    assert!(ends_with_warnings(&e, &[IN_KEY]), "{e}");
}

#[tokio::test]
async fn grpc_methods_names_the_warning_when_the_schema_fetch_is_refused() {
    // The mark sits in the URL: one in metadata fails the reflection before the host is asked.
    let url = "grpc://api.example.com:9/a\u{202e}b";
    let item = grpc_item(url, "/echo.Echo/Unary", false, "", "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("g.yml", &item)]).await;
    let e = server.err("grpc_methods", json!({"path": "g.yml"})).await;
    assert!(e.contains("`api.example.com`"), "{e}");
    assert!(ends_with_warnings(&e, &[IN_URL]), "{e}");
    assert_eq!(server.inbox().pending().expect("inbox").len(), 1);
}

const EXPIRED: &str = "the OAuth 2.0 token has expired and was sent anyway";

/// A server with an expired token cached that `r.yml`, aimed at `url`, keeps and sends.
async fn with_expired_token(url: &str) -> (TestServer, MockServer) {
    let idp = MockServer::start().await;
    let token = json!({"access_token": "tok-41c0-SECRET", "token_type": "Bearer", "expires_in": 0});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token))
        .mount(&idp)
        .await;
    Mock::given(path("/h"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&idp)
        .await;
    let uri = idp.uri();
    let kept =
        auth(&uri) + "    settings:\n      autoFetchToken: false\n      autoRefreshToken: false\n";
    let get = |name: &str, seq: u32, url: &str, auth: &str| {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}\"\n{auth}"
        )
    };
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("h.yml", &get("h", 1, &format!("{uri}/h"), &auth(&uri))),
        ("r.yml", &get("r", 2, url, &kept)),
    ])
    .await;
    // A send through another item caches the token, which has lapsed as it is stored.
    server.ok("send_request", json!({"path": "h.yml"})).await;
    (server, idp)
}

#[tokio::test]
async fn send_request_names_the_expired_token_of_a_send_that_went_out_unanswered() {
    // A peer that reads the request and hangs up without answering it.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}/r", listener.local_addr().expect("addr"));
    let seen = tokio::spawn(async move {
        use tokio::io::AsyncReadExt as _;
        let mut all = Vec::new();
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            all.extend_from_slice(&buf[..n]);
            if n > 0 {
                return all;
            }
        }
        all
    });
    let (server, _idp) = with_expired_token(&url).await;
    let e = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(ends_with_warnings(&e, &[EXPIRED]), "{e}");
    assert!(!e.contains("tok-41c0-SECRET"), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
    let sent = String::from_utf8_lossy(&seen.await.expect("peer")).into_owned();
    assert!(sent.contains("tok-41c0-SECRET"), "the token went out");
}

#[tokio::test]
async fn send_request_leaves_the_expired_token_out_when_the_host_is_refused() {
    let (server, _idp) = with_expired_token("https://api.example.com/r").await;
    let e = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(e.contains("`api.example.com`"), "{e}");
    assert!(!e.contains("expired"), "{e}");
    assert!(!e.contains("tok-41c0-SECRET"), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
}

#[tokio::test]
async fn send_request_leaves_the_expired_token_out_when_the_connect_fails() {
    let (server, _idp) = with_expired_token(&format!("{}/r", closed_port())).await;
    let e = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(e.contains("Connection refused"), "{e}");
    assert!(!e.contains("expired"), "{e}");
    assert!(!e.contains("tok-41c0-SECRET"), "{e}");
}

#[tokio::test]
async fn mcp_call_names_the_warning_when_the_host_header_is_refused() {
    let under = "  headers:\n    - name: Host\n      value: other.test\n    - name: X-Key\n      value: \"a\u{200b}b\"\n";
    let calls = [("sum", "add", r#"{"a": 1, "b": 2}"#)];
    let m = mcp_item("m", 1, "http://127.0.0.1:9/mcp", under, &calls, "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let e = server
        .err("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert!(e.contains("Host header"), "{e}");
    assert!(ends_with_warnings(&e, &[IN_KEY]), "{e}");
}

#[tokio::test]
async fn run_folder_names_the_warning_of_the_item_that_refuses_the_run() {
    // The marked value is a secret variable's, which the warning names and never shows.
    let rows = |block: &str| {
        format!(
            "  {block}:\n    - name: host\n      value: other.test\n    - name: X-Key\n      value: \"{{{{pin}}}}\"\n"
        )
    };
    let headers = rows("headers");
    let headers = headers.as_str();
    let env = "name: dev\nvariables:\n  - name: pin\n    secret: true\n";
    let warning = "hidden character U+200B in the value of header \"X-Key\", from variable \"pin\"";
    let calls = [("sum", "add", r#"{"a": 1, "b": 2}"#)];
    let items = [
        grpc_item(
            "grpc://127.0.0.1:9",
            "/echo.Echo/Unary",
            true,
            &rows("metadata"),
            "",
        ),
        mcp_item("m", 1, "http://127.0.0.1:9/mcp", headers, &calls, ""),
        format!(
            "info:\n  name: h\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/h\"\n{headers}"
        ),
    ];
    for item in &items {
        let server = TestServer::start(&[
            ("opencollection.yml", ROOT),
            ("echo.proto", crate::grpc_call::ECHO_PROTO),
            ("environments/dev.yml", env),
            ("i.yml", item),
        ])
        .await;
        server.set_secret("dev", "pin", &format!("{PIN}\u{200b}"));
        let asked = json!({"path": "", "environment": "dev"});
        let e = server.err("run_folder", asked).await;
        assert!(e.contains("differs from the URL's host"), "{e}");
        assert!(ends_with_warnings(&e, &[warning]), "{e}");
        assert!(!e.contains(PIN), "{e}");
        // One item alone is refused the same way by its own tool.
        let tool = match item.contains("type: mcp") {
            true => "mcp_call",
            false => continue,
        };
        let asked = json!({"path": "i.yml", "call": 0, "environment": "dev"});
        let e = server.err(tool, asked).await;
        assert!(ends_with_warnings(&e, &[warning]), "{e}");
        assert!(!e.contains(PIN), "{e}");
    }
}
