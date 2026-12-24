//! Calling tools: results, tool errors, argument checks, the call timeout, the size cap, and
//! the server requests a call may trigger, refused with -32601.

use crate::common::bounded;
use crate::common::mcp::{drop_once_waiting, http_item, open, saw_cancel};
use crate::common::mcp_server::{McpScript, mcp_server};
use apinata_core::{ContextOptions, McpContent, McpError, McpEventKind};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test]
async fn a_tool_returns_text_and_structured_json() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let r = s
        .call_tool("add", r#"{"a": 2, "b": 3}"#)
        .await
        .expect("called");
    assert!(!r.is_error);
    assert_eq!(
        r.content,
        vec![McpContent::Text {
            text: "5".to_owned()
        }]
    );
    let structured: serde_json::Value =
        serde_json::from_str(r.structured_json.as_deref().expect("structured")).expect("json");
    assert_eq!(structured, serde_json::json!({"sum": 5.0}));
}

#[tokio::test]
async fn blank_arguments_send_none() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let r = s.call_tool("add", "  \n").await.expect("called");
    assert_eq!(
        r.content,
        vec![McpContent::Text {
            text: "0".to_owned()
        }]
    );
}

#[tokio::test]
async fn arguments_that_are_not_a_json_object_are_refused_before_sending() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let before = s.events_since(0).events.len();
    for args in ["[1, 2]", "{", "\"text\""] {
        let err = s.call_tool("add", args).await.expect_err(args);
        assert!(
            matches!(err, McpError::InvalidArguments { .. }),
            "{args}: {err:?}"
        );
    }
    assert_eq!(s.events_since(0).events.len(), before);
}

#[tokio::test]
async fn a_tool_error_is_a_result_and_an_unknown_tool_a_server_error() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let r = s.call_tool("fail", "").await.expect("called");
    assert!(r.is_error);
    assert_eq!(
        r.content,
        vec![McpContent::Text {
            text: "it broke".to_owned()
        }]
    );
    let err = s.call_tool("nope", "").await.expect_err("unknown");
    assert!(
        matches!(err, McpError::Server { code: -32602, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_call_past_its_timeout_is_cancelled_and_the_session_stays_open() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(
        &server.url,
        "",
        "settings:\n  callTimeout: 300\n",
    ))
    .await;
    let err = bounded(s.call_tool("slow", ""))
        .await
        .expect_err("timed out");
    assert!(matches!(err, McpError::TimedOut { ms: 300 }), "{err:?}");
    bounded(async {
        while !server.seen.cancelled.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let cancelled = McpEventKind::Sent {
        method: Some("notifications/cancelled".to_owned()),
    };
    assert!(s.events_since(0).events.iter().any(|e| e.kind == cancelled));
    assert_eq!(s.list_tools().await.expect("still open").len(), 6);
}

#[tokio::test]
async fn a_reply_over_16_mib_fails_the_call_and_never_reaches_the_log() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let err = bounded(s.call_tool("big", ""))
        .await
        .expect_err("too large");
    assert!(matches!(err, McpError::NoAnswer), "{err:?}");
    assert!(s.events_since(0).events.iter().all(|e| e.size < 16 << 20));
    assert_eq!(s.list_tools().await.expect("still open").len(), 6);
}

#[tokio::test]
async fn an_auth_header_value_is_masked_in_the_log_but_not_in_the_result() {
    let server = mcp_server(McpScript::default()).await;
    let under = "  auth:\n    type: bearer\n    token: \"{{token}}\"\n";
    let options = ContextOptions::new().sensitive_env_var("token", "b34rer-t0ken-value");
    let item = crate::common::mcp::mcp_item(
        crate::common::ROOT,
        "http",
        &format!("  url: \"{}\"\n{under}", server.url),
        "",
        options,
    );
    let s = open(&item).await;
    let r = s.call_tool("whoami", "").await.expect("called");
    assert_eq!(
        r.content,
        vec![McpContent::Text {
            text: "Bearer b34rer-t0ken-value".to_owned()
        }]
    );
    let events = s.events_since(0).events;
    assert!(
        events
            .iter()
            .all(|e| !e.data.contains("b34rer-t0ken-value"))
    );
    assert!(events.iter().any(|e| e.data.contains("[redacted]")));
}

#[tokio::test]
async fn an_argument_error_never_echoes_a_masked_value() {
    let server = mcp_server(McpScript::default()).await;
    let under = "  auth:\n    type: bearer\n    token: \"{{token}}\"\n";
    let options = ContextOptions::new().sensitive_env_var("token", "b34rer-t0ken-value");
    let item = crate::common::mcp::mcp_item(
        crate::common::ROOT,
        "http",
        &format!("  url: \"{}\"\n{under}", server.url),
        "",
        options,
    );
    let s = open(&item).await;
    let err = s
        .call_tool("add", "\"b34rer-t0ken-value\"")
        .await
        .expect_err("refused");
    assert!(matches!(err, McpError::InvalidArguments { .. }), "{err:?}");
    assert!(!err.to_string().contains("b34rer-t0ken-value"), "{err}");
}

#[tokio::test]
async fn sampling_roots_and_elicitation_get_method_not_found_and_a_ping_an_answer() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    let r = bounded(s.call_tool("ask", "")).await.expect("called");
    assert_eq!(
        r.content,
        vec![McpContent::Text {
            text: "sampling:-32601 roots:-32601 elicitation:-32601 custom:-32601 ping:ok"
                .to_owned()
        }]
    );
    let events = s.events_since(0).events;
    for method in [
        "sampling/createMessage",
        "roots/list",
        "elicitation/create",
        "x-vendor/ping",
    ] {
        let refused = McpEventKind::Refused {
            method: method.to_owned(),
        };
        let asked = McpEventKind::Received {
            method: Some(method.to_owned()),
        };
        assert_eq!(
            events.iter().filter(|e| e.kind == refused).count(),
            1,
            "{method}"
        );
        assert_eq!(
            events.iter().filter(|e| e.kind == asked).count(),
            1,
            "{method}"
        );
    }
}

#[test]
fn each_content_block_reads_back_as_its_mcp_json() {
    let cases = [
        (
            McpContent::Text {
                text: "hi".to_owned(),
            },
            r#"{"type":"text","text":"hi"}"#,
        ),
        (
            McpContent::Image {
                mime_type: "image/png".to_owned(),
                data: "AAA=".to_owned(),
            },
            r#"{"type":"image","mimeType":"image/png","data":"AAA="}"#,
        ),
        (
            McpContent::Audio {
                mime_type: "audio/wav".to_owned(),
                data: "AAA=".to_owned(),
            },
            r#"{"type":"audio","mimeType":"audio/wav","data":"AAA="}"#,
        ),
        (
            McpContent::Resource {
                uri: "file:///a".to_owned(),
                mime_type: Some("text/plain".to_owned()),
                text: Some("body".to_owned()),
            },
            r#"{"type":"resource","resource":{"uri":"file:///a","mimeType":"text/plain","text":"body"}}"#,
        ),
        (
            McpContent::Resource {
                uri: "file:///b".to_owned(),
                mime_type: None,
                text: None,
            },
            r#"{"type":"resource","resource":{"uri":"file:///b"}}"#,
        ),
        (
            McpContent::ResourceLink {
                uri: "file:///c".to_owned(),
                name: "c".to_owned(),
            },
            r#"{"type":"resource_link","uri":"file:///c","name":"c"}"#,
        ),
        (
            McpContent::Other {
                kind: "x-new".to_owned(),
                json: r#"{"type":"x-new","n":1}"#.to_owned(),
            },
            r#"{"type":"x-new","n":1}"#,
        ),
    ];
    for (content, json) in cases {
        assert_eq!(content.json(), json, "{content:?}");
    }
}

#[tokio::test]
async fn a_call_in_flight_ends_with_the_session_instead_of_running_on() {
    let server = mcp_server(McpScript::default()).await;
    let s = std::sync::Arc::new(
        open(&http_item(
            &server.url,
            "",
            "settings:\n  callTimeout: 10000\n",
        ))
        .await,
    );
    let call = tokio::spawn({
        let s = std::sync::Arc::clone(&s);
        async move { s.call_tool("slow", "").await }
    });
    let sent = McpEventKind::Sent {
        method: Some("tools/call".to_owned()),
    };
    bounded(async {
        while !s.events_since(0).events.iter().any(|e| e.kind == sent) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    s.kill();
    let started = std::time::Instant::now();
    let err = bounded(call).await.expect("joined").expect_err("ended");
    assert!(matches!(err, McpError::Closed), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_dropped_call_is_cancelled_and_the_session_stays_open() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    drop_once_waiting(&server.seen, s.call_tool("slow", "")).await;
    saw_cancel(&s, &server.seen).await;
    let r = s
        .call_tool("add", r#"{"a": 1, "b": 2}"#)
        .await
        .expect("still open");
    assert_eq!(
        r.content,
        vec![McpContent::Text {
            text: "3".to_owned()
        }]
    );
}
