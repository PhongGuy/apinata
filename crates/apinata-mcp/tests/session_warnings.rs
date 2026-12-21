//! `ws_exchange`, `grpc_call` and `mcp_call` list a session request's send-time warnings as
//! `send_request` does, and a clean request lists none.

use crate::common::grpc_server::grpc_server;
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::ws_peer::{Script, Then, peer};
use crate::common::{ROOT, TestServer};
use crate::grpc_call::{MESSAGES, start as grpc_start};
use crate::run_folder_mcp::mcp_item;
use crate::ws_exchange::start as ws_start;
use serde_json::{Value, json};

const WARNING: &str =
    "hidden character U+200B in the value of header \"X-Key\", from variable \"zw\"";

/// A header whose value takes the variable `zw`, under a kind's block as `name`.
fn key_row(name: &str) -> String {
    format!("  {name}:\n    - name: X-Key\n      value: \"a{{{{zw}}}}b\"\n")
}

/// Tool arguments for `path` with `zw` a zero width space, or plain text when `clean`.
fn args(path: &str, clean: bool, extra: Value) -> Value {
    let mut args = json!({"path": path, "vars": {"zw": if clean { "c" } else { "\u{200b}" }}});
    for (key, value) in extra.as_object().expect("object") {
        args[key] = value.clone();
    }
    args
}

#[tokio::test]
async fn ws_exchange_lists_the_warning() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = ws_start(&p.ws("/ws"), &key_row("headers"), "").await;
    let extra = json!({"messages": [], "until": {"idle_ms": 200}});
    let r = server
        .ok("ws_exchange", args("w.yml", false, extra.clone()))
        .await;
    assert_eq!(r["warnings"], json!([WARNING]), "{r}");
    assert_eq!(r["end"], "idle", "{r}");
    let r = server.ok("ws_exchange", args("w.yml", true, extra)).await;
    assert!(r.get("warnings").is_none_or(|w| *w == json!([])), "{r}");
}

#[tokio::test]
async fn ws_exchange_lists_the_places_left_out_as_one_warning() {
    let p = peer(Script::open(Then::Echo)).await;
    let mut rows = String::from("  headers:\n");
    for i in 0..9 {
        rows.push_str(&format!(
            "    - name: X-{i}\n      value: \"a{{{{zw}}}}b\"\n"
        ));
    }
    let server = ws_start(&p.ws("/ws"), &rows, "").await;
    let extra = json!({"messages": [], "until": {"idle_ms": 200}});
    let r = server.ok("ws_exchange", args("w.yml", false, extra)).await;
    let warnings = r["warnings"].as_array().expect("warnings");
    assert_eq!(warnings.len(), 9, "{r}");
    assert_eq!(
        warnings[8], "hidden characters in 1 more place are not listed",
        "{r}"
    );
}

#[tokio::test]
async fn grpc_call_lists_the_warning() {
    let s = grpc_server().await;
    let under = key_row("metadata") + MESSAGES;
    // `encodeUrl: false` is a warning the call survives; gRPC refuses the hidden character.
    let top = "settings:\n  encodeUrl: false\n";
    let server = grpc_start(&s.url(false), "/echo.Echo/Unary", &under, top).await;
    let r = server.ok("grpc_call", args("g.yml", true, json!({}))).await;
    assert_eq!(
        r["warnings"],
        json!(["encodeUrl: false is not supported; the URL is normalized"]),
        "{r}"
    );
    assert_eq!(r["end"], "status", "{r}");
    let server = grpc_start(&s.url(false), "/echo.Echo/Unary", &under, "").await;
    let r = server.ok("grpc_call", args("g.yml", true, json!({}))).await;
    assert!(r.get("warnings").is_none_or(|w| *w == json!([])), "{r}");
}

#[tokio::test]
async fn mcp_call_lists_the_warning_on_its_row() {
    let s = mcp_server(McpScript::default()).await;
    let calls = [("sum", "add", r#"{"a": 1, "b": 2}"#)];
    let m = mcp_item("m", 1, &s.url, &key_row("headers"), &calls, "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server
        .ok("mcp_call", args("m.yml", false, json!({"call": 0})))
        .await;
    assert_eq!(r["item"]["warnings"], json!([WARNING]), "{r}");
    assert_eq!(r["item"]["outcome"], "passed", "{r}");
    let r = server
        .ok("mcp_call", args("m.yml", true, json!({"call": 0})))
        .await;
    let listed = &r["item"]["warnings"];
    assert!(listed.is_null() || *listed == json!([]), "{r}");
}

#[tokio::test]
async fn a_failed_connect_or_call_names_the_warning_after_its_error() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = ws_start(&p.ws("/nope"), &key_row("headers"), "").await;
    let extra = json!({"messages": []});
    let e = server
        .err("ws_exchange", args("w.yml", false, extra.clone()))
        .await;
    assert!(e.contains("404"), "{e}");
    assert!(e.ends_with(&format!("; warning: {WARNING}")), "{e}");
    let e = server.err("ws_exchange", args("w.yml", true, extra)).await;
    assert!(!e.contains("warning"), "{e}");

    // gRPC refuses the hidden character itself, so the call's error carries the warning.
    let s = grpc_server().await;
    let under = key_row("metadata") + MESSAGES;
    let server = grpc_start(&s.url(false), "/echo.Echo/Unary", &under, "").await;
    let e = server
        .err("grpc_call", args("g.yml", false, json!({})))
        .await;
    assert!(e.contains("non-ASCII"), "{e}");
    assert!(e.ends_with(&format!("; warning: {WARNING}")), "{e}");
}

const IN_MESSAGE: &str = "hidden character U+202E in the message, from variable \"rlo\"";

/// The `warnings` of each `sent` event of a tool result, an absent key read as none.
fn sent_warnings(r: &Value) -> Vec<Value> {
    (r["events"].as_array().expect("events").iter())
        .filter(|e| e["kind"] == "sent")
        .map(|e| e.get("warnings").cloned().unwrap_or(json!([])))
        .collect()
}

#[tokio::test]
async fn ws_exchange_lists_a_message_warning_on_its_sent_event() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = ws_start(&p.ws("/ws"), "", "").await;
    let args = json!({
        "path": "w.yml",
        "vars": {"rlo": "\u{202e}"},
        "messages": [],
        "text": ["a{{rlo}}b", "a{{rlo}}b", "plain"],
        "until": {"count": 3},
    });
    let r = server.ok("ws_exchange", args).await;
    assert_eq!(
        sent_warnings(&r),
        [json!([IN_MESSAGE]), json!([]), json!([])],
        "{r}"
    );
}

#[tokio::test]
async fn grpc_call_lists_a_message_warning_on_its_sent_event() {
    let s = grpc_server().await;
    let server = grpc_start(&s.url(false), "/echo.Echo/Unary", MESSAGES, "").await;
    let args = json!({
        "path": "g.yml",
        "vars": {"rlo": "\u{202e}"},
        "data": ["{\"text\":\"a{{rlo}}\"}"],
    });
    let r = server.ok("grpc_call", args).await;
    assert_eq!(sent_warnings(&r), [json!([IN_MESSAGE])], "{r}");
}
