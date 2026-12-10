//! grpc_methods: services and methods from reflection or proto files, under grpc_call's host
//! policy, token handling, cap and cancel.

use crate::common::reflection_server::{Offer, reflection_server};
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{grpc_item, start};
use serde_json::{Value, json};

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
