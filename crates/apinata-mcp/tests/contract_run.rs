//! `run_folder` with contract checks: every request is checked, the summary counts the checks,
//! and an unloadable description stops the run before anything is sent.

use crate::common::{TestServer, request, text};
use crate::contract_send::{
    BROKEN, GOOD, ON, SPEC, assert_key_masked, check, hits, on_with, root, session_knowing_the_key,
    upstream,
};
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `pets.yml` (`{{base}}/pets`, seq 1) and `literal.yml` (a path the description lacks, on
/// the upstream's full URL, seq 2).
async fn two_requests(uri: &str, extensions: &str) -> TestServer {
    let root = root(uri, extensions);
    let pets = request("pets", 1, "GET", "{{base}}/pets");
    let literal = request("literal", 2, "GET", &format!("{uri}/owners"));
    TestServer::start(&[
        ("opencollection.yml", root.as_str()),
        ("openapi.json", SPEC),
        ("pets.yml", pets.as_str()),
        ("literal.yml", literal.as_str()),
    ])
    .await
}

#[tokio::test]
async fn a_run_checks_each_request_and_counts_the_checks() {
    let up = upstream(BROKEN).await;
    let server = two_requests(&up.uri(), ON).await;
    let out = server.ok("run_folder", json!({"path": ""})).await;
    let results = out["results"].as_array().expect("results");
    assert_eq!(results[0]["path"], "pets.yml", "{out}");
    assert_eq!(results[0]["outcome"], "failed", "{out}");
    assert_eq!(check(&results[0]["contract"], "body")["verdict"], "fail");
    assert_eq!(results[1]["outcome"], "passed", "{out}");
    assert_eq!(results[1]["contract"]["operation"], Value::Null, "{out}");
    assert_eq!(
        check(&results[1]["contract"], "operation")["reason"],
        "no operation in the description matches this request"
    );
    let summary = &out["summary"];
    assert_eq!(summary["failed"], 1, "{out}");
    assert_eq!(summary["unverified"], 1, "{out}");
    assert_eq!(summary["contract_passed"], 2, "{out}");
    assert_eq!(summary["contract_failed"], 1, "{out}");
    assert_eq!(summary["contract_skipped"], 1, "{out}");
}

#[tokio::test]
async fn contract_false_runs_unchecked() {
    let up = upstream(BROKEN).await;
    let server = two_requests(&up.uri(), ON).await;
    let out = server
        .ok("run_folder", json!({"path": "", "contract": false}))
        .await;
    assert_eq!(out["results"][0]["contract"], Value::Null, "{out}");
    assert_eq!(out["results"][0]["outcome"], "passed", "{out}");
    assert_eq!(out["summary"]["contract_failed"], 0, "{out}");
}

#[tokio::test]
async fn a_run_whose_description_cannot_be_read_sends_nothing() {
    let up = upstream(GOOD).await;
    let server = two_requests(&up.uri(), &on_with("missing.json")).await;
    let message = server.err("run_folder", json!({"path": ""})).await;
    assert!(
        message.starts_with("the OpenAPI description could not be read: "),
        "{message}"
    );
    assert!(message.ends_with("; nothing was sent"), "{message}");
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_link_on_another_host_stops_the_run_with_an_approval() {
    let up = upstream(GOOD).await;
    let link = "http://specs.example.invalid/openapi.json";
    let server = two_requests(&up.uri(), &on_with(link)).await;
    let message = server.err("run_folder", json!({"path": ""})).await;
    assert!(message.contains("Approval requested"), "{message}");
    assert_eq!(message.matches("nothing was sent").count(), 1, "{message}");
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{message}");
    assert_eq!(pending[0].host, "specs.example.invalid");
    assert_eq!(pending[0].request, "OpenAPI description");
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_link_that_cannot_be_fetched_stops_the_run() {
    let up = upstream(GOOD).await;
    let specs = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(404))
        .mount(&specs)
        .await;
    let link = format!("{}/openapi.json", specs.uri());
    let server = two_requests(&up.uri(), &on_with(&link)).await;
    let message = server.err("run_folder", json!({"path": ""})).await;
    assert!(message.ends_with("; nothing was sent"), "{message}");
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn an_iterated_run_carries_the_checks_in_each_pass() {
    let up = upstream(GOOD).await;
    let server = two_requests(&up.uri(), ON).await;
    let out = server
        .ok("run_folder", json!({"path": "pets.yml", "iterations": 2}))
        .await;
    let passes = out["iterations"].as_array().expect("iterations");
    assert_eq!(passes.len(), 2, "{out}");
    for pass in passes {
        assert_eq!(
            pass["results"][0]["contract"]["operation"], "GET /pets",
            "{out}"
        );
    }
    // Three checks (status, content type, body) on each of the two passes.
    assert_eq!(out["summary"]["contract_passed"], 6, "{out}");
}

#[tokio::test]
async fn a_run_masks_a_body_key_the_session_learned_earlier() {
    let (_up, server) = session_knowing_the_key().await;
    let result = server
        .call(
            "run_folder",
            json!({"path": "plain", "environment": "bare"}),
        )
        .await;
    assert_ne!(result.is_error, Some(true), "{}", text(&result));
    let out = result.structured_content.clone().expect("structured");
    let body = check(&out["results"][0]["contract"], "body");
    assert_eq!(body["verdict"], "fail", "{out}");
    assert_eq!(
        body["failures"][0]["reason"], "expected integer, found string",
        "{out}"
    );
    assert_key_masked(&result);
}
