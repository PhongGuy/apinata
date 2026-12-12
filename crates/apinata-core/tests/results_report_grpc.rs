//! The gRPC row in each report format, from a real run against the echo server.

use crate::common::grpc_server::grpc_server;
use crate::grpc_run::{item, run_grpc, tree};
use crate::script_support::on;
use apinata_core::{CancelHandle, ExecOptions, RequestResult, ResultsReport, RunOptions};
use serde_json::Value;

async fn report() -> ResultsReport {
    let s = grpc_server().await;
    let dir = tree(&[
        (
            "ok.yml",
            item(
                "ok",
                1,
                &s.url(false),
                "/echo.Echo/Unary",
                &["{\"text\":\"hi\"}"],
                "",
            ),
        ),
        (
            "bad.yml",
            item(
                "bad",
                2,
                &s.url(false),
                "/echo.Echo/Unary",
                &["{\"text\":\"fail\"}"],
                "",
            ),
        ),
    ]);
    let run = run_grpc(
        dir.path(),
        RunOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let results: Vec<RequestResult> = run.results.iter().map(|r| (**r).clone()).collect();
    ResultsReport::new(Vec::new(), &results)
}

#[tokio::test]
async fn the_text_report_names_the_status_and_the_received_count() {
    let text = report().await.to_text();
    assert!(text.contains("ok (gRPC OK; 1 received) - "), "{text}");
    assert!(
        text.contains("bad (gRPC NOT_FOUND: no such thing; 0 received) - "),
        "{text}"
    );
}

#[tokio::test]
async fn the_json_report_adds_a_grpc_object_and_keeps_status_null() {
    let json: Value = serde_json::from_str(&report().await.to_json()).expect("json");
    let ok = &json["results"][0];
    assert_eq!(ok["outcome"], "passed");
    assert!(ok["status"].is_null());
    assert!(ok["duration_ms"].is_u64(), "{ok}");
    assert_eq!(
        ok["grpc"],
        serde_json::json!({"method": "/echo.Echo/Unary", "status": 0, "statusName": "OK", "sent": 1, "received": 1})
    );
    let bad = &json["results"][1];
    assert_eq!(bad["outcome"], "failed");
    assert_eq!(bad["grpc"]["statusName"], "NOT_FOUND");
    assert_eq!(bad["grpc"]["message"], "no such thing");
    assert_eq!(json["summary"]["failed"], 1);
}

#[tokio::test]
async fn an_http_row_has_no_grpc_key() {
    let path = apinata_core::ItemPath::new("h.yml").expect("item path");
    let row = RequestResult::from_parts(path, "h", apinata_core::Outcome::Passed, None, vec![]);
    let json: Value =
        serde_json::from_str(&ResultsReport::new(Vec::new(), [&row]).to_json()).expect("json");
    assert!(json["results"][0].get("grpc").is_none());
}

#[tokio::test]
async fn junit_has_a_grpc_status_case_that_fails_on_a_bad_status() {
    let xml = report()
        .await
        .to_junit("2026-12-08T10:00:00.000", "host", false);
    assert!(xml.contains(r#"<testcase name="[grpc status]""#), "{xml}");
    assert!(
        xml.contains(r#"<failure type="failure" message="gRPC status NOT_FOUND: no such thing"/>"#),
        "{xml}"
    );
    assert_eq!(xml.matches("[grpc status]").count(), 2, "{xml}");
}

#[tokio::test]
async fn junit_passes_the_status_case_when_an_assertion_expected_the_status() {
    let s = grpc_server().await;
    let top = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"5\"\n";
    let dir = tree(&[(
        "nf.yml",
        item(
            "nf",
            1,
            &s.url(false),
            "/echo.Echo/Unary",
            &["{\"text\":\"fail\"}"],
            top,
        ),
    )]);
    let run = run_grpc(
        dir.path(),
        RunOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let results: Vec<RequestResult> = run.results.iter().map(|r| (**r).clone()).collect();
    let xml =
        ResultsReport::new(Vec::new(), &results).to_junit("2026-12-12T10:00:00.000", "host", false);
    assert!(
        xml.contains(r#"<testcase name="[grpc status]" status="pass""#),
        "{xml}"
    );
    assert!(!xml.contains("<failure"), "{xml}");
    assert!(
        xml.contains("<system-out>gRPC status NOT_FOUND: no such thing</system-out>"),
        "{xml}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn junit_lists_hook_entries_in_run_order() {
    let s = grpc_server().await;
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"test('c', () => {})\"\n    - type: grpc:after-call-end\n      code: \"test('b', () => {})\"\n    - type: grpc:before-call-start\n      code: \"test('a', () => {})\"\n";
    let dir = tree(&[(
        "o.yml",
        item(
            "o",
            1,
            &s.url(false),
            "/echo.Echo/Unary",
            &["{\"text\":\"hi\"}"],
            top,
        ),
    )]);
    let run = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    let results: Vec<RequestResult> = run.results.iter().map(|r| (**r).clone()).collect();
    let xml =
        ResultsReport::new(Vec::new(), &results).to_junit("2026-12-12T10:00:00.000", "host", false);
    let at = |name: &str| {
        xml.find(&format!(r#"<testcase name="{name}""#))
            .unwrap_or_else(|| panic!("{name}: {xml}"))
    };
    assert!(
        at("a") < at("b") && at("b") < at("c") && at("c") < at("[grpc status]"),
        "{xml}"
    );
}
