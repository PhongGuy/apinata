//! Checking a response against its matched operation.

use crate::contract_support::{ROOT, check, contract_in, json, petstore, skip_reason, verdicts};
use apinata_core::Response;
use apinata_core::contract::ContractCheckKind::{Body, ContentType, Headers, Operation, Status};
use apinata_core::contract::{Contract, ContractReport, MatchedBy};

const PAGE: &str = r#"{"items": [{"id": 1, "name": "a", "tag": null}]}"#;

fn store() -> Contract {
    contract_in(ROOT, &petstore())
}

fn list(response: &Response) -> ContractReport {
    check(
        &store(),
        "pets/list.yml",
        "GET",
        "{{baseUrl}}/pets",
        response,
    )
}

fn one(response: &Response) -> ContractReport {
    check(
        &store(),
        "pets/one.yml",
        "GET",
        "{{baseUrl}}/pets/:id",
        response,
    )
}

#[test]
fn a_matching_response_passes_every_check() {
    let report = list(&json(200, PAGE).with_header("X-Rate", "10"));
    assert_eq!(report.operation.as_deref(), Some("GET /pets"));
    assert_eq!(
        verdicts(&report),
        [
            (Status, "pass"),
            (ContentType, "pass"),
            (Headers, "pass"),
            (Body, "pass")
        ]
    );
}

#[test]
fn a_schema_break_names_the_body_and_the_description_places() {
    let body =
        r#"{"items": [{"id": 1, "name": "a"}, {"id": 2, "name": "b"}, {"id": "x", "name": "c"}]}"#;
    let report = list(&json(200, body).with_header("X-Rate", "10"));
    assert_eq!(verdicts(&report)[3], (Body, "fail"));
    let failures = &report.checks[3].failures;
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].instance_path, "/items/2/id");
    assert_eq!(
        failures[0].schema_path,
        "/components/schemas/Pet/properties/id/type"
    );
    assert_eq!(failures[0].reason, "expected integer, found string");
}

#[test]
fn an_undeclared_status_fails_and_nothing_else_is_reported() {
    let report = one(&json(500, "{}"));
    assert_eq!(report.operation.as_deref(), Some("GET /pets/{}"));
    assert_eq!(verdicts(&report), [(Status, "fail")]);
    let failure = &report.checks[0].failures[0];
    assert_eq!(failure.instance_path, "");
    assert_eq!(failure.schema_path, "/paths/~1pets~1{id}/get/responses");
    assert_eq!(failure.reason, "status is not declared for this operation");
}

#[test]
fn exact_codes_then_ranges_in_any_case_then_default() {
    let exact = list(&json(404, "{}"));
    assert_eq!(
        verdicts(&exact),
        [(Status, "pass"), (ContentType, "skipped")]
    );
    assert_eq!(
        skip_reason(&exact, ContentType),
        "the description declares no body for this response"
    );
    let problem = Response::new(409)
        .with_header("Content-Type", "application/problem+json")
        .with_text_body(r#"{"title": "clash"}"#);
    assert_eq!(
        verdicts(&list(&problem)),
        [(Status, "pass"), (ContentType, "pass"), (Body, "pass")]
    );
    assert_eq!(
        verdicts(&list(&json(503, "{}"))),
        [(Status, "pass"), (ContentType, "pass"), (Body, "pass")]
    );
    let other = Response::new(302)
        .with_header("Content-Type", "text/plain")
        .with_text_body("moved");
    let report = list(&other);
    assert_eq!(
        verdicts(&report),
        [(Status, "pass"), (ContentType, "pass"), (Body, "skipped")]
    );
    assert_eq!(skip_reason(&report, Body), "only JSON bodies are checked");
}

#[test]
fn the_content_type_matches_exactly_then_by_wildcard() {
    let charset = Response::new(200)
        .with_header("Content-Type", "Application/JSON; charset=utf-8")
        .with_header("X-Rate", "1")
        .with_text_body(PAGE);
    assert_eq!(
        verdicts(&list(&charset)),
        [
            (Status, "pass"),
            (ContentType, "pass"),
            (Headers, "pass"),
            (Body, "pass")
        ]
    );
    let png = Response::new(200)
        .with_header("Content-Type", "image/png")
        .with_text_body("png");
    let report = check(&store(), "files/get.yml", "GET", "{{baseUrl}}/files", &png);
    assert_eq!(
        verdicts(&report),
        [(Status, "pass"), (ContentType, "pass"), (Body, "skipped")]
    );
    let html = Response::new(200)
        .with_header("Content-Type", "text/html")
        .with_header("X-Rate", "1")
        .with_text_body("<p>");
    let report = list(&html);
    assert_eq!(
        verdicts(&report),
        [(Status, "pass"), (ContentType, "fail"), (Headers, "pass")]
    );
    let failure = &report.checks[1].failures[0];
    assert_eq!(
        failure.schema_path,
        "/paths/~1pets/get/responses/200/content"
    );
    assert_eq!(
        failure.reason,
        "content type is not declared for this response"
    );
}

#[test]
fn a_body_without_a_content_type_fails_and_the_content_type_header_entry_is_ignored() {
    let bare = Response::new(200)
        .with_header("X-Rate", "1")
        .with_text_body(PAGE);
    let report = list(&bare);
    assert_eq!(
        verdicts(&report),
        [(Status, "pass"), (ContentType, "fail"), (Headers, "pass")]
    );
    assert_eq!(
        report.checks[1].failures[0].reason,
        "the response has no Content-Type"
    );
}

#[test]
fn a_missing_required_header_fails_by_its_declaration() {
    let report = list(&json(200, PAGE));
    assert_eq!(
        verdicts(&report),
        [
            (Status, "pass"),
            (ContentType, "pass"),
            (Headers, "fail"),
            (Body, "pass")
        ]
    );
    let failure = &report.checks[2].failures[0];
    assert_eq!(failure.instance_path, "");
    assert_eq!(
        failure.schema_path,
        "/paths/~1pets/get/responses/200/headers/X-Rate/required"
    );
    assert_eq!(failure.reason, "required header is missing");
    let lower = list(&json(200, PAGE).with_header("x-rate", "1"));
    assert_eq!(verdicts(&lower)[2], (Headers, "pass"));
}

#[test]
fn responses_without_a_body_check_only_the_status() {
    assert_eq!(verdicts(&one(&Response::new(204))), [(Status, "pass")]);
    let head = Response::new(200).with_header("Content-Type", "application/json");
    let report = check(
        &store(),
        "pets/head.yml",
        "HEAD",
        "{{baseUrl}}/pets/:id",
        &head,
    );
    assert_eq!(verdicts(&report), [(Status, "pass")]);
}

#[test]
fn a_response_ref_is_followed_to_its_schema() {
    let report = one(&json(200, r#"{"id": "x", "name": "a"}"#));
    assert_eq!(
        verdicts(&report),
        [(Status, "pass"), (ContentType, "pass"), (Body, "fail")]
    );
    assert_eq!(
        report.checks[2].failures[0].schema_path,
        "/components/schemas/Pet/properties/id/type"
    );
}

#[test]
fn a_body_that_is_not_json_fails_and_one_too_deep_is_skipped() {
    let report = list(&json(200, "not json").with_header("X-Rate", "1"));
    assert_eq!(verdicts(&report)[3], (Body, "fail"));
    let failure = &report.checks[3].failures[0];
    assert_eq!(
        (failure.instance_path.as_str(), failure.reason.as_str()),
        ("", "the body is not JSON")
    );
    assert_eq!(
        failure.schema_path,
        "/paths/~1pets/get/responses/200/content/application~1json/schema"
    );
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    let report = list(&json(200, &deep).with_header("X-Rate", "1"));
    assert_eq!(
        skip_reason(&report, Body),
        "the body nests deeper than the JSON reader allows"
    );
}

#[test]
fn a_cut_or_dropped_body_is_skipped() {
    let cut = json(200, PAGE)
        .with_header("X-Rate", "1")
        .with_truncated(10);
    assert_eq!(skip_reason(&list(&cut), Body), "the body was cut short");
    let dropped = Response::new(200)
        .with_header("Content-Type", "application/json")
        .with_header("X-Rate", "1")
        .with_size(500);
    assert_eq!(skip_reason(&list(&dropped), Body), "the body was not kept");
}

#[test]
fn an_empty_body_without_a_content_type_skips_the_content_type() {
    let report = list(&Response::new(200).with_header("X-Rate", "1"));
    assert_eq!(
        verdicts(&report),
        [
            (Status, "pass"),
            (ContentType, "skipped"),
            (Headers, "pass")
        ]
    );
    assert_eq!(
        skip_reason(&report, ContentType),
        "the response has no body"
    );
}

#[test]
fn informational_and_not_modified_responses_check_only_the_status() {
    assert_eq!(verdicts(&list(&Response::new(103))), [(Status, "pass")]);
    assert_eq!(verdicts(&list(&Response::new(304))), [(Status, "pass")]);
}

#[test]
fn any_media_type_matches_last_and_is_not_read_as_json() {
    let report = check(
        &store(),
        "any.yml",
        "GET",
        "{{baseUrl}}/any",
        &json(200, "{}"),
    );
    assert_eq!(
        verdicts(&report),
        [(Status, "pass"), (ContentType, "pass"), (Body, "skipped")]
    );
    assert_eq!(skip_reason(&report, Body), "only JSON bodies are checked");
}

#[test]
fn a_cut_response_or_header_ref_is_skipped_never_passed() {
    let report = one(&json(418, "{}"));
    assert_eq!(
        verdicts(&report),
        [(Status, "pass"), (ContentType, "skipped")]
    );
    assert_eq!(
        skip_reason(&report, ContentType),
        "a `$ref` points at nothing"
    );
    let report = check(
        &store(),
        "traced.yml",
        "GET",
        "{{baseUrl}}/traced",
        &Response::new(200).with_header("X-Trace", "t"),
    );
    assert_eq!(
        verdicts(&report),
        [
            (Status, "pass"),
            (ContentType, "skipped"),
            (Headers, "skipped")
        ]
    );
    assert_eq!(skip_reason(&report, Headers), "a `$ref` points at nothing");
}

#[test]
fn an_unmatched_request_gets_only_a_skipped_operation_check() {
    let report = check(
        &store(),
        "x.yml",
        "GET",
        "{{baseUrl}}/owners/42",
        &json(200, "{}"),
    );
    assert_eq!(report.operation, None);
    assert_eq!(report.matched_by, None);
    assert_eq!(verdicts(&report), [(Operation, "skipped")]);
    assert_eq!(
        skip_reason(&report, Operation),
        "no operation in the description matches this request"
    );
    let swagger = contract_in(
        ROOT,
        &serde_json::json!({"swagger": "2.0", "info": {"title": "p", "version": "1"}, "paths": {"/pets": {"get": {"responses": {"200": {"description": "ok"}}}}}}),
    );
    let report = check(
        &swagger,
        "pets/list.yml",
        "GET",
        "{{baseUrl}}/pets",
        &json(200, "{}"),
    );
    assert_eq!(
        skip_reason(&report, Operation),
        "Swagger 2 descriptions are not checked"
    );
}

const WITH_BASELINE: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    openapi:\n      ops:\n        \"GET /pets/{}\":\n          file: pets/renamed.yml\n      folders:\n        other:\n          ops: {}\n";

#[test]
fn the_baseline_file_wins_over_an_edited_url() {
    let c = contract_in(WITH_BASELINE, &petstore());
    let report = check(
        &c,
        "pets/renamed.yml",
        "GET",
        "{{baseUrl}}/edited/path",
        &Response::new(204),
    );
    assert_eq!(report.operation.as_deref(), Some("GET /pets/{}"));
    assert_eq!(report.matched_by, Some(MatchedBy::Recorded));
}

#[test]
fn a_request_in_a_folder_from_another_description_is_skipped() {
    let c = contract_in(WITH_BASELINE, &petstore());
    let report = check(
        &c,
        "other/list.yml",
        "GET",
        "{{baseUrl}}/pets",
        &json(200, PAGE),
    );
    assert_eq!(verdicts(&report), [(Operation, "skipped")]);
    assert_eq!(
        skip_reason(&report, Operation),
        "imported from another description"
    );
}

#[test]
fn a_referenced_required_header_fails_at_its_target() {
    let doc = serde_json::json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"},
        "paths": {"/r": {"get": {"responses": {
            "200": {"description": "ok", "headers": {"X-Id": {"$ref": "#/components/headers/Id"}}},
            "204": {"$ref": "#/components/responses/Nope"}
        }}}},
        "components": {"headers": {"Id": {"required": true, "schema": {"type": "string"}}}}});
    let c = contract_in(ROOT, &doc);
    let report = check(&c, "r.yml", "GET", "{{baseUrl}}/r", &Response::new(200));
    assert_eq!(verdicts(&report)[2], (Headers, "fail"));
    let failure = &report.checks[2].failures[0];
    assert_eq!(failure.schema_path, "/components/headers/Id/required");
    assert_eq!(failure.reason, "required header is missing");
    let report = check(&c, "r.yml", "GET", "{{baseUrl}}/r", &Response::new(204));
    assert_eq!(verdicts(&report), [(Status, "pass"), (Headers, "skipped")]);
    assert_eq!(skip_reason(&report, Headers), "a `$ref` points at nothing");
}

#[test]
fn an_operation_without_responses_skips_the_status_never_fails_it() {
    for responses in [None, Some(serde_json::json!("none"))] {
        let mut op = serde_json::json!({});
        if let Some(r) = responses {
            op["responses"] = r;
        }
        let doc = serde_json::json!({"openapi": "3.1.0", "info": {"title": "p", "version": "1"},
            "paths": {"/r": {"get": op}}});
        let report = check(
            &contract_in(ROOT, &doc),
            "r.yml",
            "GET",
            "{{baseUrl}}/r",
            &json(200, "{}"),
        );
        assert_eq!(verdicts(&report), [(Status, "skipped")]);
        assert_eq!(
            skip_reason(&report, Status),
            "the description declares no responses for this operation"
        );
    }
}
