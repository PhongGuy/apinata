//! grpc_call under the host policy: the call, reflection and the token host each need
//! approval for a host that is not local or trusted; a fronted Host is refused; secrets are
//! masked.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{ECHO_PROTO, MESSAGES, data_of, grpc_item, start};
use serde_json::json;

const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";

fn root_with_override(host: &str, address: &str) -> String {
    format!(
        "{ROOT}extensions:\n  apinata:\n    hostOverrides:\n      - host: \"{host}\"\n        address: \"{address}\"\n"
    )
}

#[tokio::test]
async fn a_call_to_an_untrusted_host_is_filed_like_a_send() {
    let server = start("grpc://api.example.com:9", "/echo.Echo/Unary", MESSAGES, "").await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(
        e.contains("`api.example.com`") && e.contains("nothing was sent"),
        "{e}"
    );
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].host, "api.example.com");
}

#[tokio::test]
async fn reflection_to_an_untrusted_host_is_filed() {
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "g.yml",
            &grpc_item(
                "grpc://api.example.com:9",
                "/echo.Echo/Unary",
                false,
                MESSAGES,
                "",
            ),
        ),
    ])
    .await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(e.contains("`api.example.com`"), "{e}");
    assert_eq!(
        server.inbox().pending().expect("inbox")[0].host,
        "api.example.com"
    );
}

#[tokio::test]
async fn a_non_local_host_override_files_the_mapped_address() {
    let server = TestServer::start(&[
        (
            "opencollection.yml",
            &root_with_override("api.test", "203.0.113.5"),
        ),
        ("echo.proto", ECHO_PROTO),
        (
            "g.yml",
            &grpc_item("grpc://api.test:9", "/echo.Echo/Unary", true, MESSAGES, ""),
        ),
    ])
    .await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(
        e.contains("`203.0.113.5`") && e.contains("`api.test`"),
        "{e}"
    );
    assert_eq!(
        server.inbox().pending().expect("inbox")[0].host,
        "203.0.113.5"
    );
}

#[tokio::test]
async fn a_refused_token_host_is_filed_before_any_grpc_request() {
    let s = grpc_server().await;
    let auth = "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"https://idp.example.com/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs-31f0-SECRET\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "g.yml",
            &grpc_item(
                &s.url(false),
                "/echo.Echo/Unary",
                false,
                &format!("{MESSAGES}{auth}"),
                "",
            ),
        ),
    ])
    .await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(
        e.contains("`idp.example.com`") && !e.contains("cs-31f0-SECRET"),
        "{e}"
    );
    assert_eq!(
        server.inbox().pending().expect("inbox")[0].host,
        "idp.example.com"
    );
    assert!(s.seen.all().is_empty(), "reflection or the call went out");
}

#[tokio::test]
async fn a_local_call_files_nothing() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Unary", MESSAGES, "").await;
    server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert!(server.inbox().pending().expect("inbox").is_empty());
}

#[tokio::test]
async fn a_fronted_host_metadata_is_refused_before_connecting() {
    let s = grpc_server().await;
    let under = format!("{MESSAGES}  metadata:\n    - name: host\n      value: other.test\n");
    let server = start(&s.url(false), "/echo.Echo/Unary", &under, "").await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        e,
        "the Host metadata `other.test` differs from the URL's host; nothing was sent"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn an_echoed_secret_is_masked() {
    const SECRET: &str = "s3cr3t-grpc-value";
    let s = grpc_server().await;
    let under = "  message:\n    - title: t\n      message: '{\"text\":\"{{token}}\"}'\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("echo.proto", ECHO_PROTO),
        (
            "g.yml",
            &grpc_item(&s.url(false), "/echo.Echo/Unary", true, under, ""),
        ),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    let r = server
        .ok("grpc_call", json!({"path": "g.yml", "environment": "dev"}))
        .await;
    assert_eq!(r["received"], 1);
    assert_eq!(data_of(&r, "received").len(), 1);
    assert!(!r.to_string().contains(SECRET), "{r}");
}

#[tokio::test]
async fn a_secret_in_a_fronted_host_metadata_is_masked() {
    // The refusal quotes the metadata value, so the secret must be learned before the check.
    const SECRET: &str = "m3ta-s3cr3t-value";
    let s = grpc_server().await;
    let under =
        format!("{MESSAGES}  metadata:\n    - name: host\n      value: \"{{{{token}}}}\"\n");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("echo.proto", ECHO_PROTO),
        (
            "g.yml",
            &grpc_item(&s.url(false), "/echo.Echo/Unary", true, &under, ""),
        ),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    let e = server
        .err("grpc_call", json!({"path": "g.yml", "environment": "dev"}))
        .await;
    assert!(
        e.contains("differs from the URL's host") && !e.contains(SECRET),
        "{e}"
    );
    assert!(s.seen.all().is_empty());
}
