//! `apinata run` with MCP items: exit codes, launch lines, the stdio gate, the JUnit suite names and the flag's limits.

use std::path::{Path, PathBuf};

use predicates::str::contains;
use serde_json::json;

use crate::common::mcp_peer::{
    MARKER, collection, http_block, http_peer, item, item_named, stdio_block,
};
use crate::common::{ROOT, apinata, check, run_json, write_tree};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

fn sum_is_3() -> String {
    format!(
        "runtime:\n  assertions:\n{}",
        check("res.body.structuredContent.sum", "eq", "3")
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passed_call_exits_0_with_one_row_and_its_check_passing() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], &sum_is_3()));
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        report["results"].as_array().map(Vec::len),
        Some(1),
        "{report}"
    );
    let row = &report["results"][0];
    assert_eq!(row["outcome"], "passed", "{row}");
    assert_eq!(row["assertions"][0]["verdict"], "pass", "{row}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_error_with_no_checks_exits_1() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[("oops", "fail", "")], ""));
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report["results"][0]["outcome"], "failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn arguments_that_are_not_an_object_exit_2() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[("bad", "add", "[1]")], ""));
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(report["results"][0]["outcome"], "errored");
}

#[test]
fn each_distinct_command_line_prints_once_before_it_runs() {
    let same = stdio_block("serve", &[]);
    let other = stdio_block("serve", &[("EXTRA", "1")]);
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &item_named("A", 1, &same, &[SUM], "")),
        ("b.yml", &item_named("B", 2, &same, &[SUM], "")),
        ("c.yml", &item_named("C", 3, &other, &[SUM], "")),
    ]);
    let out = apinata()
        .arg("run")
        .arg(dir.path())
        .arg("--allow-stdio")
        .output()
        .expect("runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(stderr.matches("command: ").count(), 2, "{stderr}");
    assert_eq!(stderr.matches("  env EXTRA=1").count(), 1, "{stderr}");
}

#[test]
fn without_the_flag_a_stdio_item_is_skipped_with_a_note_and_never_spawns() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("serve", &[(MARKER, &marker.to_string_lossy())]);
    let dir = collection(&item(&block, &[SUM], ""));
    let out = apinata().arg("run").arg(dir.path()).output().expect("runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr
            .contains("peer.yml (skipped: it runs a local command, which this run does not allow)"),
        "{stderr}"
    );
    assert_eq!(
        stderr
            .matches("pass --allow-stdio to run local MCP servers")
            .count(),
        1,
        "{stderr}"
    );
    assert!(!marker.exists(), "the server started");
}

#[test]
fn allow_stdio_cannot_be_combined_with_watch() {
    let dir = collection(&item(&stdio_block("serve", &[]), &[SUM], ""));
    apinata()
        .arg("run")
        .arg(dir.path())
        .args(["--watch", "--allow-stdio"])
        .assert()
        .code(3)
        .stderr(contains("--allow-stdio"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tests_only_keeps_a_checked_item_whole_and_counts_the_other_once() {
    let url = http_peer().await;
    let block = http_block(&url);
    let calls = [SUM, ("again", "add", r#"{"a": 2, "b": 1}"#)];
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &item_named("A", 1, &block, &calls, &sum_is_3())),
        ("b.yml", &item_named("B", 2, &block, &calls, "")),
    ]);
    let out = apinata()
        .arg("run")
        .arg(dir.path())
        .args(["--tests-only", "--format", "json"])
        .output()
        .expect("runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    let paths: Vec<&str> = (report["results"].as_array().expect("results").iter())
        .map(|r| r["path"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(paths, ["a.yml", "a.yml"]);
    assert!(
        stderr.contains("Skipped 1 request without tests"),
        "{stderr}"
    );
}

#[test]
fn the_flag_warns_against_untrusted_changes() {
    apinata()
        .args(["run", "--help"])
        .assert()
        .code(0)
        .stdout(contains("--allow-stdio"))
        .stdout(contains("untrusted changes"));
}

/// Every `.rs` file under `dir`.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

// The flag's consent covers any command line, so only the command a person typed may make it.
#[test]
fn only_the_cli_turns_its_flag_into_launch_consent() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).expect("crates") {
        let krate = entry.expect("entry").path();
        if krate.file_name().is_some_and(|n| n != "apinata-cli") {
            rust_files(&krate.join("src"), &mut files);
        }
    }
    let definition = crates.join("apinata-core/src/mcp/launch.rs");
    assert!(files.contains(&definition), "the scan missed core");
    let callers: Vec<&PathBuf> = (files.iter())
        .filter(|f| **f != definition)
        .filter(|f| std::fs::read_to_string(f).is_ok_and(|t| t.contains("from_cli_flag")))
        .collect();
    assert!(callers.is_empty(), "{callers:?}");
}

#[test]
fn a_parallel_run_of_only_mcp_items_has_nothing_to_run() {
    let dir = collection(&item(&http_block("http://127.0.0.1:1/mcp"), &[SUM], ""));
    apinata()
        .arg("run")
        .arg(dir.path())
        .args(["--parallel", "4"])
        .assert()
        .code(3)
        .stderr(contains(
            "peer.yml (skipped: MCP requests run only in sequential runs)",
        ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn junit_names_each_suite_after_its_call() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM, ("oops", "fail", "")], ""));
    let out = tempfile::tempdir().expect("tempdir");
    let xml_path = out.path().join("junit.xml");
    apinata()
        .arg("run")
        .arg(dir.path())
        .arg("--reporter-junit")
        .arg(&xml_path)
        .assert()
        .code(1);
    let xml = std::fs::read_to_string(&xml_path).expect("junit");
    assert!(
        xml.contains(r#"<testsuite name="Peer [#0 sum]" file="peer.yml""#),
        "{xml}"
    );
    assert!(
        xml.contains(r#"<testsuite name="Peer [#1 oops]" file="peer.yml""#),
        "{xml}"
    );
    assert_eq!(
        xml.matches(r#"<testcase name="[mcp isError]" status="fail""#)
            .count(),
        1,
        "{xml}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_reports_mcp_tests_and_console_in_json() {
    let url = http_peer().await;
    let top = "runtime:\n  scripts:\n    - type: after-response\n      code: \"console.log('done'); test('hook', () => {})\"\n    - type: tests\n      code: \"test('bad', () => expect(1).to.equal(2))\"\n";
    let dir = collection(&item(&http_block(&url), &[SUM], top));
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 1, "{report}");
    let r = &report["results"][0];
    assert_eq!(r["outcome"], "failed");
    assert_eq!(
        r["tests"],
        serde_json::json!([
            {"phase": "post-response", "name": "hook", "status": "pass"},
            {"phase": "tests", "name": "bad", "status": "fail", "message": "expected 1 to equal 2"}
        ])
    );
    assert_eq!(
        r["console"],
        serde_json::json!([{"phase": "post-response", "level": "log", "text": "done"}])
    );
}

#[test]
fn an_undefined_variable_in_the_target_hints_where_it_is_defined() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: base\n    value: b\n",
        ),
        (
            "peer.yml",
            &item(&http_block("http://127.0.0.1:1/{{base}}"), &[SUM], ""),
        ),
    ]);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 2, "{report}");
    assert_eq!(
        report["results"][0]["hint"], "base is defined in environment dev; pass --env dev",
        "{report}"
    );
}

#[test]
fn allow_stdio_prints_the_command_line_the_before_connect_script_left() {
    let block = stdio_block("serve", &[("EXTRA", "{{extra}}")]);
    let top = "runtime:\n  scripts:\n    - type: mcp:before-connect\n      code: \"bru.setVar('extra', 'after')\"\n";
    let dir = collection(&item(&block, &[SUM], top));
    let out = apinata()
        .arg("run")
        .arg(dir.path())
        .arg("--allow-stdio")
        .output()
        .expect("runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(stderr.matches("  env EXTRA=after").count(), 1, "{stderr}");
    assert!(!stderr.contains("{{extra}}"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_scripts_reports_a_calls_tests_script_as_skipped() {
    let url = http_peer().await;
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"test('good', () => {})\"\n";
    let dir = collection(&item(&http_block(&url), &[SUM], top));
    let (code, report) = run_json(dir.path(), &["--no-scripts"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        report["results"][0]["tests"],
        json!([{"phase": "tests", "name": "this request's tests", "status": "skipped", "message": "scripts are off"}]),
        "{report}"
    );
    assert_eq!(report["summary"]["skipped_tests"], 1, "{report}");
    assert_eq!(report["summary"]["unverified"], 1, "{report}");
}
