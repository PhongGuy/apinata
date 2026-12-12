//! The MCP fixtures the run tests lean on: the stdio fixture's `add` and `fail` tools and its
//! start log, the HTTP fixture's listing counter and tool-less capabilities, and the item
//! helpers.

use std::sync::atomic::Ordering;

use apinata_core::{ContextOptions, McpError, McpTransport};
use tempfile::TempDir;

use crate::common::mcp::{http_block, http_item, mcp_yaml, open};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::mcp_stdio::{STARTS, first_text, open_stdio, starts, stdio_fixture};
use crate::common::{ROOT, bounded, request, setup};

#[tokio::test]
async fn the_stdio_fixture_adds_fails_and_logs_each_start() {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    let item = stdio_fixture(
        "serve",
        &[(STARTS, &log.to_string_lossy())],
        ContextOptions::new(),
    );
    for _ in 0..2 {
        let s = open_stdio(&item).await;
        let sum = bounded(s.call_tool("add", r#"{"a": 1, "b": 2}"#))
            .await
            .expect("added");
        assert_eq!(first_text(&sum), "3");
        assert_eq!(sum.structured_json.as_deref(), Some(r#"{"sum":3}"#));
        let failed = bounded(s.call_tool("fail", "")).await.expect("called");
        assert!(failed.is_error);
        assert_eq!(first_text(&failed), "it broke");
        bounded(s.close()).await;
    }
    assert_eq!(starts(&log), 2);
}

#[tokio::test]
async fn the_http_fixture_counts_its_tool_listings() {
    let server = mcp_server(McpScript::default()).await;
    let s = open(&http_item(&server.url, "", "")).await;
    bounded(s.list_tools()).await.expect("listed");
    bounded(s.list_tools()).await.expect("listed again");
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_server_without_tools_declares_none_and_refuses_to_list_them() {
    let script = McpScript {
        tools_undeclared: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let s = open(&http_item(&server.url, "", "")).await;
    assert!(!s.server_info().offers.tools);
    assert!(bounded(s.list_tools()).await.is_err());
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_die_second_mode_answers_once_then_ends_the_session() {
    let item = stdio_fixture("die_second", &[], ContextOptions::new());
    let s = open_stdio(&item).await;
    let sum = bounded(s.call_tool("add", r#"{"a": 1, "b": 2}"#))
        .await
        .expect("first call");
    assert_eq!(first_text(&sum), "3");
    let err = bounded(s.call_tool("add", r#"{"a": 1, "b": 2}"#))
        .await
        .expect_err("the server died");
    assert!(
        matches!(err, McpError::Closed | McpError::NoAnswer),
        "{err:?}"
    );
}

#[test]
fn an_item_written_by_the_helpers_reads_back_its_calls() {
    let calls = [("sum", "add", r#"{"a": 1}"#), ("", "fail", "")];
    let text = mcp_yaml("m", 1, &http_block("http://127.0.0.1:1/mcp"), &calls, "");
    let (_dir, c, _ctx) = setup(&[("opencollection.yml", ROOT), ("m.yml", &text)]);
    let m = request(&c, "m.yml");
    assert_eq!(m.mcp_transport(), Some(McpTransport::Http));
    let read: Vec<(String, String, String)> = (m.mcp_calls().into_iter())
        .map(|call| (call.title, call.tool, call.arguments))
        .collect();
    let want = [
        ("sum".to_owned(), "add".to_owned(), r#"{"a": 1}"#.to_owned()),
        (String::new(), "fail".to_owned(), String::new()),
    ];
    assert_eq!(read, want);
}
