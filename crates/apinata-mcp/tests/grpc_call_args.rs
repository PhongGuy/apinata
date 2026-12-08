//! grpc_call's `messages`, `data` and `max_ms`, message choice on streams, and the refusals
//! that come before anything reaches the server.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{MESSAGES, data_of, grpc_item, kinds, start};
use serde_json::json;
use std::time::{Duration, Instant};

/// Saved messages `a`, a blank one, and `b`.
const AB: &str = "  message:\n    - title: a\n      message: '{\"text\":\"a\"}'\n    - title: blank\n      message: '  '\n    - title: b\n      message: '{\"text\":\"b\"}'\n";

#[tokio::test]
async fn a_client_stream_sends_every_filled_saved_message_by_default() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/ClientStream", AB, "").await;
    let r = server.ok("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        (&r["end"], &r["status_name"]),
        (&json!("status"), &json!("OK"))
    );
    assert_eq!(r["sent"], 2);
    assert_eq!(data_of(&r, "received"), ["{\"text\":\"a,b\"}"]);
}

#[tokio::test]
async fn titles_then_data_are_sent_in_the_order_given() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Bidi", AB, "").await;
    let args = json!({"path": "g.yml", "messages": ["b", "a"], "data": ["{\"text\":\"c\"}"]});
    let r = server.ok("grpc_call", args).await;
    assert_eq!(r["status_name"], "OK");
    assert_eq!(
        data_of(&r, "received"),
        ["{\"text\":\"b\"}", "{\"text\":\"a\"}", "{\"text\":\"c\"}"]
    );
}

#[tokio::test]
async fn an_unknown_title_is_refused_before_connecting() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Bidi", AB, "").await;
    let e = server
        .err("grpc_call", json!({"path": "g.yml", "messages": ["zz"]}))
        .await;
    assert_eq!(
        e,
        "no message titled `zz`; the titles are `a`, `blank`, `b`; nothing was sent"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn a_unary_method_takes_one_message() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Unary", AB, "").await;
    let e = server
        .err(
            "grpc_call",
            json!({"path": "g.yml", "messages": ["a", "b"]}),
        )
        .await;
    assert_eq!(
        e,
        "/echo.Echo/Unary is a unary method and takes one message; 2 were chosen; nothing was sent"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn nothing_to_send_is_refused() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/ClientStream", "", "").await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(
        e.starts_with("this request has no messages to send") && e.ends_with("nothing was sent"),
        "{e}"
    );
    let e = server
        .err("grpc_call", json!({"path": "g.yml", "messages": []}))
        .await;
    assert!(e.starts_with("this request has no messages to send"), "{e}");
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn an_empty_message_list_sends_nothing_even_with_saved_messages() {
    // `[]` is a choice of no messages, not a request for the saved defaults.
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/ClientStream", AB, "").await;
    let e = server
        .err("grpc_call", json!({"path": "g.yml", "messages": []}))
        .await;
    assert!(
        e.starts_with("this request has no messages to send") && e.ends_with("nothing was sent"),
        "{e}"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn max_ms_outside_its_range_is_refused() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Unary", AB, "").await;
    for v in [0, 60001] {
        let e = server
            .err("grpc_call", json!({"path": "g.yml", "max_ms": v}))
            .await;
        assert_eq!(
            e,
            format!("`max_ms` is {v}; it must be 1 to 60000; nothing was sent")
        );
    }
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn a_method_the_schema_lacks_is_refused() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Nope", AB, "").await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert_eq!(
        e,
        "the schema has no method /echo.Echo/Nope; nothing was sent"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn an_undefined_variable_and_a_non_grpc_item_are_refused() {
    let http = "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/h\"\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", crate::grpc_call::ECHO_PROTO),
        (
            "g.yml",
            &grpc_item(
                "grpc://127.0.0.1:{{port}}",
                "/echo.Echo/Unary",
                true,
                AB,
                "",
            ),
        ),
        ("h.yml", http),
    ])
    .await;
    let e = server.err("grpc_call", json!({"path": "g.yml"})).await;
    assert!(e.contains("port") && e.contains("nothing was sent"), "{e}");
    let e = server.err("grpc_call", json!({"path": "h.yml"})).await;
    assert!(
        e.contains("cannot be called as gRPC requests") && e.contains("nothing was sent"),
        "{e}"
    );
}

#[tokio::test]
async fn a_message_that_does_not_fit_ends_the_call_with_an_error() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Bidi", AB, "").await;
    let args = json!({"path": "g.yml", "messages": [], "data": ["{\"count\":\"x\"}", "{\"text\":\"later\"}"]});
    let r = server.ok("grpc_call", args).await;
    assert_eq!(r["end"], "error");
    assert!(
        r.get("status").is_none() && r.get("status_name").is_none(),
        "{r}"
    );
    assert!(kinds(&r).contains(&"error".to_owned()), "{r}");
    assert_eq!(r["sent"], 0);
    assert!(data_of(&r, "received").is_empty(), "{r}");
}

#[tokio::test]
async fn a_server_stream_returns_every_reply_in_order() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/ServerStream", MESSAGES, "").await;
    let r = server
        .ok("grpc_call", json!({"path": "g.yml", "messages": ["three"]}))
        .await;
    assert_eq!(r["end"], "status");
    assert_eq!(r["received"], 3);
    assert_eq!(
        data_of(&r, "received"),
        [
            "{\"text\":\"n0\"}",
            "{\"text\":\"n1\"}",
            "{\"text\":\"n2\"}"
        ]
    );
}

#[tokio::test]
async fn max_ms_is_the_calls_deadline() {
    let s = grpc_server().await;
    let server = start(&s.url(false), "/echo.Echo/Unary", "", "").await;
    let started = Instant::now();
    let args = json!({"path": "g.yml", "data": ["{\"text\":\"sleep\"}"], "max_ms": 500});
    let r = server.ok("grpc_call", args).await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(
        (&r["end"], &r["status_name"]),
        (&json!("status"), &json!("DEADLINE_EXCEEDED"))
    );
}
