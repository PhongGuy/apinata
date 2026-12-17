//! `mcp_call`: one saved call or one named tool of an HTTP MCP item, answered with its result
//! row and the tool's answer, under the host policy and masking.

use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, TestServer};
use crate::run_folder_mcp::mcp_item;

use std::sync::atomic::Ordering;

use serde_json::json;

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);
const OOPS: (&str, &str, &str) = ("oops", "fail", "");

/// A server whose collection holds `m.yml`: an MCP item at `url` with `under`, `calls` and `top`.
async fn start(url: &str, under: &str, calls: &[(&str, &str, &str)], top: &str) -> TestServer {
    let m = mcp_item("m", 1, url, under, calls, top);
    TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await
}

#[tokio::test]
async fn a_saved_call_runs_by_title_or_by_index() {
    let s = mcp_server(McpScript::default()).await;
    let server = start(&s.url, "", &[SUM, OOPS], "").await;
    let r = server
        .ok("mcp_call", json!({"path": "m.yml", "call": "oops"}))
        .await;
    assert_eq!(r["item"]["outcome"], "failed", "{r}");
    assert_eq!(r["item"]["mcp"]["call"], 1, "{r}");
    assert_eq!(r["item"]["mcp"]["title"], "oops", "{r}");
    assert_eq!(r["tool"], "fail", "{r}");
    assert_eq!(r["answer"]["is_error"], true, "{r}");
    assert_eq!(
        r["answer"]["content"],
        json!([{"type": "text", "text": "it broke"}]),
        "{r}"
    );
    let r = server
        .ok("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert_eq!(r["item"]["outcome"], "passed", "{r}");
    assert_eq!(r["item"]["mcp"]["call"], 0, "{r}");
    assert_eq!(
        r["answer"]["content"],
        json!([{"type": "text", "text": "3"}]),
        "{r}"
    );
    assert_eq!(r["answer"]["structured"]["sum"], 3.0, "{r}");
    assert_eq!(r["answer"]["truncated"], false, "{r}");
    assert_eq!(
        s.seen.tool_lists.load(Ordering::SeqCst),
        2,
        "one session per call"
    );
}

#[tokio::test]
async fn a_named_tool_runs_with_its_arguments_and_no_saved_call() {
    let s = mcp_server(McpScript::default()).await;
    let server = start(&s.url, "", &[], "").await;
    let args = json!({"path": "m.yml", "tool": "add", "arguments": {"a": 2, "b": 5}});
    let r = server.ok("mcp_call", args).await;
    assert_eq!(r["item"]["outcome"], "passed", "{r}");
    assert!(r["item"].get("mcp").is_none(), "{r}");
    assert_eq!(r["tool"], "add", "{r}");
    assert_eq!(
        r["answer"]["content"],
        json!([{"type": "text", "text": "7"}]),
        "{r}"
    );
}

#[tokio::test]
async fn hidden_values_are_masked_in_the_answer_and_the_row() {
    const SECRET: &str = "Whoami-Secret-58";
    let s = mcp_server(McpScript::default()).await;
    let under = "  headers:\n    - name: Authorization\n      value: \"Bearer {{tok}}\"\n";
    let m = mcp_item("m", 1, &s.url, under, &[], "");
    let env = "name: dev\nvariables:\n  - name: tok\n    secret: true\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("m.yml", &m),
        ("environments/dev.yml", env),
    ])
    .await;
    server.set_secret("dev", "tok", SECRET);
    let args = json!({"path": "m.yml", "environment": "dev", "tool": "whoami", "arguments": {"note": "{{tok}}"}});
    let r = server.ok("mcp_call", args).await;
    assert_eq!(r["item"]["outcome"], "passed", "{r}");
    let shown = r["answer"]["content"][0]["text"]
        .as_str()
        .expect("a text block");
    assert!(
        shown.starts_with("Bearer "),
        "the header was not echoed: {r}"
    );
    assert!(!r.to_string().contains(SECRET), "{r}");
}

#[tokio::test]
async fn a_tool_the_server_does_not_list_fails_without_a_call() {
    let s = mcp_server(McpScript::default()).await;
    let server = start(&s.url, "", &[], "").await;
    let args = json!({"path": "m.yml", "tool": "echo", "arguments": {"texts": ["hi"]}});
    let r = server.ok("mcp_call", args).await;
    assert_eq!(r["item"]["outcome"], "failed", "{r}");
    assert_eq!(
        r["item"]["error"], "the server offers no tool `echo`",
        "{r}"
    );
    assert!(r.get("answer").is_none(), "{r}");
}

#[tokio::test]
async fn an_untrusted_host_files_an_approval_and_errors_the_row() {
    let server = start("http://api.example.com:9/mcp", "", &[SUM], "").await;
    let r = server
        .ok("mcp_call", json!({"path": "m.yml", "call": "sum"}))
        .await;
    assert_eq!(r["item"]["outcome"], "errored", "{r}");
    let e = r["item"]["error"].as_str().expect("an error");
    assert!(e.contains("`api.example.com`"), "{e}");
    assert!(
        e.contains("Approval requested in the Apinata app; retry after the user approves."),
        "{e}"
    );
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(
        (pending[0].host.as_str(), pending[0].request.as_str()),
        ("api.example.com", "m.yml")
    );
}

#[tokio::test]
async fn a_bad_choice_is_refused_before_anything_connects() {
    let s = mcp_server(McpScript::default()).await;
    let server = start(&s.url, "", &[SUM], "").await;
    let cases = [
        (
            json!({"path": "m.yml", "call": 0, "tool": "add"}),
            "give `call` or `tool`, not both; nothing was sent",
        ),
        (
            json!({"path": "m.yml", "call": 3}),
            "there is no saved call 3; this request has 1; nothing was sent",
        ),
        (
            json!({"path": "m.yml", "call": "nope"}),
            "no saved call is titled \"nope\"; the titles are: \"sum\"; nothing was sent",
        ),
    ];
    for (args, text) in cases {
        assert_eq!(server.err("mcp_call", args).await, text);
    }
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

#[tokio::test]
async fn arguments_over_the_limit_are_refused_before_anything_connects() {
    let s = mcp_server(McpScript::default()).await;
    let server = start(&s.url, "", &[], "").await;
    let big = "x".repeat(1024 * 1024);
    let args = json!({"path": "m.yml", "tool": "add", "arguments": {"t": big}});
    let e = server.err("mcp_call", args).await;
    assert_eq!(e, "`arguments` is over the 1 MiB limit; nothing was sent");
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

#[tokio::test]
async fn max_answer_bytes_cuts_the_answer_and_says_so() {
    let s = mcp_server(McpScript::default()).await;
    let server = start(&s.url, "", &[], "").await;
    let args = json!({"path": "m.yml", "tool": "add", "arguments": {"a": 1, "b": 2}, "max_answer_bytes": 1});
    let r = server.ok("mcp_call", args).await;
    assert_eq!(
        r["answer"]["content"],
        json!([{"type": "text", "text": "3"}]),
        "{r}"
    );
    assert!(r["answer"].get("structured").is_none(), "{r}");
    assert_eq!(r["answer"]["truncated"], true, "{r}");
    assert!(
        r["answer"]["total_bytes"].as_u64().is_some_and(|n| n > 1),
        "{r}"
    );
}
