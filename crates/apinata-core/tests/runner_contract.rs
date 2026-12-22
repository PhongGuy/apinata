//! `RunOptions::contract`: each answered HTTP request is checked against the description, and
//! a failed check fails the request.

use crate::contract_support::{ROOT, contract_in, skip_reason, verdicts};
use crate::script_support::{on, run_dir, script, scripted, write_tree};

use apinata_core::contract::{Contract, ContractCheckKind, MatchedBy};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, Outcome, RequestResult,
    RunOptions, RunReport, VarContext, run,
};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const GOOD: &str = r#"{"items":[{"id":1},{"id":2}]}"#;
const BROKEN: &str = r#"{"items":[{"id":1},{"id":2},{"id":"x"}]}"#;
const TYPE_AT: &str = "/paths/~1bad/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type";

/// `/pets` and `/bad` answer 200 with a page of items and require `X-Rate`.
fn spec() -> Value {
    let page = json!({"200": {"description": "ok",
        "headers": {"X-Rate": {"required": true, "schema": {"type": "integer"}}},
        "content": {"application/json": {"schema": {"type": "object", "required": ["items"],
            "properties": {"items": {"type": "array", "items": {"type": "object",
                "required": ["id"], "properties": {"id": {"type": "integer"}}}}}}}}}});
    json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"},
        "paths": {"/pets": {"get": {"responses": page.clone()}}, "/bad": {"get": {"responses": page}}}})
}

fn contract() -> Contract {
    contract_in(ROOT, &spec())
}

fn checked() -> RunOptions {
    RunOptions::new().contract(Some(contract()))
}

/// A root file whose collection variable `base` is `uri`.
fn root(uri: &str) -> String {
    format!("{ROOT}request:\n  variables:\n    - name: base\n      value: \"{uri}\"\n")
}

/// A GET request file for `{{base}}<route>`.
fn get(name: &str, seq: u32, route: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{{{{base}}}}{route}\"\n"
    )
}

/// A server answering each `(route, status, body)` with the `X-Rate` header and a JSON body.
async fn serve(routes: &[(&str, u16, &str)]) -> MockServer {
    let s = MockServer::start().await;
    for (route, status, body) in routes {
        Mock::given(method("GET"))
            .and(path(*route))
            .respond_with(
                ResponseTemplate::new(*status)
                    .insert_header("X-Rate", "5")
                    .set_body_raw((*body).to_owned(), "application/json"),
            )
            .mount(&s)
            .await;
    }
    s
}

/// The one result of a GET to `route`, which the server answers with `status` and `body`.
async fn one(route: &str, status: u16, body: &str, opts: RunOptions) -> RequestResult {
    let s = serve(&[(route, status, body)]).await;
    let dir = write_tree(&[
        ("opencollection.yml", &root(&s.uri())),
        ("a.yml", &get("a", 1, route)),
    ]);
    (*run_dir(dir.path(), opts).await.results[0]).clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_matching_response_passes_every_check() {
    let r = one("/pets", 200, GOOD, checked()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(report.operation.as_deref(), Some("GET /pets"));
    assert_eq!(
        verdicts(report),
        [
            (ContractCheckKind::Status, "pass"),
            (ContractCheckKind::ContentType, "pass"),
            (ContractCheckKind::Headers, "pass"),
            (ContractCheckKind::Body, "pass"),
        ]
    );
    assert!(!r.contract_failed() && !r.is_failure());
    assert!(!r.is_untested() && !r.is_unverified() && !r.has_no_checks());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schema_break_fails_the_request() {
    let r = one("/bad", 200, BROKEN, checked()).await;
    assert_eq!(r.outcome, Outcome::Failed, "{r:?}");
    assert!(r.contract_failed() && r.is_failure());
    let report = r.contract.as_ref().expect("checked");
    let failure = &report.checks[3].failures[0];
    assert_eq!(failure.instance_path, "/items/2/id");
    assert_eq!(failure.schema_path, TYPE_AT);
    assert_eq!(failure.reason, "expected integer, found string");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undeclared_status_fails_the_request() {
    let r = one("/pets", 500, GOOD, checked()).await;
    assert_eq!(r.outcome, Outcome::Failed, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(verdicts(report), [(ContractCheckKind::Status, "fail")]);
    assert_eq!(
        report.checks[0].failures[0].reason,
        "status is not declared for this operation"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_skipped_checks_leave_the_request_unverified() {
    let r = one("/nowhere", 200, GOOD, checked()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(report.operation, None);
    assert_eq!(
        verdicts(report),
        [(ContractCheckKind::Operation, "skipped")]
    );
    assert!(r.is_untested() && r.is_unverified() && !r.has_no_checks());
    assert!(!r.is_failure());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_without_a_contract_checks_nothing() {
    let r = one("/bad", 200, BROKEN, RunOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{r:?}");
    assert!(r.contract.is_none());
    assert!(r.has_no_checks());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_got_no_response_has_no_report() {
    let dir = write_tree(&[
        ("opencollection.yml", &root("http://127.0.0.1:1")),
        ("a.yml", &get("a", 1, "/pets")),
    ]);
    let r = (*run_dir(dir.path(), checked()).await.results[0]).clone();
    assert_eq!(r.outcome, Outcome::Errored, "{r:?}");
    assert!(r.contract.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_graphql_request_is_not_checked() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/pets"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("{\"data\":{}}", "application/json"))
        .mount(&s)
        .await;
    let gql = "info:\n  name: g\n  type: graphql\n  seq: 1\ngraphql:\n  method: POST\n  url: \"{{base}}/pets\"\n  body:\n    query: \"query { a }\"\n";
    let dir = write_tree(&[("opencollection.yml", &root(&s.uri())), ("g.yml", gql)]);
    let r = (*run_dir(dir.path(), checked()).await.results[0]).clone();
    assert!(r.response.is_some(), "{r:?}");
    assert!(r.contract.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_request_is_checked_on_its_final_response() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/pets"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/pets"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Rate", "5")
                .set_body_raw(GOOD, "application/json"),
        )
        .mount(&s)
        .await;
    let dir = write_tree(&[
        ("opencollection.yml", &root(&s.uri())),
        ("a.yml", &get("a", 1, "/pets")),
    ]);
    let r = (*run_dir(dir.path(), checked().retries(1)).await.results[0]).clone();
    assert_eq!(r.attempts(), 2);
    assert_eq!(r.outcome, Outcome::Passed, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(verdicts(report)[0], (ContractCheckKind::Status, "pass"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_received_body_is_checked_not_the_one_a_script_set() {
    let s = serve(&[("/pets", 200, GOOD)]).await;
    let scripts = script("after-response", "res.setBody({});");
    let dir = write_tree(&[
        ("opencollection.yml", &root(&s.uri())),
        ("a.yml", &scripted("a", "{{base}}/pets", &scripts, "")),
    ]);
    let opts = on().contract(Some(contract()));
    let r = (*run_dir(dir.path(), opts).await.results[0]).clone();
    assert!(r.body_edited, "{r:?}");
    assert_eq!(r.outcome, Outcome::Passed, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(verdicts(report)[3], (ContractCheckKind::Body, "pass"));
}

/// A server and collection with a passing, a failing and an unmatched request.
async fn three() -> (MockServer, tempfile::TempDir) {
    let s = serve(&[
        ("/pets", 200, GOOD),
        ("/bad", 200, BROKEN),
        ("/nowhere", 200, GOOD),
    ])
    .await;
    let dir = write_tree(&[
        ("opencollection.yml", &root(&s.uri())),
        ("a.yml", &get("a", 1, "/pets")),
        ("b.yml", &get("b", 2, "/bad")),
        ("c.yml", &get("c", 3, "/nowhere")),
    ]);
    (s, dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_counts_checks_and_the_unverified_request() {
    let (_s, dir) = three().await;
    let summary = run_dir(dir.path(), checked()).await.summary;
    assert_eq!(
        (summary.requests, summary.passed, summary.failed),
        (3, 2, 1)
    );
    assert_eq!((summary.unverified, summary.no_tests), (1, 0));
    assert_eq!(
        (
            summary.contract_passed,
            summary.contract_failed,
            summary.contract_skipped
        ),
        (7, 1, 1)
    );
}

async fn run_parallel(dir: &Path, opts: RunOptions) -> RunReport {
    let c = Collection::open(dir).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let plan = c
        .plan(dir)
        .expect("plan")
        .parallel(2, &ctx, false)
        .expect("parallel");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    run(plan, ctx, exec, opts, CancelHandle::new(), Box::new(|_| {})).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_parallel_run_shares_one_contract_and_keeps_run_order() {
    fn shared<T: Send + Sync + Clone>() {}
    shared::<Contract>();
    let (_s, dir) = three().await;
    let report = run_parallel(dir.path(), checked()).await;
    let outcomes: Vec<Outcome> = report.results.iter().map(|r| r.outcome).collect();
    assert_eq!(
        outcomes,
        [Outcome::Passed, Outcome::Failed, Outcome::Passed]
    );
    assert!(report.results.iter().all(|r| r.contract.is_some()));
    assert_eq!(report.summary.contract_failed, 1);
}

/// `/pets/{id}` and `/owners/{id}` each answer 200 with any JSON object.
fn by_id() -> Contract {
    let get = json!({"get": {"responses": {"200": {"description": "ok",
        "content": {"application/json": {"schema": {"type": "object"}}}}}}});
    contract_in(
        ROOT,
        &json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"},
            "paths": {"/pets/{id}": get.clone(), "/owners/{id}": get}}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_path_value_is_checked_against_its_template() {
    let opts = RunOptions::new().contract(Some(by_id()));
    let r = one("/pets/42", 200, "{}", opts).await;
    assert_eq!(r.outcome, Outcome::Passed, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(report.operation.as_deref(), Some("GET /pets/{}"));
    assert_eq!(report.matched_by, Some(MatchedBy::PathTemplate));
    assert_eq!(
        verdicts(report).last(),
        Some(&(ContractCheckKind::Body, "pass"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_url_a_script_rewrote_is_not_checked_as_the_written_one() {
    let s = serve(&[("/owners/x", 200, "{}")]).await;
    let rewrite = "req.setUrl(req.getUrl().replace('/pets/x', '/owners/x'));";
    let scripts = script("before-request", rewrite);
    let dir = write_tree(&[
        ("opencollection.yml", &root(&s.uri())),
        ("a.yml", &scripted("a", "{{base}}/pets/x", &scripts, "")),
    ]);
    let opts = on().contract(Some(by_id()));
    let r = (*run_dir(dir.path(), opts).await.results[0]).clone();
    assert_eq!(r.outcome, Outcome::Passed, "{r:?}");
    assert_eq!(r.response.as_ref().map(|r| r.status()), Some(200), "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(report.operation, None);
    assert_eq!(
        skip_reason(report, ContractCheckKind::Operation),
        "the sent URL does not fit the written one"
    );
}

const NO_FIT: &str = "the sent URL does not fit the written one";

/// `/{tenant}` and `/pets/{id}` each answer 200 with any JSON object.
fn rooted() -> Contract {
    let get = json!({"get": {"responses": {"200": {"description": "ok",
        "content": {"application/json": {"schema": {"type": "object"}}}}}}});
    contract_in(
        ROOT,
        &json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"},
            "paths": {"/{tenant}": get.clone(), "/pets/{id}": get}}),
    )
}

/// The one result of a GET to `{{base}}/{{rest}}` under `ctx`, where the root file sets `rest`
/// to `rest` and `runtime` (a request `runtime:` block or nothing) follows the request.
async fn through_rest(
    rest: Option<&str>,
    sent: &str,
    body: &str,
    runtime: &str,
    ctx: ContextOptions,
) -> RequestResult {
    let s = serve(&[(sent, 200, body)]).await;
    let rest = rest.map_or(String::new(), |rest| {
        format!("    - name: rest\n      value: \"{rest}\"\n")
    });
    let root = format!("{}{rest}", root(&s.uri()));
    let request = format!("{}{runtime}", get("a", 1, "/{{rest}}"));
    let dir = write_tree(&[("opencollection.yml", &root), ("a.yml", &request)]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = c.plan(dir.path()).expect("plan");
    let ctx = VarContext::new(&c, ctx).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let opts = RunOptions::new().contract(Some(rooted()));
    let report = run(plan, ctx, exec, opts, CancelHandle::new(), Box::new(|_| {})).await;
    (*report.results[0]).clone()
}

/// A request `runtime:` block that captures `res.body.next` into `rest` after the response.
const CAPTURE_REST: &str = "runtime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.next\n        method: jsonq\n      variable:\n        name: rest\n        scope: runtime\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_held_in_one_variable_does_not_fit_a_one_parameter_root() {
    let r = through_rest(Some("pets/42"), "/pets/42", "{}", "", ContextOptions::new()).await;
    assert_eq!(r.response.as_ref().map(|r| r.status()), Some(200), "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(report.operation, None, "{report:?}");
    assert_eq!(skip_reason(report, ContractCheckKind::Operation), NO_FIT);
    let r = through_rest(Some("acme"), "/acme", "{}", "", ContextOptions::new()).await;
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(report.operation.as_deref(), Some("GET /{}"), "{report:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capture_after_the_response_does_not_change_how_the_path_fit() {
    let ctx = ContextOptions::new;
    let body = r#"{"next":"acme"}"#;
    let r = through_rest(Some("pets/42"), "/pets/42", body, CAPTURE_REST, ctx()).await;
    assert_eq!(r.post_response_vars.len(), 1, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(skip_reason(report, ContractCheckKind::Operation), NO_FIT);
    let body = r#"{"next":"pets/42"}"#;
    let r = through_rest(Some("acme"), "/acme", body, CAPTURE_REST, ctx()).await;
    assert_eq!(r.post_response_vars.len(), 1, "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(report.operation.as_deref(), Some("GET /{}"), "{report:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_path_value_is_judged_but_never_reported() {
    let ctx = ContextOptions::new().sensitive_env_var("rest", "pets/s3cr3t");
    let r = through_rest(None, "/pets/s3cr3t", "{}", "", ctx).await;
    assert_eq!(r.response.as_ref().map(|r| r.status()), Some(200), "{r:?}");
    let report = r.contract.as_ref().expect("checked");
    assert_eq!(skip_reason(report, ContractCheckKind::Operation), NO_FIT);
    assert!(!format!("{report:?}").contains("s3cr3t"), "{report:?}");
}
