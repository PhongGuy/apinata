//! `apinata run` with gRPC items: outcomes, exit codes, the report row, deadlines and the
//! checks warning, against the in-process echo server.

use crate::cli_grpc::ECHO_PROTO;
use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, apinata, column, dead_port, run_json, write_tree};
use std::path::PathBuf;
use tempfile::TempDir;

fn item(name: &str, seq: u32, url: &str, json: &str, top: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: grpc\n  seq: {seq}\ngrpc:\n  url: \"{url}\"\n  method: /echo.Echo/Unary\n  protoFilePath: echo.proto\n  message:\n    - title: m\n      message: '{json}'\n{top}"
    )
}

fn tree(items: &[(&str, String)]) -> TempDir {
    let mut files: Vec<(&str, &str)> =
        vec![("opencollection.yml", ROOT), ("echo.proto", ECHO_PROTO)];
    files.extend(items.iter().map(|(f, y)| (*f, y.as_str())));
    write_tree(&files)
}

/// `run_json` off the async runtime, so the in-process server keeps serving.
async fn json(path: PathBuf, extra: &[&str]) -> (i32, serde_json::Value) {
    let extra: Vec<String> = extra.iter().map(|a| (*a).to_owned()).collect();
    tokio::task::spawn_blocking(move || {
        let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
        run_json(&path, &extra)
    })
    .await
    .expect("joined")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_passes_ok_and_fails_another_status_with_exit_1() {
    let s = grpc_server().await;
    let dir = tree(&[
        (
            "ok.yml",
            item("ok", 1, &s.url(false), "{\"text\":\"hi\"}", ""),
        ),
        (
            "bad.yml",
            item("bad", 2, &s.url(false), "{\"text\":\"fail\"}", ""),
        ),
    ]);
    let (code, report) = json(dir.path().to_path_buf(), &[]).await;
    assert_eq!(code, 1, "{report}");
    assert_eq!(column(&report, "outcome"), ["passed", "failed"]);
    assert_eq!(report["results"][0]["grpc"]["statusName"], "OK");
    assert_eq!(report["results"][1]["grpc"]["statusName"], "NOT_FOUND");
    assert!(report.get("skipped_files").is_none(), "{report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_grpc_file_runs_and_the_text_row_shows_its_status() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "ok.yml",
        item("ok", 1, &s.url(false), "{\"text\":\"hi\"}", ""),
    )]);
    let file = dir.path().join("ok.yml");
    let out = tokio::task::spawn_blocking(move || {
        apinata().arg("run").arg(&file).output().expect("runs")
    })
    .await
    .expect("joined");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("ok (gRPC OK; 1 received) - "), "{stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stream_max_time_bounds_a_call_that_never_answers() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), "{\"text\":\"sleep\"}", ""),
    )]);
    let started = std::time::Instant::now();
    let (code, report) = json(dir.path().to_path_buf(), &["--stream-max-time", "1"]).await;
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        report["results"][0]["grpc"]["statusName"],
        "DEADLINE_EXCEEDED"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_asserted_grpc_item_runs_its_assertion_without_a_warning() {
    let s = grpc_server().await;
    let top = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"0\"\n";
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), "{\"text\":\"hi\"}", top),
    )]);
    let (code, report) = json(dir.path().to_path_buf(), &[]).await;
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["results"][0]["assertions"][0]["verdict"], "pass");
    assert_eq!(report["results"][0]["warnings"], serde_json::json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_server_errors_with_exit_2() {
    let url = format!("grpc://127.0.0.1:{}", dead_port());
    let dir = tree(&[("g.yml", item("g", 1, &url, "{\"text\":\"hi\"}", ""))]);
    let (code, report) = json(dir.path().to_path_buf(), &[]).await;
    assert_eq!(code, 2, "{report}");
    assert_eq!(column(&report, "outcome"), ["errored"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_reports_grpc_assertions_tests_and_console_in_json() {
    let s = grpc_server().await;
    let top = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"0\"\n  scripts:\n    - type: grpc:after-call-end\n      code: \"console.log('done'); test('hook', () => {})\"\n    - type: tests\n      code: \"test('bad', () => expect(1).to.equal(2))\"\n";
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), "{\"text\":\"hi\"}", top),
    )]);
    let (code, report) = json(dir.path().to_path_buf(), &[]).await;
    assert_eq!(code, 1, "{report}");
    let r = &report["results"][0];
    assert_eq!(r["outcome"], "failed");
    assert_eq!(r["assertions"][0]["verdict"], "pass");
    assert_eq!(
        r["tests"],
        serde_json::json!([
            {"phase": "after-call-end", "name": "hook", "status": "pass"},
            {"phase": "tests", "name": "bad", "status": "fail", "message": "expected 1 to equal 2"}
        ])
    );
    assert_eq!(
        r["console"],
        serde_json::json!([{"phase": "after-call-end", "level": "log", "text": "done"}])
    );
}
