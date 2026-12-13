//! The MCP call row in each report format, from a real run against the HTTP fixture.

use apinata_core::{
    CancelHandle, ContextOptions, ExecOptions, ItemPath, McpPlan, Outcome, PlanOptions,
    RequestResult, ResultsReport, RunOptions, ScriptOptions,
};
use serde_json::{Value, json};

use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};

const TS: &str = "2026-12-12T00:00:00.000";

async fn report_of(calls: &[(&str, &str, &str)], top: &str, opts: RunOptions) -> ResultsReport {
    let server = mcp_server(McpScript::default()).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), calls, top);
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let run = run_items(
        &[("m.yml", m)],
        &plan,
        opts,
        ContextOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let results: Vec<RequestResult> = run.results.iter().map(|r| (**r).clone()).collect();
    ResultsReport::new(Vec::new(), &results)
}

async fn two() -> ResultsReport {
    report_of(
        &[("sum", "add", r#"{"a": 1, "b": 2}"#), ("", "fail", "")],
        "",
        RunOptions::new(),
    )
    .await
}

#[tokio::test]
async fn the_json_row_names_the_call_and_keeps_status_null() {
    let json: Value = serde_json::from_str(&two().await.to_json()).expect("json");
    let sum = &json["results"][0];
    assert_eq!(
        (sum["name"].as_str(), sum["outcome"].as_str()),
        (Some("m"), Some("passed"))
    );
    assert!(sum["status"].is_null());
    assert!(sum["duration_ms"].is_u64(), "{sum}");
    assert_eq!(sum["mcp"]["durationMs"], sum["duration_ms"]);
    let want = json!({"call": 0, "title": "sum", "tool": "add", "isError": false, "durationMs": sum["duration_ms"].clone()});
    assert_eq!(sum["mcp"], want);
    let fail = &json["results"][1];
    assert_eq!(fail["outcome"], "failed");
    assert_eq!(
        (
            fail["mcp"]["call"].as_u64(),
            fail["mcp"]["isError"].as_bool()
        ),
        (Some(1), Some(true))
    );
}

#[tokio::test]
async fn a_call_with_no_result_has_null_is_error_and_duration() {
    let report = report_of(&[("x", "nope", "{}")], "", RunOptions::new()).await;
    let json: Value = serde_json::from_str(&report.to_json()).expect("json");
    let row = &json["results"][0];
    assert_eq!(
        row["mcp"],
        json!({"call": 0, "title": "x", "tool": "nope", "isError": null, "durationMs": null})
    );
    assert!(row["duration_ms"].is_null());
}

#[tokio::test]
async fn an_http_row_has_no_mcp_key() {
    let path = ItemPath::new("h.yml").expect("item path");
    let row = RequestResult::from_parts(path, "h", Outcome::Passed, None, vec![]);
    let json: Value =
        serde_json::from_str(&ResultsReport::new(Vec::new(), [&row]).to_json()).expect("json");
    assert!(json["results"][0].get("mcp").is_none());
}

#[tokio::test]
async fn the_text_and_html_name_the_call_after_the_item() {
    let report = two().await;
    let text = report.to_text();
    assert!(text.contains("m › sum (MCP add ok) - "), "{text}");
    assert!(text.contains("m › #1 (MCP fail isError) - "), "{text}");
    let html = report.to_html("now");
    assert!(
        html.contains("<span class=\"name\">m › sum</span>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"name\">m › #1</span>"),
        "{html}"
    );
}

#[tokio::test]
async fn junit_names_each_suite_after_its_call_and_fails_an_unchecked_is_error() {
    let xml = two().await.to_junit(TS, "h", false);
    assert!(
        xml.contains(r#"<testsuite name="m [#0 sum]" file="m.yml""#),
        "{xml}"
    );
    assert!(
        xml.contains(r#"<testsuite name="m [#1]" file="m.yml""#),
        "{xml}"
    );
    assert_eq!(
        xml.matches(r#"<testcase name="[mcp isError]" status="fail""#)
            .count(),
        1,
        "{xml}"
    );
    let repeated = report_of(
        &[("sum", "add", "{}")],
        "",
        RunOptions::new().iteration_count(2),
    )
    .await;
    let xml = repeated.to_junit(TS, "h", false);
    assert!(xml.contains(r#"name="m [#0 sum] (iteration 2)""#), "{xml}");
}

#[tokio::test]
async fn a_missing_tool_fails_a_junit_case_with_its_error() {
    let report = report_of(&[("x", "nope", "{}")], "", RunOptions::new()).await;
    let xml = report.to_junit(TS, "h", false);
    assert_eq!(
        xml.matches(r#"<testcase name="[mcp call]" status="fail""#)
            .count(),
        1,
        "{xml}"
    );
    assert!(xml.contains("offers no tool"), "{xml}");
    assert!(!xml.contains("[mcp isError]"), "{xml}");
    assert_eq!(report.exit_code(), 1);
}

#[tokio::test]
async fn an_is_error_a_check_decided_adds_no_case() {
    let top = "runtime:\n  assertions:\n    - expression: res.body.isError\n      operator: eq\n      value: \"true\"\n";
    let report = report_of(&[("oops", "fail", "")], top, RunOptions::new()).await;
    let xml = report.to_junit(TS, "h", false);
    assert!(!xml.contains("[mcp isError]"), "{xml}");
    assert_eq!(report.exit_code(), 0);
}

#[tokio::test]
async fn junit_lists_session_tests_first_and_last() {
    let top = "runtime:\n  scripts:\n    - type: mcp:before-connect\n      code: \"test('a', () => {})\"\n    - type: after-response\n      code: \"test('d', () => {})\"\n    - type: tests\n      code: \"test('c', () => {})\"\n    - type: mcp:after-close\n      code: \"test('e', () => {})\"\n";
    let on = RunOptions::new().scripts(ScriptOptions::new().enabled(true));
    let report = report_of(&[("sum", "add", r#"{"a": 1, "b": 2}"#)], top, on).await;
    let xml = report.to_junit(TS, "host", false);
    let at = |name: &str| {
        xml.find(&format!(r#"<testcase name="{name}""#))
            .unwrap_or_else(|| panic!("{name}: {xml}"))
    };
    assert!(
        at("a") < at("c") && at("c") < at("d") && at("d") < at("e"),
        "{xml}"
    );
}
