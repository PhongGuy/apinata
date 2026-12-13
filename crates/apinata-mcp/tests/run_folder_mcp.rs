//! `run_folder` over MCP items: one row per saved call on one session, stdio items skipped
//! unstarted, an untrusted host filed once, and the Host header checked before and during
//! the run.

use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, TestServer, request};

use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

/// An HTTP MCP item at `url`: `under` joins the `mcp` block after the URL, then the saved
/// `calls` (title, tool, JSON arguments), then `top` at the root.
pub fn mcp_item(
    name: &str,
    seq: u32,
    url: &str,
    under: &str,
    calls: &[(&str, &str, &str)],
    top: &str,
) -> String {
    let quote = |text: &str| serde_json::to_string(text).expect("quote");
    let mut text = format!(
        "info:\n  name: {name}\n  type: mcp\n  seq: {seq}\nmcp:\n  transport: http\n  url: \"{url}\"\n{under}"
    );
    if !calls.is_empty() {
        text.push_str("  calls:\n");
        for (title, tool, arguments) in calls {
            text.push_str(&format!(
                "    - title: {}\n      selected: false\n      tool: {}\n      arguments: {}\n",
                quote(title),
                quote(tool),
                quote(arguments)
            ));
        }
    }
    text.push_str(top);
    text
}

/// The `results` array of a run.
fn rows(r: &Value) -> &Vec<Value> {
    r["results"].as_array().expect("results")
}

#[tokio::test]
async fn each_saved_call_runs_as_its_own_row() {
    let s = mcp_server(McpScript::default()).await;
    let m = mcp_item("m", 1, &s.url, "", &[SUM, SUM, ("oops", "fail", "")], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert!(r.get("skipped_files").is_none(), "{r}");
    assert_eq!(r["summary"]["requests"], 3, "{r}");
    let outcomes: Vec<&str> = rows(&r)
        .iter()
        .map(|i| i["outcome"].as_str().expect("an outcome"))
        .collect();
    assert_eq!(outcomes, ["passed", "passed", "failed"], "{r}");
    for row in rows(&r) {
        assert_eq!(row["path"], "m.yml");
        assert_eq!(row["error"], Value::Null, "{row}");
    }
    assert_eq!(s.seen.tool_lists.load(Ordering::SeqCst), 1, "one session");
}

#[tokio::test]
async fn a_stdio_item_is_skipped_and_never_started() {
    let s = mcp_server(McpScript::default()).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("spawned");
    let local = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 1\nmcp:\n  transport: stdio\n  command: touch\n  args:\n    - '{}'\n  calls:\n    - title: \"t\"\n      selected: false\n      tool: \"add\"\n      arguments: \"{{}}\"\n",
        marker.display()
    );
    let m = mcp_item("m", 2, &s.url, "", &[SUM], "");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("local.yml", &local),
        ("m.yml", &m),
    ])
    .await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r).len(), 1, "{r}");
    assert_eq!(rows(&r)[0]["path"], "m.yml");
    let skipped: Vec<&str> = r["skipped_files"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|s| s.as_str().expect("a skip note"))
        .collect();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(
        skipped[0].contains("local.yml")
            && skipped[0].contains("it runs a local command, which this run does not allow"),
        "{skipped:?}"
    );
    assert!(!marker.exists(), "the command ran");
}

#[tokio::test]
async fn an_untrusted_host_is_filed_once_and_every_row_says_so() {
    let m = mcp_item("m", 1, "http://api.example.com:9/mcp", "", &[SUM, SUM], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r).len(), 2, "{r}");
    for row in rows(&r) {
        assert_eq!(row["outcome"], "errored", "{row}");
        let e = row["error"].as_str().expect("an error");
        assert!(e.contains("`api.example.com`"), "{e}");
        assert!(
            e.contains("Approval requested in the Apinata app; retry after the user approves."),
            "{e}"
        );
        assert!(!e.contains("dismissed"), "{e}");
    }
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(
        (pending[0].host.as_str(), pending[0].request.as_str()),
        ("api.example.com", "m.yml")
    );
}

#[tokio::test]
async fn each_mcp_row_reports_its_call_and_other_rows_do_not() {
    let s = mcp_server(McpScript::default()).await;
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&api)
        .await;
    let a = request("a", 1, "GET", &format!("{}/a", api.uri()));
    let m = mcp_item("m", 2, &s.url, "", &[SUM, SUM, ("oops", "fail", "")], "");
    let server =
        TestServer::start(&[("opencollection.yml", ROOT), ("a.yml", &a), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r).len(), 4, "{r}");
    assert!(rows(&r)[0].get("mcp").is_none(), "{r}");
    let calls: Vec<(Value, Value, Value, Value)> = rows(&r)[1..]
        .iter()
        .map(|row| {
            let d = &row["mcp"];
            (
                d["call"].clone(),
                d["title"].clone(),
                d["tool"].clone(),
                d["is_error"].clone(),
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            (json!(0), json!("sum"), json!("add"), json!(false)),
            (json!(1), json!("sum"), json!("add"), json!(false)),
            (json!(2), json!("oops"), json!("fail"), json!(true)),
        ],
        "{r}"
    );
    for row in &rows(&r)[1..] {
        assert!(row["mcp"]["duration_ms"].is_u64(), "{row}");
    }
}

#[tokio::test]
async fn a_row_with_no_answer_reports_its_call_without_a_result() {
    let m = mcp_item("m", 1, "http://api.example.com:9/mcp", "", &[SUM], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(
        rows(&r)[0]["mcp"],
        json!({"call": 0, "title": "sum", "tool": "add", "is_error": null, "duration_ms": null}),
        "{r}"
    );
}

#[tokio::test]
async fn the_tool_description_tells_an_agent_about_mcp_items() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "run_folder")
        .expect("run_folder");
    let text = tool.description.as_deref().expect("a description");
    for words in [
        "MCP items over HTTP",
        "`mcp` (call, title, tool, is_error, duration_ms)",
        "never started",
    ] {
        assert!(text.contains(words), "{words}: {text}");
    }
}
