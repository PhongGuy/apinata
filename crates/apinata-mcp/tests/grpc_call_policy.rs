//! grpc_call under the host policy: the call, reflection and the token host each need
//! approval for a host that is not local or trusted; a fronted Host is refused; secrets are
//! masked.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{ECHO_PROTO, MESSAGES, data_of, grpc_item, start};
use serde_json::json;
use wiremock::matchers::{body_string_contains, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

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

/// A collection whose `g.yml` sends `host` metadata from its OAuth 2 token. The cached token
/// names the URL's host as `127.1`, a spelling no host text contains, and has expired; the
/// refresh that auth makes names another host.
async fn host_from_refreshed_token(proto: bool) -> (TestServer, impl Fn() -> bool) {
    let s = grpc_server().await;
    let idp = MockServer::start().await;
    let token = |value: &str, expires: u64| json!({"access_token": value, "token_type": "Bearer", "expires_in": expires, "refresh_token": "rt"});
    for (grant, body) in [
        ("grant_type=client_credentials", token("127.1", 0)),
        ("grant_type=refresh_token", token("other.test", 3600)),
    ] {
        Mock::given(path("/token"))
            .and(body_string_contains(grant))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&idp)
            .await;
    }
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&idp)
        .await;
    let uri = idp.uri();
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{uri}/token\"\n    refreshTokenUrl: \"{uri}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n    settings:\n      autoFetchToken: true\n      autoRefreshToken: true\n"
    );
    let under = format!(
        "{MESSAGES}  metadata:\n    - name: host\n      value: \"{{{{$oauth2.main.access_token}}}}\"\n{auth}"
    );
    let http = format!(
        "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{uri}/r\"\n{auth}"
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", ECHO_PROTO),
        (
            "g.yml",
            &grpc_item(&s.url(false), "/echo.Echo/Unary", proto, &under, ""),
        ),
        ("h.yml", &http),
    ])
    .await;
    // A send through another item caches the expired token without touching the gRPC server.
    server.ok("send_request", json!({"path": "h.yml"})).await;
    // The idp mock is kept alive by the closure along with the gRPC server.
    (server, move || {
        let _ = &idp;
        s.seen.all().is_empty()
    })
}

#[tokio::test]
async fn a_host_metadata_changed_by_the_token_refresh_is_refused_before_reflection() {
    let (server, untouched) = host_from_refreshed_token(false).await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        e,
        "the Host metadata `<secret>` differs from the URL's host; nothing was sent"
    );
    assert!(untouched(), "reflection or the call went out");
}

#[tokio::test]
async fn a_host_metadata_changed_by_the_token_refresh_is_refused_before_the_call() {
    let (server, untouched) = host_from_refreshed_token(true).await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        e,
        "the Host metadata `<secret>` differs from the URL's host; nothing was sent"
    );
    assert!(untouched(), "the call went out");
}

#[tokio::test]
async fn a_host_metadata_changed_by_the_refresh_at_call_time_is_refused() {
    // The tool's own refresh returns another expired token still naming the URL's host, so
    // every check the tool makes passes; the call's refresh then names another host.
    let s = grpc_server().await;
    let idp = MockServer::start().await;
    let token = |value: &str, expires: u64| json!({"access_token": value, "token_type": "Bearer", "expires_in": expires, "refresh_token": "rt"});
    Mock::given(path("/token"))
        .and(body_string_contains("grant_type=client_credentials"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token("127.1", 0)))
        .mount(&idp)
        .await;
    Mock::given(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token("127.1", 0)))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&idp)
        .await;
    Mock::given(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(token("other.test", 3600)))
        .mount(&idp)
        .await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&idp)
        .await;
    let uri = idp.uri();
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{uri}/token\"\n    refreshTokenUrl: \"{uri}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n    settings:\n      autoFetchToken: true\n      autoRefreshToken: true\n"
    );
    let under = format!(
        "{MESSAGES}  metadata:\n    - name: host\n      value: \"{{{{$oauth2.main.access_token}}}}\"\n{auth}"
    );
    let http = format!(
        "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{uri}/r\"\n{auth}"
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", ECHO_PROTO),
        (
            "g.yml",
            &grpc_item(&s.url(false), "/echo.Echo/Unary", true, &under, ""),
        ),
        ("h.yml", &http),
    ])
    .await;
    server.ok("send_request", json!({"path": "h.yml"})).await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        e,
        "the `host` metadata of `g` changed while its token was fetched, so the call was not \
         started; the call was not made"
    );
    assert!(s.seen.all().is_empty(), "the call went out");
}

#[tokio::test]
async fn a_host_metadata_changed_during_reflection_is_refused_before_the_call() {
    // Reflection is held until a runtime variable has moved the `host` metadata, so only the
    // check on the call target, resolved after the schema, can see the new host.
    use crate::common::grpc_server::echo_descriptor_set;
    use crate::common::reflection_server::{V1, spawn};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::{Notify, Semaphore};
    use tower::Service as _;

    let set: &'static [u8] = Box::leak(echo_descriptor_set().into_boxed_slice());
    let v1 = tonic_reflection::server::Builder::configure()
        .register_encoded_file_descriptor_set(set)
        .build_v1()
        .expect("v1");
    let (arrived, gate) = (Arc::new(Notify::new()), Arc::new(Semaphore::new(0)));
    let rs = {
        let (arrived, gate) = (Arc::clone(&arrived), Arc::clone(&gate));
        spawn(move |req: hyper::Request<hyper::body::Incoming>| {
            let (mut v1, arrived, gate) = (v1.clone(), Arc::clone(&arrived), Arc::clone(&gate));
            async move {
                if req.uri().path() != V1 {
                    return Ok(tonic::Status::unimplemented("no such method").into_http());
                }
                arrived.notify_one();
                drop(gate.acquire().await.expect("gate"));
                v1.call(req).await
            }
        })
        .await
    };
    let under = format!("{MESSAGES}  metadata:\n    - name: host\n      value: \"{{{{h}}}}\"\n");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "g.yml",
            &grpc_item(&rs.url, "/echo.Echo/Unary", false, &under, ""),
        ),
    ])
    .await;
    let set_h = |value: &str| json!({"name": "h", "value": value});
    server.ok("set_runtime_variable", set_h("127.0.0.1")).await;
    let move_host = async {
        tokio::time::timeout(Duration::from_secs(10), arrived.notified())
            .await
            .expect("reflection reached");
        server.ok("set_runtime_variable", set_h("other.test")).await;
        gate.add_permits(1);
    };
    let (e, ()) = tokio::join!(server.err("grpc_call", json!({"path": "g.yml"})), move_host);
    assert_eq!(
        e,
        "the Host metadata `other.test` differs from the URL's host; nothing was sent"
    );
    let paths = rs.seen.paths();
    assert!(paths.iter().all(|p| p == V1), "{paths:?}");
}
