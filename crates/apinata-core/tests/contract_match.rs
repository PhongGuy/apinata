//! Which operation a request is checked against when its URL holds a written address or real
//! path values: the written URL sets the shape and the sent URL supplies the values.

use crate::contract_support::{ROOT, check, check_sent, contract_in, skip_reason};
use apinata_core::Response;
use apinata_core::contract::{ContractCheckKind, ContractReport, MatchedBy};
use serde_json::{Map, Value, json};

const NO_MATCH: &str = "no operation in the description matches this request";
const AMBIGUOUS: &str = "more than one operation in the description matches this request";
const NO_FIT: &str = "the sent URL does not fit the written one";

/// A 3.0 description with a GET on each of `paths` and the given server URLs.
fn spec(servers: &[&str], paths: &[&str]) -> Value {
    let get = json!({"get": {"responses": {"200": {"description": "ok"}}}});
    let paths: Map<String, Value> = (paths.iter())
        .map(|p| ((*p).to_owned(), get.clone()))
        .collect();
    let servers: Vec<Value> = servers.iter().map(|url| json!({"url": url})).collect();
    json!({"openapi": "3.0.3", "info": {"title": "t", "version": "1"},
        "servers": servers, "paths": paths})
}

/// The report of a GET written as `url` that went out as `sent`, against `paths`.
fn got(paths: &[&str], url: &str, sent: &str) -> ContractReport {
    let contract = contract_in(ROOT, &spec(&[], paths));
    check_sent(&contract, "r.yml", "GET", url, sent, &Response::new(200))
}

/// The matched operation and rule.
fn matched(report: &ContractReport) -> (&str, MatchedBy) {
    let operation = report.operation.as_deref().unwrap_or_else(|| {
        panic!(
            "skipped: {}",
            skip_reason(report, ContractCheckKind::Operation)
        )
    });
    (operation, report.matched_by.expect("a rule"))
}

/// Why no operation was checked.
fn skipped(report: &ContractReport) -> String {
    assert_eq!(report.operation, None);
    assert_eq!(report.matched_by, None);
    skip_reason(report, ContractCheckKind::Operation)
}

#[test]
fn a_real_value_in_the_path_matches_the_template() {
    let report = got(
        &["/pets/{id}"],
        "{{baseUrl}}/pets/42",
        "http://h.test/pets/42",
    );
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
    // The variable may hold a path of its own, which no server lists.
    let report = got(
        &["/pets/{id}"],
        "{{baseUrl}}/pets/42",
        "http://h.test/petstore-api/v3/pets/42",
    );
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
}

#[test]
fn a_written_address_is_dropped_with_its_query_and_fragment() {
    let report = got(
        &["/pets"],
        "https://api.example.com/pets?x=1#f",
        "https://api.example.com/pets?x=1#f",
    );
    assert_eq!(matched(&report), ("GET /pets", MatchedBy::PathTemplate));
    let report = got(
        &["/pets"],
        "https://api.example.com:8443/pets",
        "https://api.example.com:8443/pets",
    );
    assert_eq!(matched(&report), ("GET /pets", MatchedBy::PathTemplate));
}

#[test]
fn variables_standing_for_the_address_are_dropped() {
    let report = got(
        &["/pets"],
        "{{scheme}}://{{host}}/pets/",
        "https://h.test/pets/",
    );
    assert_eq!(matched(&report), ("GET /pets", MatchedBy::PathTemplate));
}

#[test]
fn a_written_literal_path_matches_by_key_before_any_template() {
    let paths = ["/pets/mine", "/pets/{id}"];
    let report = got(&paths, "{{b}}/pets/mine", "http://h.test/pets/mine");
    assert_eq!(matched(&report), ("GET /pets/mine", MatchedBy::Key));
}

#[test]
fn a_variable_holding_a_literal_segment_matches_the_literal_path() {
    let paths = ["/pets/mine", "/pets/{id}"];
    let report = got(&paths, "{{b}}/pets/{{p}}", "http://h.test/pets/mine");
    assert_eq!(
        matched(&report),
        ("GET /pets/mine", MatchedBy::PathTemplate)
    );
    let report = got(&paths, "{{b}}/pets/{{p}}", "http://h.test/pets/7");
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
}

#[test]
fn a_written_parameter_matches_only_a_parameter_whatever_its_value() {
    let paths = ["/pets/mine", "/pets/{id}"];
    let report = got(&paths, "{{b}}/pets/:id", "http://h.test/pets/mine");
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::Key));
    // With a written address the key rule finds nothing, and the template rule agrees.
    let report = got(&paths, "http://h.test/pets/:id", "http://h.test/pets/mine");
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
    let report = got(
        &["/pets/mine"],
        "http://h.test/pets/:id",
        "http://h.test/pets/mine",
    );
    assert_eq!(skipped(&report), NO_MATCH);
}

#[test]
fn templates_with_as_many_literal_segments_are_ambiguous() {
    let paths = ["/a/{x}/b", "/a/c/{y}"];
    let report = got(&paths, "{{b}}/a/c/b", "http://h.test/a/c/b");
    assert_eq!(skipped(&report), AMBIGUOUS);
    // More literal segments win outright.
    let report = got(
        &["/a/{x}/b", "/a/c/b", "/{w}/c/{y}"],
        "{{b}}/a/c/{{z}}",
        "http://h.test/a/c/b",
    );
    assert_eq!(matched(&report), ("GET /a/c/b", MatchedBy::PathTemplate));
}

#[test]
fn a_tie_between_a_path_with_and_without_a_server_base_is_ambiguous() {
    let contract = contract_in(
        ROOT,
        &spec(&["https://api.test/v1"], &["/pets", "/{v}/pets"]),
    );
    let url = "https://api.test/v1/pets";
    let report = check_sent(&contract, "r.yml", "GET", url, url, &Response::new(200));
    assert_eq!(skipped(&report), AMBIGUOUS);
    // Written after one variable, the same path is the key of `/pets` behind the base path.
    let report = check(
        &contract,
        "r.yml",
        "GET",
        "{{h}}/v1/pets",
        &Response::new(200),
    );
    assert_eq!(matched(&report), ("GET /pets", MatchedBy::Key));
}

#[test]
fn a_server_base_path_is_removed_before_the_template_is_compared() {
    let contract = contract_in(ROOT, &spec(&["https://api.test/v1"], &["/pets/{id}"]));
    for (url, sent) in [
        ("https://api.test/v1/pets/42", "https://api.test/v1/pets/42"),
        ("{{h}}/v1/pets/42", "http://127.0.0.1:9/v1/pets/42"),
        ("{{h}}/{{ver}}/pets/42", "http://127.0.0.1:9/v1/pets/42"),
        ("{{h}}/pets/42", "http://127.0.0.1:9/pets/42"),
    ] {
        let report = check_sent(&contract, "r.yml", "GET", url, sent, &Response::new(200));
        assert_eq!(
            matched(&report),
            ("GET /pets/{}", MatchedBy::PathTemplate),
            "{url}"
        );
    }
    // A written parameter is never part of a base path.
    let report = check_sent(
        &contract,
        "r.yml",
        "GET",
        "https://api.test/:ver/pets/42",
        "https://api.test/v1/pets/42",
        &Response::new(200),
    );
    assert_eq!(skipped(&report), NO_MATCH);
}

#[test]
fn a_variable_holding_a_slash_does_not_fit_where_that_can_be_seen() {
    // After a written address the path lengths must agree.
    let report = got(
        &["/pets/{id}", "/{x}"],
        "http://h.test/{{rest}}",
        "http://h.test/pets/42",
    );
    assert_eq!(skipped(&report), NO_FIT);
    // A literal segment before the variable is pushed out of place.
    let report = got(
        &["/pets/{id}", "/{a}/{b}"],
        "{{b}}/pets/{{rest}}",
        "http://h.test/pets/42/toys",
    );
    assert_eq!(skipped(&report), NO_FIT);
}

#[test]
fn after_a_leading_variable_a_slash_in_a_lone_variable_is_read_as_a_base_path() {
    // The extra segment cannot be told from a path inside the leading variable, so only the
    // last segment is compared: nothing fits a description without a one-segment path.
    let report = got(&["/pets/{id}"], "{{b}}/{{rest}}", "http://h.test/pets/42");
    assert_eq!(skipped(&report), NO_MATCH);
    // Known limit: with such a path described, it is the match, and the report says how.
    let report = got(
        &["/pets/{id}", "/{x}"],
        "{{b}}/{{rest}}",
        "http://h.test/pets/42",
    );
    assert_eq!(matched(&report), ("GET /{}", MatchedBy::PathTemplate));
}

#[test]
fn an_empty_value_does_not_fit() {
    // An empty variable leaves an empty segment, which must not pull a base path segment in.
    let report = got(
        &["/{tenant}/pets/{id}"],
        "{{b}}/{{tenant}}/pets/{{id}}",
        "http://h.test/api//pets/42",
    );
    assert_eq!(skipped(&report), NO_FIT);
    let report = got(
        &["/{a}/{b}/x"],
        "http://h.test/{{a}}/{{b}}/x",
        "http://h.test/p/q//x",
    );
    assert_eq!(skipped(&report), NO_FIT);
    // An empty last value leaves a trailing slash the written URL does not have.
    let report = got(&["/{x}/{y}"], "{{b}}/{{x}}/{{y}}", "http://h.test/api/v/");
    assert_eq!(skipped(&report), NO_FIT);
    let report = got(
        &["/pets/{id}"],
        "{{b}}/pets/{{id}}/",
        "http://h.test/pets/42",
    );
    assert_eq!(skipped(&report), NO_FIT);
}

#[test]
fn text_glued_to_the_leading_variable_is_part_of_the_address() {
    for url in [
        "{{host}}:8080/pets/42",
        "{{host}}:{{port}}/pets/42",
        "{{sub}}.example.com/pets/42",
        "{{base}}{{prefix}}/pets/42",
    ] {
        let report = got(&["/pets/{id}"], url, "http://h.test:8080/pets/42");
        assert_eq!(
            matched(&report),
            ("GET /pets/{}", MatchedBy::PathTemplate),
            "{url}"
        );
    }
}

#[test]
fn a_port_glued_to_the_leading_variable_is_never_read_as_a_path_parameter() {
    let sent = "http://h.test:8080/pets/7";
    let report = got(
        &["/{tenant}/pets/{id}", "/pets/{id}"],
        "{{host}}:8080/pets/:id",
        sent,
    );
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
    let report = got(&["/{tenant}/pets/{id}"], "{{host}}:8080/pets/:id", sent);
    assert_eq!(skipped(&report), NO_MATCH);
    // A named parameter in the same place is still one.
    let report = got(
        &["/{tenant}/pets", "/pets"],
        "{{base}}:tenant/pets",
        "http://h.test/acme/pets",
    );
    assert_eq!(matched(&report), ("GET /{}/pets", MatchedBy::Key));
}

#[test]
fn plain_text_glued_to_the_leading_variable_is_the_first_path_segment() {
    let paths = ["/pets/{id}", "/{x}"];
    let report = got(&paths, "{{baseUrl}}pets/42", "http://h.test/pets/42");
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
    // The variable did not end with a slash, so the text became part of the host.
    let report = got(&paths, "{{baseUrl}}pets/42", "http://h.testpets/42");
    assert_eq!(skipped(&report), NO_FIT);
}

#[test]
fn a_percent_encoded_server_base_path_is_removed() {
    let contract = contract_in(ROOT, &spec(&["https://api.test/my%20api"], &["/pets/{id}"]));
    let report = check_sent(
        &contract,
        "r.yml",
        "GET",
        "{{h}}/my%20api/pets/42",
        "http://h.test/my%20api/pets/42",
        &Response::new(200),
    );
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
}

#[test]
fn one_operation_reached_through_two_spellings_of_a_base_path_is_not_a_tie() {
    let servers = ["https://api.test/a%20b", "https://api.test/a b"];
    let contract = contract_in(ROOT, &spec(&servers, &["/pets/{id}"]));
    let report = check_sent(
        &contract,
        "r.yml",
        "GET",
        "{{h}}/a b/pets/42",
        "http://h.test/a%20b/pets/42",
        &Response::new(200),
    );
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
}

#[test]
fn a_percent_encoded_literal_of_the_description_is_compared_decoded() {
    let paths = ["/p/a%20b", "/p/{id}"];
    let report = got(&paths, "{{b}}/p/{{v}}", "http://h.test/p/a%20b");
    assert_eq!(matched(&report), ("GET /p/a%20b", MatchedBy::PathTemplate));
    // A value that only looks like it after one decoding is another value.
    let report = got(&paths, "{{b}}/p/{{v}}", "http://h.test/p/a%2520b");
    assert_eq!(matched(&report), ("GET /p/{}", MatchedBy::PathTemplate));
}

#[test]
fn a_sent_path_shorter_than_the_written_one_does_not_fit() {
    let report = got(&["/pets/{id}"], "{{b}}/pets/{{id}}", "http://h.test/pets");
    assert_eq!(skipped(&report), NO_FIT);
    let report = got(&["/pets/{id}"], "{{b}}/pets/{{id}}", "http://h.test");
    assert_eq!(skipped(&report), NO_FIT);
}

#[test]
fn a_dot_segment_in_the_written_url_does_not_fit() {
    for url in [
        "{{b}}/pets/../pets/42",
        "{{b}}/./pets/42",
        "{{b}}/pets/%2E%2e/42",
    ] {
        let report = got(
            &["/pets/{id}", "/{a}/{b}/{c}/{d}", "/{a}/{b}/{c}"],
            url,
            "http://h.test/pets/42",
        );
        assert_eq!(skipped(&report), NO_FIT, "{url}");
    }
}

#[test]
fn a_path_differing_in_case_matches_nothing() {
    let report = got(&["/Pets"], "{{b}}/pets", "http://h.test/pets");
    assert_eq!(skipped(&report), NO_MATCH);
    let report = got(&["/Pets/{id}"], "{{b}}/pets/42", "http://h.test/pets/42");
    assert_eq!(skipped(&report), NO_MATCH);
}

#[test]
fn a_percent_encoded_value_fills_a_parameter() {
    let report = got(&["/p/{id}"], "{{b}}/p/a%20b", "http://h.test/p/a%20b");
    assert_eq!(matched(&report), ("GET /p/{}", MatchedBy::PathTemplate));
    // The same segment written with a space goes out encoded.
    let report = got(&["/p/{id}"], "{{b}}/p/a b", "http://h.test/p/a%20b");
    assert_eq!(matched(&report), ("GET /p/{}", MatchedBy::PathTemplate));
    // A decoded value equals a literal segment of the description.
    let report = got(
        &["/p/a b", "/p/{id}"],
        "{{b}}/p/{{v}}",
        "http://h.test/p/a%20b",
    );
    assert_eq!(matched(&report), ("GET /p/a b", MatchedBy::PathTemplate));
}

#[test]
fn a_segment_mixing_text_and_a_parameter_matches_nothing() {
    let report = got(
        &["/files/{n}.json"],
        "{{b}}/files/x.json",
        "http://h.test/files/x.json",
    );
    assert_eq!(skipped(&report), NO_MATCH);
}

#[test]
fn a_sent_url_rewritten_away_from_the_written_one_does_not_fit() {
    let report = got(
        &["/pets/{id}", "/owners/{id}"],
        "{{b}}/pets/x",
        "http://h.test/owners/x",
    );
    assert_eq!(skipped(&report), NO_FIT);
}

#[test]
fn the_method_decides_with_the_path() {
    let contract = contract_in(ROOT, &spec(&[], &["/pets/{id}"]));
    let report = check(
        &contract,
        "r.yml",
        "POST",
        "{{b}}/pets/42",
        &Response::new(200),
    );
    assert_eq!(skipped(&report), NO_MATCH);
    let report = check(
        &contract,
        "r.yml",
        "get",
        "{{b}}/pets/42",
        &Response::new(200),
    );
    assert_eq!(matched(&report), ("GET /pets/{}", MatchedBy::PathTemplate));
}

#[test]
fn an_ambiguous_key_is_not_retried_as_a_template() {
    let report = got(&["/a/{x}", "/a/{y}"], "{{b}}/a/:z", "http://h.test/a/1");
    assert_eq!(skipped(&report), AMBIGUOUS);
}

#[test]
fn the_host_is_not_compared() {
    let contract = contract_in(ROOT, &spec(&["https://api.test"], &["/pets"]));
    let url = "http://127.0.0.1:8080/pets";
    let report = check_sent(&contract, "r.yml", "GET", url, url, &Response::new(200));
    assert_eq!(matched(&report), ("GET /pets", MatchedBy::PathTemplate));
}
