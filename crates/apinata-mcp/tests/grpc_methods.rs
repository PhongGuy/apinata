//! grpc_methods: services and methods from reflection or proto files, under grpc_call's host
//! policy, token handling, cap and cancel.

use crate::common::reflection_server::{Offer, reflection_server, spawn};
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{ECHO_PROTO, grpc_item, start};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tonic::Status;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn echo_services() -> Value {
    json!([{"name": "echo.Echo", "methods": [
        {"name": "Unary", "path": "/echo.Echo/Unary", "kind": "unary"},
        {"name": "ServerStream", "path": "/echo.Echo/ServerStream", "kind": "server-streaming"},
        {"name": "ClientStream", "path": "/echo.Echo/ClientStream", "kind": "client-streaming"},
        {"name": "Bidi", "path": "/echo.Echo/Bidi", "kind": "bidi-streaming"},
    ]}])
}

/// A collection whose `g.yml` reads its schema by reflection from `url`; `under` goes under `grpc:`.
async fn by_reflection(url: &str, under: &str) -> TestServer {
    let item = grpc_item(url, "/echo.Echo/Unary", false, under, "");
    TestServer::start(&[("opencollection.yml", ROOT), ("g.yml", &item)]).await
}

#[tokio::test]
async fn reflection_lists_the_services_and_the_saved_methods_example() {
    let rs = reflection_server(Offer::V1).await;
    let server = by_reflection(&rs.url, "").await;
    let r = server.ok("grpc_methods", json!({"path": "g.yml"})).await;
    assert_eq!(r["url"], rs.url);
    assert_eq!(r["source"], "reflection");
    assert_eq!(r["services"], echo_services());
    assert_eq!(r["omitted"], 0);
    assert_eq!(
        (&r["method"]["path"], &r["method"]["kind"]),
        (&json!("/echo.Echo/Unary"), &json!("unary"))
    );
    let example: Value = serde_json::from_str(r["method"]["example"].as_str().unwrap()).unwrap();
    assert!(example.is_object(), "{example}");
    assert!(r.get("warnings").is_none(), "{r}");
    let paths = rs.seen.paths();
    assert!(
        !paths.is_empty() && paths.iter().all(|p| p.contains("ServerReflection")),
        "{paths:?}"
    );
}

#[tokio::test]
async fn proto_files_list_an_untrusted_host_without_contact_or_approval() {
    // The token host is untrusted too: a proto listing fetches no token, so nothing is filed.
    let auth = "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"https://idp.example.com/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n";
    let server = start("grpc://api.example.com:9", "/echo.Echo/Unary", auth, "").await;
    let r = server.ok("grpc_methods", json!({"path": "g.yml"})).await;
    assert_eq!(r["source"], "protos");
    assert_eq!(r["url"], "grpc://api.example.com:9");
    assert_eq!(r["services"], echo_services());
    assert_eq!(r["method"]["kind"], "unary");
    assert!(server.inbox().pending().expect("inbox").is_empty());
}

#[tokio::test]
async fn a_method_argument_chooses_the_example() {
    let server = start("grpc://127.0.0.1:9", "/echo.Echo/Unary", "", "").await;
    let r = server
        .ok(
            "grpc_methods",
            json!({"path": "g.yml", "method": "echo.Echo/Bidi"}),
        )
        .await;
    assert_eq!(
        (&r["method"]["path"], &r["method"]["kind"]),
        (&json!("/echo.Echo/Bidi"), &json!("bidi-streaming"))
    );
}

#[tokio::test]
async fn a_saved_method_missing_from_the_schema_is_a_warning() {
    let server = start("grpc://127.0.0.1:9", "/echo.Echo/Nope", "", "").await;
    let r = server.ok("grpc_methods", json!({"path": "g.yml"})).await;
    assert!(r.get("method").is_none(), "{r}");
    assert_eq!(
        r["warnings"],
        json!(["`/echo.Echo/Nope` is not in the schema, so no example is given"])
    );
    assert_eq!(r["services"], echo_services());
}

#[tokio::test]
async fn a_malformed_method_is_refused_before_reflection() {
    let rs = reflection_server(Offer::V1).await;
    let server = by_reflection(&rs.url, "").await;
    let e = server
        .err("grpc_methods", json!({"path": "g.yml", "method": "Unary"}))
        .await;
    assert_eq!(
        e,
        "`method` must be written as /package.Service/Method; nothing was sent"
    );
    assert!(rs.seen.paths().is_empty());
}

// A listing makes no call, so its schema errors say nothing was sent.
#[tokio::test]
async fn a_schema_error_says_nothing_was_sent() {
    let item = grpc_item("grpc://127.0.0.1:9", "/echo.Echo/Unary", true, "", "");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "echo.proto",
            "syntax = \"proto3\";\nthis is not a proto file\n",
        ),
        ("g.yml", &item),
    ])
    .await;
    let e = server.err("grpc_methods", json!({"path": "g.yml"})).await;
    assert!(e.ends_with("; nothing was sent"), "{e}");
    assert!(!e.contains("the call was not made"), "{e}");
}

/// `echo.proto` replaced by 300 services of ten long-named methods, about 800 KB listed.
fn big_proto() -> String {
    let long = "x".repeat(100);
    let mut proto = String::from("syntax = \"proto3\";\npackage big;\nmessage E {}\n");
    for s in 0..300 {
        proto.push_str(&format!("service S{s} {{\n"));
        for m in 0..10 {
            proto.push_str(&format!("  rpc M{m}_{long}(E) returns (E);\n"));
        }
        proto.push_str("}\n");
    }
    proto
}

#[tokio::test]
async fn the_service_list_is_capped_at_256_kib_and_the_rest_counted() {
    let rpc = format!("/big.S0/M0_{}", "x".repeat(100));
    let item = grpc_item("grpc://127.0.0.1:9", &rpc, true, "", "");
    let proto = big_proto();
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", &proto),
        ("g.yml", &item),
    ])
    .await;
    let r = server.ok("grpc_methods", json!({"path": "g.yml"})).await;
    let services = r["services"].as_array().unwrap();
    let omitted = r["omitted"].as_u64().unwrap();
    assert!(omitted > 0, "{omitted}");
    assert_eq!(services.len() as u64 + omitted, 300);
    assert!(serde_json::to_vec(services).unwrap().len() <= 256 * 1024);
    assert_eq!(r["method"]["path"], rpc);
}

const TOKEN: &str = "tok-grpc-7d2e-SECRET";

/// An IdP on 127.0.0.1 that issues TOKEN at `/token`.
async fn idp() -> MockServer {
    let idp = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600}),
        ))
        .mount(&idp)
        .await;
    idp
}

fn oauth(token_url: &str) -> String {
    format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{token_url}\"\n    credentials:\n      clientId: app\n      clientSecret: cs-91b3-SECRET\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    )
}

#[tokio::test]
async fn reflection_at_an_untrusted_host_files_one_approval() {
    let server = by_reflection("grpc://api.example.com:9", "").await;
    let e = server.err("grpc_methods", json!({"path": "g.yml"})).await;
    assert!(e.contains("`api.example.com`"), "{e}");
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].host, "api.example.com");
}

#[tokio::test]
async fn a_fronted_host_metadata_is_refused_before_reflection() {
    let rs = reflection_server(Offer::V1).await;
    let under = "  metadata:\n    - name: host\n      value: other.test\n";
    let server = by_reflection(&rs.url, under).await;
    let e = server.err("grpc_methods", json!({"path": "g.yml"})).await;
    assert_eq!(
        e,
        "the Host metadata `other.test` differs from the URL's host; nothing was sent"
    );
    assert!(rs.seen.paths().is_empty());
}

#[tokio::test]
async fn an_oauth2_token_reaches_reflection_and_is_masked() {
    let idp = idp().await;
    let rs = reflection_server(Offer::V1).await;
    let server = by_reflection(&rs.url, &oauth(&format!("{}/token", idp.uri()))).await;
    let r = server.ok("grpc_methods", json!({"path": "g.yml"})).await;
    assert_eq!(r["services"], echo_services());
    let headers = rs.seen.headers();
    let auth = headers[0].get("authorization").expect("authorization");
    assert_eq!(auth.to_str().unwrap(), format!("Bearer {TOKEN}"));
    assert!(!r.to_string().contains(TOKEN), "{r}");
}

#[tokio::test]
async fn a_token_echoed_by_reflection_is_scrubbed() {
    let idp = idp().await;
    let rs = spawn(|req: hyper::Request<hyper::body::Incoming>| async move {
        let auth = (req.headers().get("authorization"))
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        Ok(Status::permission_denied(format!("bad token {auth}")).into_http())
    })
    .await;
    let server = by_reflection(&rs.url, &oauth(&format!("{}/token", idp.uri()))).await;
    let e = server.err("grpc_methods", json!({"path": "g.yml"})).await;
    assert!(e.contains("bad token"), "{e}");
    assert!(!e.contains(TOKEN), "{e}");
}

#[tokio::test]
async fn a_cancel_during_reflection_frees_its_slot() {
    // The first two reflection requests never answer and hold both slots; a proto listing
    // then succeeds only once the cancelled call has given its slot back.
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rs = spawn(move |_req| {
        let asked = std::sync::Arc::clone(&asked);
        async move {
            if asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                std::future::pending::<()>().await;
            }
            Ok(Status::unimplemented("no such method").into_http())
        }
    })
    .await;
    let hung = grpc_item(&rs.url, "/echo.Echo/Unary", false, "", "");
    let listed = grpc_item("grpc://127.0.0.1:9", "/echo.Echo/Unary", true, "", "")
        .replace("name: g", "name: p")
        .replace("seq: 1", "seq: 2");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", ECHO_PROTO),
        ("g.yml", &hung),
        ("p.yml", &listed),
    ])
    .await;
    let args = json!({"path": "g.yml"});
    let cancelled = server.start_call("grpc_methods", args.clone()).await;
    let _held = server.start_call("grpc_methods", args).await;
    let started = Instant::now();
    while rs.seen.paths().len() < 2 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "reflection not reached"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let full = server.err("grpc_methods", json!({"path": "p.yml"})).await;
    assert_eq!(
        full,
        "two grpc_call or grpc_methods calls are already running; retry when one has finished; \
         nothing was sent"
    );
    cancelled.cancel(None).await.expect("cancel sent");
    let started = Instant::now();
    loop {
        match server
            .try_call("grpc_methods", json!({"path": "p.yml"}))
            .await
        {
            Ok(r) if r.is_error != Some(true) => break,
            _ => {}
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the cancelled call kept its slot"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let paths = rs.seen.paths();
    assert!(
        paths.iter().all(|p| p.contains("ServerReflection")),
        "{paths:?}"
    );
}
