//! Contract checks in the run report: the JSON rows and counts, and the text lines.

use crate::contract_support::{ROOT, contract_in, sent};
use apinata_core::contract::{ContractVerdict, WrittenPathFit};
use apinata_core::{ItemPath, Outcome, RequestResult, Response, ResultsReport};
use serde_json::{Value, json};

const TYPE_AT: &str = "/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type";
const NO_MATCH: &str = "no operation in the description matches this request";
const BROKEN: &str = r#"{"items":[{"id":1},{"id":2},{"id":"x"}]}"#;

/// `/pets` answers a page of items and requires `X-Rate`; `/keyed` answers a map of integers;
/// `/closed` answers an object that allows no member.
fn spec() -> Value {
    json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"}, "paths": {
        "/pets": {"get": {"responses": {"200": {"description": "ok",
            "headers": {"X-Rate": {"required": true, "schema": {"type": "integer"}}},
            "content": {"application/json": {"schema": {"type": "object", "required": ["items"],
                "properties": {"items": {"type": "array", "items": {"type": "object",
                    "required": ["id"], "properties": {"id": {"type": "integer"}}}}}}}}}}}},
        "/keyed": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "object",
                "additionalProperties": {"type": "integer"}}}}}}}},
        "/closed": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "object",
                "additionalProperties": false}}}}}}},
        "/pets/{id}": {"get": {"responses": {"200": {"description": "ok"}}}}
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
    let report = contract_in(ROOT, &spec()).check(
        &item,
        &url,
        &sent(&url),
        WrittenPathFit::Exact,
        "GET",
        &response,
    );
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
        json!({"operation": "GET /pets", "matched_by": "key", "checks": [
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
        json!({"operation": null, "matched_by": null, "checks": [{"kind": "operation", "verdict": "skipped",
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

const TS: &str = "2026-12-22T10:00:00.000";

#[test]
fn junit_has_one_testcase_per_check() {
    let broken = result("pets.yml", "/pets", 200, BROKEN);
    let xml = ResultsReport::new([], [&broken]).to_junit(TS, "h", false);
    let suite = format!(
        r#"  <testsuite name="pets" file="pets.yml" errors="0" failures="1" skipped="0" tests="4" timestamp="{TS}" hostname="h" time="0.000">"#
    );
    assert!(xml.contains(&suite), "{xml}");
    for label in ["status", "content type", "required headers"] {
        let case = format!(
            r#"    <testcase name="contract {label}" status="pass" classname="pets" time="0.000"/>"#
        );
        assert!(xml.contains(&case), "{label}: {xml}");
    }
    let failed = format!(
        "    <testcase name=\"contract body\" status=\"fail\" classname=\"pets\" time=\"0.000\">\n      <failure type=\"failure\" message=\"/items/2/id: expected integer, found string ({TYPE_AT})\"/>\n    </testcase>\n"
    );
    assert!(xml.contains(&failed), "{xml}");
}

#[test]
fn junit_joins_a_checks_failures_in_one_message() {
    let two = result(
        "pets.yml",
        "/pets",
        200,
        r#"{"items":[{"id":"x"},{"id":"y"}]}"#,
    );
    let xml = ResultsReport::new([], [&two]).to_junit(TS, "h", false);
    let message = format!(
        "message=\"/items/0/id: expected integer, found string ({TYPE_AT})&#xA;/items/1/id: expected integer, found string ({TYPE_AT})\""
    );
    assert!(xml.contains(&message), "{xml}");
    assert_eq!(xml.matches("<failure ").count(), 1, "{xml}");
}

#[test]
fn junit_marks_a_skipped_check_with_its_reason() {
    let lost = result("lost.yml", "/nowhere", 200, "{}");
    let xml = ResultsReport::new([], [&lost]).to_junit(TS, "h", false);
    let case = format!(
        "    <testcase name=\"contract operation\" status=\"skipped\" classname=\"lost\" time=\"0.000\">\n      <skipped message=\"{NO_MATCH}\"/>\n    </testcase>\n"
    );
    assert!(xml.contains(&case), "{xml}");
    assert!(
        xml.contains(r#"failures="0" skipped="1" tests="1""#),
        "{xml}"
    );
}

#[test]
fn html_has_a_contract_section_under_the_request() {
    let broken = result("pets.yml", "/pets", 200, BROKEN);
    let lost = result("lost.yml", "/nowhere", 200, "{}");
    let html = ResultsReport::new([], [&broken, &lost]).to_html("now");
    let section = format!(
        "<h3>Contract</h3>\n<p class=\"muted\">GET /pets</p>\n<table>\n<tr><th>Check</th><th>Verdict</th><th>Detail</th></tr>\n<tr><td>status</td><td class=\"pass\">pass</td><td></td></tr>\n<tr><td>content type</td><td class=\"pass\">pass</td><td></td></tr>\n<tr><td>required headers</td><td class=\"pass\">pass</td><td></td></tr>\n<tr><td>body</td><td class=\"fail\">fail</td><td>/items/2/id: expected integer, found string ({TYPE_AT})</td></tr>\n</table>\n"
    );
    assert!(html.contains(&section), "{html}");
    let skipped = format!(
        "<h3>Contract</h3>\n<table>\n<tr><th>Check</th><th>Verdict</th><th>Detail</th></tr>\n<tr><td>operation</td><td class=\"skipped\">skipped</td><td>{NO_MATCH}</td></tr>\n</table>\n"
    );
    assert!(html.contains(&skipped), "{html}");
    assert!(
        html.contains("<span>Contract: 3 passed, 1 failed, 1 skipped</span>"),
        "{html}"
    );
}

#[test]
fn html_joins_failures_with_a_line_break_and_escapes_body_keys() {
    let keyed = result("keyed.yml", "/keyed", 200, r#"{"<b>x":"s","y":"t"}"#);
    let html = ResultsReport::new([], [&keyed]).to_html("now");
    let at = "/paths/~1keyed/get/responses/200/content/application~1json/schema/additionalProperties/type";
    let cell = format!(
        "<td>/&lt;b&gt;x: expected integer, found string ({at})<br>/y: expected integer, found string ({at})</td>"
    );
    assert!(html.contains(&cell), "{html}");
    assert!(!html.contains("<b>x"), "{html}");
}

#[test]
fn html_without_contract_checks_has_no_contract_section() {
    let html = ResultsReport::new([], [&unchecked("plain.yml")]).to_html("now");
    assert!(
        !html.contains("<h3>Contract</h3>") && !html.contains("Contract:"),
        "{html}"
    );
}

#[test]
fn failures_keep_the_order_of_the_bodys_members() {
    let closed = result("closed.yml", "/closed", 200, r#"{"y":"s","a":"t","m":"u"}"#);
    let json = parsed(&ResultsReport::new([], [&closed]));
    let checks = json["results"][0]["contract"]["checks"]
        .as_array()
        .expect("the checks");
    let paths: Vec<&str> = (checks.iter())
        .filter(|c| c["kind"] == "body")
        .flat_map(|c| c["failures"].as_array().into_iter().flatten())
        .filter_map(|f| f["instance_path"].as_str())
        .collect();
    assert_eq!(paths, ["/y", "/a", "/m"], "{json}");
}

#[test]
fn junit_escapes_markup_in_a_body_key() {
    let keyed = result("keyed.yml", "/keyed", 200, r#"{"<b>&\"x":"s"}"#);
    let xml = ResultsReport::new([], [&keyed]).to_junit(TS, "h", false);
    assert!(
        xml.contains(r#"message="/&lt;b>&amp;&quot;x: expected integer, found string ("#),
        "{xml}"
    );
    assert!(!xml.contains("<b>"), "{xml}");
}

const BY_TEMPLATE: &str = "contract operation: GET /pets/{} (matched by path template)";

#[test]
fn a_path_template_match_is_named_in_every_report() {
    let one = result("one.yml", "/pets/42", 200, "{}");
    let report = ResultsReport::new([], [&one]);
    let json = parsed(&report);
    let contract = &json["results"][0]["contract"];
    assert_eq!(contract["operation"], "GET /pets/{}", "{json}");
    assert_eq!(contract["matched_by"], "path_template", "{json}");
    let text = report.to_text();
    assert!(
        text.contains(&format!(
            "one (200) - 0 ms\n   {BY_TEMPLATE}\n   ✓ contract status\n"
        )),
        "{text}"
    );
    let xml = report.to_junit(TS, "h", false);
    assert!(
        xml.contains(&format!("    <system-out>{BY_TEMPLATE}</system-out>\n")),
        "{xml}"
    );
    let html = report.to_html("now");
    assert!(
        html.contains("<p class=\"muted\">GET /pets/{} (matched by path template)</p>"),
        "{html}"
    );
}

#[test]
fn a_key_match_adds_no_line_to_the_text_junit_or_html_report() {
    let listed = result("pets.yml", "/pets", 200, r#"{"items":[]}"#);
    let report = ResultsReport::new([], [&listed]);
    for out in [
        report.to_text(),
        report.to_junit(TS, "h", false),
        report.to_html("now"),
    ] {
        assert!(!out.contains("matched by"), "{out}");
    }
}
