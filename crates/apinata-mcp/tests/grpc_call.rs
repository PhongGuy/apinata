//! grpc_call against the in-process echo server: a unary call, a status from the server, and
//! a schema from reflection.

use crate::common::grpc_server::grpc_server;
use crate::common::reflection_server::{Offer, reflection_server};
use crate::common::{ROOT, TestServer};
use serde_json::{Value, json};

/// `echo.proto` as source, matching `echo_descriptor_set()` field for field.
pub const ECHO_PROTO: &str = "syntax = \"proto3\";\npackage echo;\n\nmessage EchoRequest {\n  string text = 1;\n  int32 count = 2;\n}\n\nmessage EchoReply {\n  string text = 1;\n}\n\nservice Echo {\n  rpc Unary(EchoRequest) returns (EchoReply);\n  rpc ServerStream(EchoRequest) returns (stream EchoReply);\n  rpc ClientStream(stream EchoRequest) returns (EchoReply);\n  rpc Bidi(stream EchoRequest) returns (stream EchoReply);\n}\n";

/// Saved messages: `hi`, `blank` (spaces only), `three` (`n`, count 3).
pub const MESSAGES: &str = "  message:\n    - title: hi\n      message: '{\"text\":\"hi\"}'\n    - title: blank\n      message: '   '\n    - title: three\n      message: '{\"text\":\"n\",\"count\":3}'\n";

/// The gRPC item `g.yml` calling `method` at `url`; `proto` reads the schema from
/// `echo.proto`; `under` goes under `grpc:`, `top` after the block.
pub fn grpc_item(url: &str, method: &str, proto: bool, under: &str, top: &str) -> String {
    let proto = if proto {
        "  protoFilePath: echo.proto\n"
    } else {
        ""
    };
    format!(
        "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"{url}\"\n  method: {method}\n{proto}{under}{top}"
    )
}

/// A collection with `echo.proto` and `g.yml` reading its schema from that file.
pub async fn start(url: &str, method: &str, under: &str, top: &str) -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", ECHO_PROTO),
        ("g.yml", &grpc_item(url, method, true, under, top)),
    ])
    .await
}

pub fn kinds(r: &Value) -> Vec<String> {
    let events = r["events"].as_array().expect("events");
    events
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect()
}

/// The `data` of every event of `kind`, in order.
pub fn data_of(r: &Value, kind: &str) -> Vec<String> {
    let events = r["events"].as_array().expect("events");
    events
        .iter()
        .filter(|e| e["kind"] == kind)
        .map(|e| e["data"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_unary_call_returns_its_exchange_and_status() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Unary", MESSAGES, "").await;
    let r = server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(r["url"], s.url(false));
    assert_eq!(r["method"], "/echo.Echo/Unary");
    assert_eq!(
        (&r["end"], &r["status"], &r["status_name"]),
        (&json!("status"), &json!(0), &json!("OK"))
    );
    assert_eq!(
        (
            r["sent"].as_u64(),
            r["received"].as_u64(),
            r["dropped"].as_u64()
        ),
        (Some(1), Some(1), Some(0))
    );
    let k = kinds(&r);
    assert_eq!(k.first().map(String::as_str), Some("connecting"));
    assert_eq!(k.last().map(String::as_str), Some("trailers"));
    assert!(
        k.contains(&"headers".to_owned()) && k.contains(&"sent".to_owned()),
        "{k:?}"
    );
    assert_eq!(data_of(&r, "received"), ["{\"text\":\"hi\"}"]);
    let events = r["events"].as_array().unwrap();
    let sent = events.iter().find(|e| e["kind"] == "sent").unwrap();
    assert_eq!(sent["index"], 0);
    let headers = events.iter().find(|e| e["kind"] == "headers").unwrap();
    assert!(
        headers["metadata"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "x-head", "value": "h"})),
        "{headers}"
    );
    let at = events[0]["at"].as_str().unwrap();
    assert!(
        at.len() == 24 && at.ends_with('Z') && at.as_bytes()[10] == b'T',
        "{at}"
    );
    assert!(r.get("warnings").is_none(), "{r}");
}

#[tokio::test]
async fn a_status_from_the_server_is_a_result_with_its_trailers() {
    let s = grpc_server().await;
    let fail = "  message:\n    - title: fail\n      message: '{\"text\":\"fail\"}'\n";
    let server = start(&s.url(false), "/echo.Echo/Unary", fail, "").await;
    let r = server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        (&r["end"], &r["status"], &r["status_name"]),
        (&json!("status"), &json!(5), &json!("NOT_FOUND"))
    );
    assert_eq!(r["received"], 0);
    let events = r["events"].as_array().unwrap();
    let trailers = events.last().unwrap();
    assert_eq!(
        (&trailers["status"], &trailers["message"]),
        (&json!(5), &json!("no such thing"))
    );
    assert!(
        trailers["metadata"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "x-why", "value": "gone"})),
        "{trailers}"
    );
}

#[tokio::test]
async fn an_item_without_a_proto_file_is_called_through_reflection() {
    // The reflection server knows the echo schema but serves none of its methods, so the call
    // reaches it and ends UNIMPLEMENTED rather than as an unknown method.
    let rs = reflection_server(Offer::V1).await;
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "g.yml",
            &grpc_item(&rs.url, "/echo.Echo/Unary", false, MESSAGES, ""),
        ),
    ])
    .await;
    let r = server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        (&r["end"], &r["status_name"]),
        (&json!("status"), &json!("UNIMPLEMENTED"))
    );
}

#[tokio::test]
async fn a_script_on_the_item_is_named_in_warnings_and_the_call_still_runs() {
    let s = grpc_server().await;
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"test('x', () => {})\"\n";
    let server = start(&s.url(false), "/echo.Echo/Unary", MESSAGES, top).await;
    let r = server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(r["end"], "status");
    assert_eq!(
        r["warnings"],
        json!(["scripts and assertions run in run_folder, not on a single gRPC call"])
    );
}

#[tokio::test]
async fn an_http_phase_script_on_a_grpc_item_earns_no_warning() {
    // No gRPC send runs a before-request script, so saying it runs in run_folder would be false.
    let s = grpc_server().await;
    let top = "runtime:\n  scripts:\n    - type: before-request\n      code: \"console.log(1)\"\n";
    let server = start(&s.url(false), "/echo.Echo/Unary", MESSAGES, top).await;
    let r = server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(r["end"], "status");
    assert!(r.get("warnings").is_none(), "{r}");
}

#[tokio::test]
async fn assertions_alone_on_the_item_are_named_in_warnings() {
    let s = grpc_server().await;
    let top = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n";
    let server = start(&s.url(false), "/echo.Echo/Unary", MESSAGES, top).await;
    let r = server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        r["warnings"],
        json!(["scripts and assertions run in run_folder, not on a single gRPC call"])
    );
}
