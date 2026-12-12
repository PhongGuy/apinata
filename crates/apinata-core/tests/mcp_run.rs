//! MCP items in a collection run: one row per saved call in order, one session per item and
//! pass, and the rows a setup failure, a missing tool, a stop or a dead server leaves.

use std::sync::atomic::Ordering;

use apinata_core::{
    CancelHandle, ContextOptions, ExecOptions, McpPlan, Outcome, PlanOptions, RequestResult,
    ResolveError, RunError, RunOptions, RunReport,
};

use crate::common::dead_port;
use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

async fn go(files: &[(&str, String)], opts: RunOptions) -> RunReport {
    go_with(files, opts, ExecOptions::new(), CancelHandle::new()).await
}

async fn go_with(
    files: &[(&str, String)],
    opts: RunOptions,
    exec: ExecOptions,
    cancel: CancelHandle,
) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new());
    run_items(files, &plan, opts, ContextOptions::new(), exec, cancel).await
}

/// Each row as `name#call:outcome`, `-` for a row with no call.
fn rows(report: &RunReport) -> Vec<String> {
    (report.results.iter())
        .map(|r| {
            let call = (r.mcp.as_ref()).map_or_else(|| "-".to_owned(), |m| m.index.to_string());
            format!("{}#{call}:{:?}", r.name, r.outcome)
        })
        .collect()
}

fn error(r: &RequestResult) -> String {
    r.error
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default()
}

#[tokio::test]
async fn each_saved_call_runs_as_its_own_row_in_order() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [SUM, ("", "fail", "")];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(report.results.len(), 2);
    let (sum, fail) = (&report.results[0], &report.results[1]);
    assert_eq!((sum.path.as_str(), sum.name.as_str()), ("m.yml", "m"));
    assert_eq!(sum.outcome, Outcome::Passed, "{:?}", sum.error);
    assert!(sum.response.is_none());
    let s = sum.mcp.as_ref().expect("summary");
    assert_eq!(
        (s.index, s.title.as_str(), s.tool.as_str(), s.is_error),
        (0, "sum", "add", Some(false))
    );
    assert!(s.duration.is_some());
    let f = fail.mcp.as_ref().expect("summary");
    assert_eq!(
        (f.index, f.title.as_str(), f.tool.as_str(), f.is_error),
        (1, "", "fail", Some(true))
    );
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn each_item_opens_its_own_session() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let report = go(
        &[
            ("a.yml", mcp_yaml("a", 1, &block, &[SUM, SUM], "")),
            ("b.yml", mcp_yaml("b", 2, &block, &[SUM, SUM], "")),
        ],
        RunOptions::new(),
    )
    .await;
    assert_eq!(
        rows(&report),
        ["a#0:Passed", "a#1:Passed", "b#0:Passed", "b#1:Passed"]
    );
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_tool_the_server_lacks_fails_its_row_without_a_call() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("x", "nope", "{}"), SUM];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Failed", "m#1:Passed"]);
    let missing = &report.results[0];
    assert_eq!(error(missing), "the server offers no tool `nope`");
    let s = missing.mcp.as_ref().expect("summary");
    assert_eq!((s.is_error, s.duration), (None, None));
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_errors_every_call_row() {
    let port = dead_port();
    let block = http_block(&format!("http://127.0.0.1:{port}/mcp"));
    let report = go(
        &[("m.yml", mcp_yaml("m", 1, &block, &[SUM, SUM], ""))],
        RunOptions::new(),
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    assert_eq!(error(&report.results[0]), error(&report.results[1]));
    assert!(error(&report.results[0]).contains("could not connect"));
    let reach = (report.results[0].error.as_ref()).and_then(RunError::reach_failure);
    assert_eq!(
        reach.map(|r| r.to_string()),
        Some(format!(
            "Couldn't reach 127.0.0.1:{port}: connection refused"
        ))
    );
    assert_eq!(
        report.results[1].mcp.as_ref().and_then(|m| m.is_error),
        None
    );
}

#[tokio::test]
async fn a_failed_listing_errors_every_call_row_once() {
    let script = McpScript {
        tools_fail: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    assert!(error(&report.results[1]).contains("tools are broken"));
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_server_that_declares_no_tools_is_not_asked_for_them() {
    let script = McpScript {
        tools_undeclared: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM], "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Failed"]);
    assert_eq!(error(&report.results[0]), "the server offers no tool `add`");
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_unresolved_argument_errors_its_row_and_later_calls_run() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("bad", "add", r#"{"a": {{nope}}}"#), SUM];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Passed"]);
    assert!(
        matches!(
            report.results[0].error,
            Some(RunError::Resolve(ResolveError::UndefinedVariable { .. }))
        ),
        "{:?}",
        report.results[0].error
    );
}

#[tokio::test]
async fn an_item_without_a_transport_errors_every_call_row() {
    let m = mcp_yaml(
        "m",
        1,
        "mcp:\n  transport: carrier-pigeon\n",
        &[SUM, SUM],
        "",
    );
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    assert!(matches!(
        report.results[1].error,
        Some(RunError::Resolve(ResolveError::McpNoTransport))
    ));
}
