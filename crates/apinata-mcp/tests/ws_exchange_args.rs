//! ws_exchange arguments: limit ranges, message titles, typed text, and variables that do not resolve.

use crate::common::ws_peer::{Script, Then, peer};
use crate::common::{ROOT, TestServer, request};
use crate::ws_exchange::{MESSAGES, start};
use serde_json::json;

#[tokio::test]
async fn limits_out_of_range_are_refused_before_connecting() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), "", "").await;
    for (until, name) in [
        (json!({"count": 0}), "until.count"),
        (json!({"count": 201}), "until.count"),
        (json!({"idle_ms": 0}), "until.idle_ms"),
        (json!({"idle_ms": 10001}), "until.idle_ms"),
        (json!({"max_ms": 60001}), "until.max_ms"),
    ] {
        let e = server
            .err("ws_exchange", json!({"path": "w.yml", "until": until}))
            .await;
        assert!(e.contains(name) && e.ends_with("nothing was sent"), "{e}");
    }
    assert!(p.seen.lines().is_empty(), "{:?}", p.seen.lines());
}

#[tokio::test]
async fn titles_pick_messages_in_order_and_all_skips_blank_ones() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), MESSAGES, "").await;
    let args = json!({"path": "w.yml", "vars": {"who": "me"}, "messages": ["second", "first"], "until": {"idle_ms": 300}});
    server.ok("ws_exchange", args).await;
    assert_eq!(p.seen.with_prefix("recv: "), ["{\"n\":2}", "hello me"]);

    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), MESSAGES, "").await;
    let args = json!({"path": "w.yml", "vars": {"who": "me"}, "messages": "all", "until": {"idle_ms": 300}});
    let r = server.ok("ws_exchange", args).await;
    assert_eq!(r["sent"], 2);
    assert_eq!(p.seen.with_prefix("recv: "), ["hello me", "{\"n\":2}"]);
}

#[tokio::test]
async fn an_unknown_title_lists_the_titles_and_connects_nowhere() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), MESSAGES, "").await;
    let e = server
        .err(
            "ws_exchange",
            json!({"path": "w.yml", "messages": ["nope"]}),
        )
        .await;
    assert!(
        e.contains("`nope`") && e.contains("`first`, `empty`, `second`"),
        "{e}"
    );
    assert!(p.seen.lines().is_empty());
}

#[tokio::test]
async fn an_http_item_or_an_undefined_url_variable_sends_nothing() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &request("r", 1, "GET", &p.http("/ws"))),
        (
            "w.yml",
            &crate::ws_exchange::ws_item(&format!("{}/{{{{nope}}}}", p.ws("")), "", ""),
        ),
    ])
    .await;
    let e = server.err("ws_exchange", json!({"path": "r.yml"})).await;
    assert!(
        e.contains("cannot be opened as WebSocket connections") && e.ends_with("nothing was sent"),
        "{e}"
    );
    let e = server.err("ws_exchange", json!({"path": "w.yml"})).await;
    assert!(e.contains("nope") && e.contains("nothing was sent"), "{e}");
    assert!(p.seen.lines().is_empty(), "{:?}", p.seen.lines());
}

#[tokio::test]
async fn a_refused_handshake_is_a_tool_error_with_its_status() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/nope"), "", "").await;
    let e = server.err("ws_exchange", json!({"path": "w.yml"})).await;
    assert!(e.contains("404"), "{e}");
    assert_eq!(p.seen.with_prefix("path: "), ["/nope"]);
}

#[tokio::test]
async fn an_unresolved_message_is_an_error_event_and_the_rest_still_go() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), MESSAGES, "").await;
    let r = server
        .ok(
            "ws_exchange",
            json!({"path": "w.yml", "until": {"idle_ms": 300}}),
        )
        .await;
    let error = r["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "error")
        .expect("an error event");
    assert!(error["data"].as_str().unwrap().contains("who"), "{error}");
    assert_eq!(p.seen.with_prefix("recv: "), ["{\"n\":2}"]);
}

#[tokio::test]
async fn assertions_alone_on_the_item_are_named_in_warnings() {
    let p = peer(Script::open(Then::Echo)).await;
    let top = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"101\"\n";
    let server = start(&p.ws("/ws"), "", top).await;
    let r = server
        .ok(
            "ws_exchange",
            json!({"path": "w.yml", "messages": [], "until": {"idle_ms": 200}}),
        )
        .await;
    assert_eq!(
        r["warnings"],
        json!(["scripts, tests and assertions do not run on WebSocket requests"])
    );
}

#[tokio::test]
async fn text_is_sent_after_the_saved_messages_with_variables_resolved() {
    let p = peer(Script::open(Then::Echo)).await;
    let server = start(&p.ws("/ws"), "", "").await;
    let args = json!({"path": "w.yml", "vars": {"who": "me"}, "text": ["x {{who}}", "y"], "until": {"idle_ms": 300}});
    let r = server.ok("ws_exchange", args).await;
    assert_eq!(r["sent"], 2);
    assert_eq!(p.seen.with_prefix("recv: "), ["x me", "y"]);
}

#[tokio::test]
async fn scripts_on_the_item_are_named_in_warnings() {
    let p = peer(Script::open(Then::Echo)).await;
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"test('x', () => {})\"\n";
    let server = start(&p.ws("/ws"), "", top).await;
    let r = server
        .ok(
            "ws_exchange",
            json!({"path": "w.yml", "messages": [], "until": {"idle_ms": 200}}),
        )
        .await;
    assert_eq!(
        r["warnings"],
        json!(["scripts, tests and assertions do not run on WebSocket requests"])
    );
}
