//! Scripts in `apinata run`: report rows, --no-scripts, --script-timeout and exit codes.

use crate::common;

use common::{ROOT, apinata, run_json, write_tree};
use serde_json::json;
use std::time::{Duration, Instant};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn script(kind: &str, code: &str) -> String {
    let body: String = code.lines().map(|l| format!("        {l}\n")).collect();
    format!("    - type: {kind}\n      code: |-\n{body}")
}

fn scripted(url: &str, scripts: &str) -> String {
    format!(
        "info:\n  name: R\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\nruntime:\n  scripts:\n{scripts}"
    )
}

async fn server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

fn tests_and_log() -> String {
    script(
        "before-request",
        "console.log('hi', req.getExecutionMode())",
    ) + &script(
        "tests",
        "test('ok', () => expect(res.status).to.equal(200));\ntest('bad', () => expect(res.status).to.equal(500));",
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tests_and_console_appear_in_the_json_report() {
    let s = server().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &scripted(&format!("{}/ok", s.uri()), &tests_and_log()),
        ),
    ]);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        report["results"][0]["tests"],
        json!([
            {"phase": "tests", "name": "ok", "status": "pass"},
            {"phase": "tests", "name": "bad", "status": "fail", "message": "expected 200 to equal 500"}
        ])
    );
    assert_eq!(
        report["results"][0]["console"],
        json!([{"phase": "pre-request", "level": "log", "text": "hi cli"}])
    );
    let summary = &report["summary"];
    assert_eq!(
        (
            summary["passed_tests"].as_u64(),
            summary["failed_tests"].as_u64(),
            summary["skipped_tests"].as_u64()
        ),
        (Some(1), Some(1), Some(0))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_scripts_skips_tests_and_exits_0() {
    let s = server().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &scripted(&format!("{}/ok", s.uri()), &tests_and_log()),
        ),
    ]);
    let (code, report) = run_json(dir.path(), &["--no-scripts"]);
    assert_eq!(code, 0);
    assert_eq!(
        report["results"][0]["tests"],
        json!([{"phase": "tests", "name": "this request's tests", "status": "skipped", "message": "scripts are off"}])
    );
    assert_eq!(report["results"][0]["console"], json!([]));
    assert_eq!(report["summary"]["skipped_tests"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_error_entry_is_marked_and_exits_1() {
    let s = server().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &scripted(
                &format!("{}/ok", s.uri()),
                &script("after-response", "throw new Error('x')"),
            ),
        ),
    ]);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        report["results"][0]["tests"],
        json!([{"phase": "post-response", "name": "Post-response script error", "status": "fail", "message": "this request's script, line 1: Error: x", "scriptError": true}])
    );
    assert_eq!(report["summary"]["failed_tests"], 0);
}

// An error in a tests script names the tests, in the report and in the printed run alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tests_script_error_names_the_tests() {
    let s = server().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &scripted(
                &format!("{}/ok", s.uri()),
                &script("tests", "test('ok', () => {});\nthrow new Error('x')"),
            ),
        ),
    ]);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 1);
    assert_eq!(
        report["results"][0]["tests"][1]["message"],
        "this request's tests, line 2: Error: x"
    );
    let out = apinata().arg("run").arg(dir.path()).output().expect("runs");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("this request's tests, line 2: Error: x"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_request_error_exits_2_and_the_timeout_flag_sets_the_limit() {
    let s = server().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &scripted(
                &format!("{}/ok", s.uri()),
                &script("before-request", "while (true) {}"),
            ),
        ),
    ]);
    let start = Instant::now();
    let (code, report) = run_json(dir.path(), &["--script-timeout", "1"]);
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(code, 2);
    assert_eq!(report["results"][0]["outcome"], "errored");
    let error = report["results"][0]["error"].as_str().unwrap_or_default();
    assert!(error.contains("script exceeded the 1 s limit"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_text_report_lists_tests_console_and_totals() {
    let s = server().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &scripted(&format!("{}/ok", s.uri()), &tests_and_log()),
        ),
    ]);
    let out = apinata().arg("run").arg(dir.path()).output().expect("runs");
    let text = String::from_utf8_lossy(&out.stdout);
    for line in [
        "   ✓ ok",
        "   ✕ bad (expected 200 to equal 500)",
        "   [log] hi cli",
        "Tests: 1 passed, 1 failed, 0 skipped",
    ] {
        assert!(text.contains(line), "missing {line:?} in\n{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_expression_reads_as_failed_with_its_error() {
    let s = server().await;
    let text = format!(
        "info:\n  name: R\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/ok\"\nruntime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: \"nope.x\"\n        method: jsonq\n      variable:\n        name: bad\n        scope: runtime\n",
        s.uri()
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &text)]);
    let (_, report) = run_json(dir.path(), &[]);
    let row = &report["results"][0]["post_response_vars"][0];
    assert_eq!(row["result"], "failed");
    assert!(
        row["reason"]
            .as_str()
            .is_some_and(|r| r.contains("ReferenceError")),
        "{row}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_expression_is_listed_in_the_text_report() {
    let s = server().await;
    let text = format!(
        "info:\n  name: R\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/ok\"\nruntime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: \"nope.x\"\n        method: jsonq\n      variable:\n        name: bad\n        scope: runtime\n",
        s.uri()
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &text)]);
    let out = apinata().arg("run").arg(dir.path()).output().expect("runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("! post-response variable `bad` not set: ReferenceError"),
        "{stdout}"
    );
}

fn numbered(name: &str, seq: u32, url: &str, scripts: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}\"\nruntime:\n  scripts:\n{scripts}"
    )
}

/// `a` skips itself, `b` stops the run after its reply, so `c` is never sent.
async fn skip_then_stop() -> (MockServer, tempfile::TempDir) {
    let s = server().await;
    let ok = format!("{}/ok", s.uri());
    let skip = script("before-request", "bru.runner.skipRequest()");
    let stop = script("after-response", "bru.runner.stopExecution()");
    let log = script("before-request", "console.log('c')");
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &numbered("A", 1, &ok, &skip)),
        ("b.yml", &numbered("B", 2, &ok, &stop)),
        ("c.yml", &numbered("C", 3, &ok, &log)),
    ]);
    (s, dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_skip_and_a_script_stop_each_say_so() {
    let (_s, dir) = skip_then_stop().await;
    let (_, report) = run_json(dir.path(), &["--bail"]);
    let rows = &report["results"];
    assert_eq!(rows[0]["outcome"], "skipped", "{report}");
    assert_eq!(rows[0]["skipped_by"], "script", "{report}");
    assert_eq!(rows[1]["outcome"], "passed", "{report}");
    assert!(rows[1].get("skipped_by").is_none(), "{report}");
    assert_eq!(rows[2]["outcome"], "skipped", "{report}");
    assert_eq!(rows[2]["skipped_by"], "script_stop", "{report}");

    let out = apinata()
        .arg("run")
        .arg(dir.path())
        .arg("--bail")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("a (skipped by a script)"), "{text}");
    assert!(
        text.contains("c (skipped: a script stopped the run)"),
        "{text}"
    );
    assert!(!text.contains("--bail)"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_skip_under_bail_is_not_a_bail_skip_in_junit() {
    let (_s, dir) = skip_then_stop().await;
    let out_dir = tempfile::TempDir::new().unwrap();
    let file = out_dir.path().join("junit.xml");
    apinata()
        .arg("run")
        .arg(dir.path())
        .args(["--bail", "--reporter-junit"])
        .arg(&file)
        .output()
        .unwrap();
    let xml = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        xml.matches(r#"<skipped message="Request Skipped"/>"#)
            .count(),
        2,
        "{xml}"
    );
    assert!(!xml.contains("due to bail"), "{xml}");
}
