//! Contract checks in the run report: the JSON rows and counts, and the text lines.

use crate::contract_support::{ROOT, contract_in};
use apinata_core::contract::ContractVerdict;
use apinata_core::{ItemPath, Outcome, RequestResult, Response, ResultsReport};
use serde_json::{Value, json};

const TYPE_AT: &str = "/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type";
const NO_MATCH: &str = "no operation in the description matches this request";
const BROKEN: &str = r#"{"items":[{"id":1},{"id":2},{"id":"x"}]}"#;

/// `/pets` answers a page of items and requires `X-Rate`; `/keyed` answers a map of integers.
fn spec() -> Value {
    json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"}, "paths": {
        "/pets": {"get": {"responses": {"200": {"description": "ok",
            "headers": {"X-Rate": {"required": true, "schema": {"type": "integer"}}},
            "content": {"application/json": {"schema": {"type": "object", "required": ["items"],
                "properties": {"items": {"type": "array", "items": {"type": "object",
                    "required": ["id"], "properties": {"id": {"type": "integer"}}}}}}}}}}}},
        "/keyed": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "object",
                "additionalProperties": {"type": "integer"}}}}}}}}
    }})
}

/// The result of the request file `file`, a GET to `{{base}}<route>` answered with `status`
/// and the JSON `body`, checked against `spec`.
fn result(file: &str, route: &str, status: u16, body: &str) -> RequestResult {
    let item = ItemPath::new(file).expect("item path");
    let response = Response::new(status)
        .with_header("Content-Type", "application/json")
        .with_header("X-Rate", "5")
        .with_text_body(body);
    let url = format!("{{{{base}}}}{route}");
    let report = contract_in(ROOT, &spec()).check(&item, &url, "GET", &response);
    let failed = report
        .checks
        .iter()
        .any(|c| c.verdict == ContractVerdict::Fail);
    let outcome = if failed {
        Outcome::Failed
    } else {
        Outcome::Passed
    };
    let name = file.trim_end_matches(".yml");
    let mut result = RequestResult::from_parts(item, name, outcome, Some(response), Vec::new());
    result.contract = Some(report);
    result
}

/// A request that was sent but not checked.
fn unchecked(file: &str) -> RequestResult {
    let item = ItemPath::new(file).expect("item path");
    RequestResult::from_parts(
        item,
        "plain",
        Outcome::Passed,
        Some(Response::new(200)),
        Vec::new(),
    )
}

fn parsed(report: &ResultsReport) -> Value {
    serde_json::from_str(&report.to_json()).expect("json")
}

fn pass(kind: &str) -> Value {
    json!({"kind": kind, "verdict": "pass", "reason": null, "schema_path": null, "failures": []})
}

#[test]
fn the_json_row_lists_each_check_and_its_failures() {
    let broken = result("pets.yml", "/pets", 200, BROKEN);
    let json = parsed(&ResultsReport::new([], [&broken]));
    assert_eq!(
        json["results"][0]["contract"],
        json!({"operation": "GET /pets", "checks": [
            pass("status"), pass("content_type"), pass("headers"),
            {"kind": "body", "verdict": "fail", "reason": null, "schema_path": null, "failures": [
                {"instance_path": "/items/2/id", "schema_path": TYPE_AT,
                 "reason": "expected integer, found string"}]}
        ]}),
        "{json}"
    );
    assert_eq!(json["results"][0]["outcome"], "failed");
}

#[test]
fn a_skipped_check_carries_its_reason_and_an_unchecked_row_is_null() {
    let lost = result("lost.yml", "/nowhere", 200, "{}");
    let plain = unchecked("plain.yml");
    let json = parsed(&ResultsReport::new([], [&lost, &plain]));
    assert_eq!(
        json["results"][0]["contract"],
        json!({"operation": null, "checks": [{"kind": "operation", "verdict": "skipped",
            "reason": NO_MATCH, "schema_path": null, "failures": []}]}),
        "{json}"
    );
    assert_eq!(
        json["results"][1].get("contract"),
        Some(&Value::Null),
        "{json}"
    );
}

#[test]
fn an_undeclared_status_is_one_failed_check() {
    let wrong = result("pets.yml", "/pets", 500, "{}");
    let json = parsed(&ResultsReport::new([], [&wrong]));
    assert_eq!(
        json["results"][0]["contract"]["checks"],
        json!([{"kind": "status", "verdict": "fail", "reason": null, "schema_path": null,
            "failures": [{"instance_path": "", "schema_path": "/paths/~1pets/get/responses",
                "reason": "status is not declared for this operation"}]}]),
        "{json}"
    );
}

#[test]
fn the_summary_counts_checks_and_a_failed_check_exits_1() {
    let broken = result("pets.yml", "/pets", 200, BROKEN);
    let lost = result("lost.yml", "/nowhere", 200, "{}");
    let report = ResultsReport::new([], [&broken, &lost]);
    let json = parsed(&report);
    assert_eq!(json["summary"]["contract_passed"], 3, "{json}");
    assert_eq!(json["summary"]["contract_failed"], 1);
    assert_eq!(json["summary"]["contract_skipped"], 1);
    assert_eq!(report.exit_code(), 1);
    let none = parsed(&ResultsReport::new([], [&unchecked("plain.yml")]));
    assert_eq!(none["summary"]["contract_passed"], 0, "{none}");
    assert_eq!(none["summary"]["contract_skipped"], 0);
}

#[test]
fn the_text_report_lists_every_check_under_its_request() {
    let broken = result("pets.yml", "/pets", 200, BROKEN);
    let lost = result("lost.yml", "/nowhere", 200, "{}");
    let text = ResultsReport::new([], [&broken, &lost]).to_text();
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("contract") || l.starts_with("Contract:"))
        .collect();
    let body =
        format!("   ✕ contract body: /items/2/id: expected integer, found string ({TYPE_AT})");
    let skipped = format!("   - contract operation (skipped: {NO_MATCH})");
    assert_eq!(
        lines,
        [
            "   ✓ contract status",
            "   ✓ contract content type",
            "   ✓ contract required headers",
            body.as_str(),
            skipped.as_str(),
            "Contract: 3 passed, 1 failed, 1 skipped",
        ],
        "{text}"
    );
    assert!(
        text.contains("pets (200) - 0 ms\n   ✓ contract status\n"),
        "{text}"
    );
}

#[test]
fn a_failure_without_an_instance_path_reads_reason_then_schema() {
    let wrong = result("pets.yml", "/pets", 500, "{}");
    let text = ResultsReport::new([], [&wrong]).to_text();
    assert!(
        text.contains(
            "   ✕ contract status: status is not declared for this operation (/paths/~1pets/get/responses)\n"
        ),
        "{text}"
    );
}

#[test]
fn a_report_without_contract_checks_has_no_contract_line() {
    let text = ResultsReport::new([], [&unchecked("plain.yml")]).to_text();
    assert!(
        !text.contains("Contract:") && !text.contains("contract"),
        "{text}"
    );
}
