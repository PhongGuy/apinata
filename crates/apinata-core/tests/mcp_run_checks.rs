//! How an MCP call row is judged: its assertions over the spec-shaped result, `isError` when
//! no check decided, and the guard that cannot judge an MCP target.

use std::path::PathBuf;
use std::sync::Arc;

use apinata_core::{
    CancelHandle, ContextOptions, ExecError, ExecOptions, LaunchConsent, McpPlan, McpTarget,
    Outcome, PlanOptions, RequestResult, ResolvedRequest, ResultsReport, RunError, RunOptions,
    RunReport, Verdict,
};
use tempfile::TempDir;

use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::mcp_stdio::{STARTS, starts, stdio_block};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

/// `runtime.assertions` with one entry per (expression, operator, value); `None` is unary.
fn checks(list: &[(&str, &str, Option<&str>)]) -> String {
    let mut text = String::from("runtime:\n  assertions:\n");
    for (expression, operator, value) in list {
        text.push_str(&format!(
            "    - expression: {expression}\n      operator: {operator}\n"
        ));
        if let Some(value) = value {
            text.push_str(&format!("      value: \"{value}\"\n"));
        }
    }
    text
}

async fn go(files: &[(&str, String)], opts: RunOptions, ctx: ContextOptions) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    run_items(
        files,
        &plan,
        opts,
        ctx,
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await
}

async fn one(calls: &[(&str, &str, &str)], top: &str) -> RequestResult {
    let server = mcp_server(McpScript::default()).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), calls, top);
    let report = go(&[("m.yml", m)], RunOptions::new(), ContextOptions::new()).await;
    assert_eq!(report.results.len(), 1);
    (*report.results[0]).clone()
}

fn verdicts(r: &RequestResult) -> Vec<&'static str> {
    (r.assertions.iter())
        .map(|a| match a.verdict() {
            Verdict::Pass => "pass",
            Verdict::Fail { .. } => "fail",
            _ => "skipped",
        })
        .collect()
}

/// A start log in its own directory and a consent callback for any target.
fn consenting() -> (TempDir, PathBuf, RunOptions) {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    // The root only scopes revocation; nothing revokes it here.
    let root = spot.path().to_path_buf();
    let consent = Arc::new(move |t: &McpTarget| LaunchConsent::for_collection(&root, t));
    (spot, log, RunOptions::new().mcp_consent(consent))
}

#[tokio::test]
async fn an_expected_tool_error_passes_its_check() {
    let r = one(
        &[("oops", "fail", "")],
        &checks(&[("res.body.isError", "eq", Some("true"))]),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.assertions);
    assert_eq!(verdicts(&r), ["pass"]);
}

#[tokio::test]
async fn with_only_skipped_checks_is_error_fails_the_row() {
    let r = one(
        &[("oops", "fail", "")],
        &checks(&[("res.status", "eq", Some("200"))]),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Failed);
    assert_eq!(verdicts(&r), ["skipped"]);
}

#[tokio::test]
async fn with_no_checks_is_error_decides() {
    assert_eq!(
        one(&[("oops", "fail", "")], "").await.outcome,
        Outcome::Failed
    );
    assert_eq!(one(&[SUM], "").await.outcome, Outcome::Passed);
}

#[tokio::test]
async fn checks_read_the_result_and_the_round_trip() {
    let list = [
        ("res.body.structuredContent.sum", "eq", Some("3")),
        ("res.body.isError", "eq", Some("false")),
        ("res.body.content", "isArray", None),
        ("res.responseTime", "lt", Some("60000")),
        ("res.headers.x", "eq", Some("y")),
    ];
    let r = one(&[SUM], &checks(&list)).await;
    assert_eq!(verdicts(&r), ["pass", "pass", "pass", "pass", "skipped"]);
    assert_eq!(r.outcome, Outcome::Passed);
    let gone = one(
        &[("oops", "fail", "")],
        &checks(&[("res.body.structuredContent", "isUndefined", None)]),
    )
    .await;
    assert_eq!(verdicts(&gone), ["pass"]);
}

#[tokio::test]
async fn a_secret_the_tool_echoes_is_masked_in_the_json_report() {
    let server = mcp_server(McpScript::default()).await;
    let auth = "  auth:\n    type: bearer\n    token: \"{{token}}\"\n";
    let block = format!("{}{auth}", http_block(&server.url));
    let top = checks(&[("res.body.content[0].text", "isUndefined", None)]);
    let m = mcp_yaml("m", 1, &block, &[("who", "whoami", "")], &top);
    let ctx = ContextOptions::new().sensitive_env_var("token", "s3cr3t-echo-value");
    let report = go(&[("m.yml", m)], RunOptions::new(), ctx).await;
    assert_eq!(report.results[0].outcome, Outcome::Failed);
    let rows: Vec<&RequestResult> = report.results.iter().map(|r| r.as_ref()).collect();
    let json = ResultsReport::new(Vec::new(), rows).to_json();
    assert!(!json.contains("s3cr3t-echo-value"), "{json}");
    assert!(json.contains("[redacted]"), "{json}");
}

#[tokio::test]
async fn a_guarded_run_refuses_mcp_rows_unsent() {
    let (_spot, log, opts) = consenting();
    let s = mcp_yaml(
        "s",
        1,
        &stdio_block("serve", &[(STARTS, &log.to_string_lossy())]),
        &[SUM],
        "",
    );
    let report = go(
        &[("s.yml", s)],
        opts.guard(Arc::new(|_: &ResolvedRequest| -> Option<String> { None })),
        ContextOptions::new(),
    )
    .await;
    assert!(
        matches!(&report.results[0].error, Some(RunError::Refused { message })
            if message == "MCP requests cannot be checked by this run's guard, so this one was not sent"),
        "{:?}",
        report.results[0].error
    );
    assert_eq!(starts(&log), 0);
}

#[tokio::test]
async fn a_guarded_run_with_an_mcp_guard_calls_the_tool() {
    let server = mcp_server(McpScript::default()).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], "");
    let judged = Arc::new(std::sync::Mutex::new(Vec::new()));
    let urls = Arc::clone(&judged);
    let opts = RunOptions::new()
        .guard(Arc::new(|_: &ResolvedRequest| -> Option<String> { None }))
        .mcp_guard(Arc::new(move |t: &McpTarget| -> Option<String> {
            let url = t.url().unwrap_or_default().to_owned();
            urls.lock().expect("lock").push(url);
            None
        }));
    let report = go(&[("m.yml", m)], opts, ContextOptions::new()).await;
    let outcomes: Vec<Outcome> = report.results.iter().map(|r| r.outcome).collect();
    assert_eq!(
        outcomes,
        [Outcome::Passed, Outcome::Passed],
        "{:?}",
        report.results[0].error
    );
    // One session per item and pass, so its target is judged once.
    assert_eq!(
        *judged.lock().expect("lock"),
        std::slice::from_ref(&server.url)
    );
}

#[tokio::test]
async fn an_mcp_guard_refusal_errors_every_row_and_connects_nothing() {
    let server = mcp_server(McpScript::default()).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], "");
    let opts = RunOptions::new()
        .guard(Arc::new(|_: &ResolvedRequest| -> Option<String> { None }))
        .mcp_guard(Arc::new(|_: &McpTarget| Some("not this one".to_owned())));
    let report = go(&[("m.yml", m)], opts, ContextOptions::new()).await;
    assert_eq!(report.results.len(), 2);
    for r in &report.results {
        assert_eq!(r.outcome, Outcome::Errored);
        assert!(
            matches!(&r.error, Some(RunError::Refused { message }) if message == "not this one"),
            "{:?}",
            r.error
        );
    }
    assert!(
        server
            .seen
            .client_capabilities
            .lock()
            .expect("lock")
            .is_none(),
        "the session was opened"
    );
}

#[tokio::test]
async fn a_host_the_policy_refuses_is_an_exec_error_on_every_row() {
    let m = mcp_yaml(
        "m",
        1,
        &http_block("http://api.example.com:9/mcp"),
        &[SUM, SUM],
        "",
    );
    let exec = ExecOptions::new().host_policy(Arc::new(|_: &str| false));
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[("m.yml", m)],
        &plan,
        RunOptions::new(),
        ContextOptions::new(),
        exec,
        CancelHandle::new(),
    )
    .await;
    assert_eq!(report.results.len(), 2);
    for r in &report.results {
        assert_eq!(r.outcome, Outcome::Errored);
        assert!(
            matches!(&r.error, Some(RunError::Exec(ExecError::HostNotAllowed { hop: 0, host, .. }))
                if host == "api.example.com"),
            "{:?}",
            r.error
        );
        assert_eq!(
            r.error.as_ref().map(ToString::to_string).as_deref(),
            Some("host `api.example.com` is not allowed (hop 0)")
        );
    }
}
