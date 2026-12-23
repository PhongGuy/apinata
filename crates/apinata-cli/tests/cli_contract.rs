//! `run --contract` and `--no-contract`: which description is used, and that one that cannot
//! be loaded stops the run before anything is sent.

use crate::common;

use common::{ROOT, apinata, dead_port, run_json, write_tree};
use serde_json::{Value, json};
use std::path::Path;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const GOOD: &str = r#"{"items":[{"id":1}]}"#;
const BROKEN: &str = r#"{"items":[{"id":1},{"id":2},{"id":"x"}]}"#;
const ON: &str =
    "extensions:\n  apinata:\n    contract:\n      enabled: true\n      source: spec.json\n";
const SOURCE_ONLY: &str = "extensions:\n  apinata:\n    contract:\n      source: spec.json\n";

fn spec() -> String {
    json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"}, "paths": {
        "/pets": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "object", "required": ["items"],
                "properties": {"items": {"type": "array", "items": {"type": "object",
                    "required": ["id"], "properties": {"id": {"type": "integer"}}}}}}}}}}}}
    }})
    .to_string()
}

fn request(name: &str, seq: u32) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{{{{base}}}}/pets\"\n"
    )
}

/// A collection with one GET to `{{base}}/pets`, `spec.json` beside it, and `setting` (a
/// root-file `extensions` block or nothing) in the root file.
fn tree(uri: &str, setting: &str) -> tempfile::TempDir {
    let root = format!(
        "{ROOT}request:\n  variables:\n    - name: base\n      value: \"{uri}\"\n{setting}"
    );
    write_tree(&[
        ("opencollection.yml", &root),
        ("spec.json", &spec()),
        ("pets.yml", &request("pets", 1)),
    ])
}

/// A server answering `GET /pets` with `status` and the JSON `body`.
async fn pets(status: u16, body: &str) -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/pets"))
        .respond_with(
            ResponseTemplate::new(status).set_body_raw(body.to_owned(), "application/json"),
        )
        .mount(&s)
        .await;
    s
}

/// How many times `/pets` was requested.
async fn sent(s: &MockServer) -> usize {
    let all = s.received_requests().await.expect("recording is on");
    all.iter().filter(|r| r.url.path() == "/pets").count()
}

fn run(dir: &Path, extra: &[&str]) -> (i32, String, String) {
    let out = apinata()
        .arg("run")
        .arg(dir)
        .args(extra)
        .output()
        .expect("runs");
    (
        out.status.code().expect("exit code"),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn verdicts(report: &Value) -> Vec<String> {
    report["results"][0]["contract"]["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .map(|c| {
            format!(
                "{} {}",
                c["kind"].as_str().unwrap(),
                c["verdict"].as_str().unwrap()
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_given_file_checks_a_matching_response() {
    let s = pets(200, GOOD).await;
    let dir = tree(&s.uri(), "");
    let flag = format!("--contract={}", dir.path().join("spec.json").display());
    let (code, report) = run_json(dir.path(), &[flag.as_str()]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["results"][0]["contract"]["operation"], "GET /pets");
    assert_eq!(
        verdicts(&report),
        ["status pass", "content_type pass", "body pass"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schema_break_exits_1() {
    let s = pets(200, BROKEN).await;
    let dir = tree(&s.uri(), ON);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report["results"][0]["outcome"], "failed");
    assert_eq!(
        verdicts(&report),
        ["status pass", "content_type pass", "body fail"]
    );
    let failure = &report["results"][0]["contract"]["checks"][2]["failures"][0];
    assert_eq!(failure["instance_path"], "/items/2/id");
    assert_eq!(report["summary"]["contract_failed"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undeclared_status_exits_1() {
    let s = pets(500, GOOD).await;
    let dir = tree(&s.uri(), ON);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(verdicts(&report), ["status fail"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bare_flag_uses_the_collections_source() {
    let s = pets(200, BROKEN).await;
    let dir = tree(&s.uri(), SOURCE_ONLY);
    let (off, report) = run_json(dir.path(), &[]);
    assert_eq!(off, 0, "{report}");
    assert_eq!(report["results"][0].get("contract"), Some(&Value::Null));
    let (on, report) = run_json(dir.path(), &["--contract"]);
    assert_eq!(on, 1, "{report}");
    assert_eq!(verdicts(&report)[2], "body fail");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_contract_overrides_the_setting() {
    let s = pets(200, BROKEN).await;
    let dir = tree(&s.uri(), ON);
    let (code, report) = run_json(dir.path(), &["--no-contract"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["results"][0].get("contract"), Some(&Value::Null));
    assert_eq!(report["summary"]["contract_failed"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_source_exits_3_and_sends_nothing() {
    let s = pets(200, GOOD).await;
    let dir = tree(&s.uri(), "");
    let (code, _, stderr) = run(dir.path(), &["--contract"]);
    assert_eq!(code, 3, "{stderr}");
    assert!(
        stderr.contains("error: no OpenAPI description is recorded or set"),
        "{stderr}"
    );
    assert_eq!(sent(&s).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_link_exits_3_sends_nothing_and_hides_the_link() {
    let s = pets(200, GOOD).await;
    let dir = tree(&s.uri(), "");
    let flag = format!(
        "--contract=http://127.0.0.1:{}/spec.json?token=abc",
        dead_port()
    );
    let (code, _, stderr) = run(dir.path(), &[flag.as_str()]);
    assert_eq!(code, 3, "{stderr}");
    assert!(
        stderr.contains("the OpenAPI description could not be fetched"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("token=abc") && !stderr.contains("spec.json"),
        "{stderr}"
    );
    assert_eq!(sent(&s).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_is_fetched_and_checked_against() {
    let s = pets(200, BROKEN).await;
    Mock::given(method("GET"))
        .and(path("/spec.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(spec()))
        .mount(&s)
        .await;
    let dir = tree(&s.uri(), "");
    let flag = format!("--contract={}/spec.json", s.uri());
    let (code, report) = run_json(dir.path(), &[flag.as_str()]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(verdicts(&report)[2], "body fail");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relative_path_is_read_from_the_working_directory() {
    let s = pets(200, BROKEN).await;
    let dir = tree(&s.uri(), "");
    std::fs::remove_file(dir.path().join("spec.json")).expect("removed");
    let elsewhere = write_tree(&[("api.json", &spec())]);
    let out = apinata()
        .current_dir(elsewhere.path())
        .arg("run")
        .arg(dir.path())
        .args(["--contract=api.json", "--format", "json"])
        .output()
        .expect("runs");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(verdicts(&report)[2], "body fail");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_description_that_does_not_parse_exits_3_and_sends_nothing() {
    let s = pets(200, GOOD).await;
    let dir = tree(&s.uri(), ON);
    std::fs::write(dir.path().join("spec.json"), "{\"info\": {}}").expect("written");
    let (code, _, stderr) = run(dir.path(), &[]);
    assert_eq!(code, 3, "{stderr}");
    assert!(
        stderr.contains("error: not an OpenAPI description"),
        "{stderr}"
    );
    assert_eq!(sent(&s).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_swagger_2_description_is_noted_once_and_skips_every_check() {
    let s = pets(200, GOOD).await;
    let dir = tree(&s.uri(), ON);
    let swagger = r#"{"swagger":"2.0","info":{"title":"p","version":"1"},"paths":{}}"#;
    std::fs::write(dir.path().join("spec.json"), swagger).expect("written");
    std::fs::write(dir.path().join("again.yml"), request("again", 2)).expect("written");
    let (code, stdout, stderr) = run(dir.path(), &[]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stderr
            .matches("Swagger 2 descriptions are not checked")
            .count(),
        1,
        "{stderr}"
    );
    assert_eq!(
        stdout
            .matches("- contract operation (skipped: Swagger 2 descriptions are not checked)")
            .count(),
        2,
        "{stdout}"
    );
    assert!(
        stdout.contains("Contract: 0 passed, 0 failed, 2 skipped"),
        "{stdout}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_two_flags_conflict_and_a_load_test_refuses_the_flag() {
    let s = pets(200, GOOD).await;
    let dir = tree(&s.uri(), ON);
    assert_eq!(run(dir.path(), &["--contract", "--no-contract"]).0, 3);
    assert_eq!(run(dir.path(), &["--users", "1", "--contract"]).0, 3);
    assert_eq!(sent(&s).await, 0);
}

/// `run <dir> --format json <extra>`, with both streams kept apart.
fn run_as_json(dir: &Path, extra: &[&str]) -> (i32, String, String) {
    run(dir, &[&["--format", "json"], extra].concat())
}

// A collection that fails to load under `--format json` is the model: exit 3, one `error:`
// line on stderr and nothing on stdout. A description that fails to load must read the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_load_failure_under_json_reads_like_a_collection_that_fails_to_load() {
    let s = pets(200, GOOD).await;
    let broken = write_tree(&[("opencollection.yml", "opencollection: [not: valid\n")]);
    let (code, stdout, stderr) = run_as_json(broken.path(), &[]);
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");

    let dir = tree(&s.uri(), ON);
    std::fs::write(dir.path().join("spec.json"), "{\"info\": {}}").expect("written");
    let (code, stdout, stderr) = run_as_json(dir.path(), &[]);
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(
        stderr.starts_with("error: not an OpenAPI description"),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert_eq!(sent(&s).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiet_hides_the_swagger_2_note() {
    let s = pets(200, GOOD).await;
    let dir = tree(&s.uri(), ON);
    let swagger = r#"{"swagger":"2.0","info":{"title":"p","version":"1"},"paths":{}}"#;
    std::fs::write(dir.path().join("spec.json"), swagger).expect("written");
    let (code, _, stderr) = run(dir.path(), &[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains(
            "note: Swagger 2 descriptions are not checked, so every contract check is skipped"
        ),
        "{stderr}"
    );
    let (code, stdout, stderr) = run(dir.path(), &["--quiet"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains("Swagger 2"), "{stderr}");
    assert!(
        stdout.contains("Contract: 0 passed, 0 failed, 1 skipped"),
        "{stdout}"
    );
}

// A load test never checks: a body that breaks the schema still passes, and its report
// names no contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_load_test_sends_and_checks_nothing_whatever_the_setting_says() {
    let s = pets(200, BROKEN).await;
    let dir = tree(&s.uri(), ON);
    let (code, stdout, stderr) = run_as_json(dir.path(), &["--users", "1", "--iterations", "2"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(sent(&s).await, 2);
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(report["counts"]["passed"], 2, "{stdout}");
    assert_eq!(report["counts"]["failed"], 0, "{stdout}");
    assert!(!stdout.contains("contract"), "{stdout}");
    assert!(!stderr.contains("contract"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_held_in_one_variable_is_skipped_with_its_reason() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/pets/42"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("{}", "application/json"))
        .mount(&s)
        .await;
    let root = format!(
        "{ROOT}request:\n  variables:\n    - name: base\n      value: \"{}\"\n    - name: rest\n      value: pets/42\n{ON}",
        s.uri()
    );
    let any = json!({"get": {"responses": {"200": {"description": "ok"}}}});
    let spec = json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"},
        "paths": {"/{tenant}": any.clone(), "/pets/{id}": any}});
    let rest = "info:\n  name: rest\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{{base}}/{{rest}}\"\n";
    let dir = write_tree(&[
        ("opencollection.yml", &root),
        ("spec.json", &spec.to_string()),
        ("rest.yml", rest),
    ]);
    let (code, stdout, stderr) = run(dir.path(), &[]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout
            .contains("- contract operation (skipped: the sent URL does not fit the written one)"),
        "{stdout}"
    );
}

fn pattern_spec() -> String {
    json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"}, "paths": {
        "/pets": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "object", "required": ["code", "note"],
                "properties": {"code": {"type": "string", "pattern": "^[A-Z]{3}-\\d{4}$"},
                    "note": {"type": "string", "pattern": "^.{1,1024}$"}}}}}}}}}
    }})
    .to_string()
}

async fn pattern_run(body: Value) -> (i32, Value) {
    let s = pets(200, &body.to_string()).await;
    let root = format!(
        "{ROOT}request:\n  variables:\n    - name: base\n      value: \"{}\"\n{ON}",
        s.uri()
    );
    let dir = write_tree(&[
        ("opencollection.yml", &root),
        ("spec.json", &pattern_spec()),
        ("pets.yml", &request("pets", 1)),
    ]);
    run_json(dir.path(), &[])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pattern_is_checked_and_a_costly_one_is_skipped() {
    let (code, report) = pattern_run(json!({"code": "ABC-1234", "note": "short"})).await;
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts(&report),
        ["status pass", "content_type pass", "body pass"]
    );

    let (code, report) = pattern_run(json!({"code": "abc-1234", "note": "short"})).await;
    assert_eq!(code, 1, "{report}");
    let failure = &report["results"][0]["contract"]["checks"][2]["failures"][0];
    assert_eq!(failure["instance_path"], "/code");
    assert_eq!(failure["reason"], "string does not match the pattern");

    let (code, report) = pattern_run(json!({"code": "ABC-1234", "note": "n".repeat(2000)})).await;
    assert_eq!(code, 0, "{report}");
    let body = &report["results"][0]["contract"]["checks"][2];
    assert_eq!(body["verdict"], "skipped", "{report}");
    assert_eq!(
        body["reason"],
        "`pattern` needs too much work to check against this string"
    );
    let at = body["schema_path"].as_str().expect("a schema path");
    assert!(at.ends_with("/properties/note/pattern"), "{at}");
}
