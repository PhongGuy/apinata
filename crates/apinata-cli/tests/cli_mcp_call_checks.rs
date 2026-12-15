//! `apinata mcp-call` judging each call with the request's assertions and scripts, as `run`
//! judges its rows: the printed checks, the exit code, the script flags and masking.

use crate::common::mcp_peer::{collection, http_block, http_peer, item, mcp_call};
use crate::common::{apinata, check};
use serde_json::{Value, json};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

#[test]
fn mcp_call_help_lists_the_script_flags() {
    let out = apinata()
        .args(["mcp-call", "--help"])
        .output()
        .expect("runs");
    let help = String::from_utf8_lossy(&out.stdout);
    for flag in [
        "--no-scripts",
        "--script-timeout",
        "--allow-packages",
        "--allow-fs ",
        "--allow-fs-write",
    ] {
        assert!(help.contains(flag), "mcp-call --help lacks {flag}: {help}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_absolute_write_folder_exits_3_before_connecting() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--allow-fs-write", "/tmp"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("--allow-fs-write /tmp: give the folder relative to the collection root"),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
}

fn asserting(value: &str) -> String {
    format!(
        "runtime:\n  assertions:\n{}",
        check("res.body.structuredContent.sum", "eq", value)
    )
}

const FAILING_TEST: &str = "runtime:\n  scripts:\n    - type: tests\n      code: \"test('bad', () => expect(1).to.equal(2))\"\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passing_assertion_prints_after_the_answer_and_exits_0() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], &asserting("3")));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let answer = ran
        .stdout
        .find("# sum (tool add)\n3\n")
        .expect("the answer");
    let row = ran.stdout.find("peer › sum").expect("the row");
    assert!(answer < row, "{}", ran.stdout);
    assert!(
        ran.stdout
            .contains("   ✓ res.body.structuredContent.sum: eq 3\n"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .contains("\nAssertions: 1 passed, 0 failed, 0 skipped\n"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_assertion_exits_1() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], &asserting("4")));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert!(
        ran.stdout
            .contains("   ✕ res.body.structuredContent.sum: eq 4 (actual 3)\n"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_test_script_exits_1_and_no_scripts_skips_it() {
    let url = http_peer().await;
    let top = format!(
        "{FAILING_TEST}  assertions:\n{}",
        check("res.body.structuredContent.sum", "eq", "3")
    );
    let dir = collection(&item(&http_block(&url), &[SUM], &top));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert!(
        ran.stdout.contains("   ✕ bad (expected 1 to equal 2)\n"),
        "{}",
        ran.stdout
    );
    let off = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--no-scripts"],
        &[],
    )
    .await;
    assert_eq!(off.code, Some(0), "{}", off.stderr);
    assert!(!off.stdout.contains("✕ bad"), "{}", off.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_error_with_a_failed_check_still_exits_2() {
    let url = http_peer().await;
    let calls = [("broken", "fail", "{}")];
    let dir = collection(&item(&http_block(&url), &calls, &asserting("3")));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "broken"], &[]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stdout.contains("peer › broken"), "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ad_hoc_tool_is_judged_by_the_requests_assertions() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[], &asserting("3")));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--tool", "add", "--args", r#"{"a": 2, "b": 2}"#],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert!(
        ran.stdout
            .contains("   ✕ res.body.structuredContent.sum: eq 3 (actual 4)\n"),
        "{}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains("peer ›"),
        "an ad hoc row has no call label: {}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn several_calls_share_one_totals_block() {
    let url = http_peer().await;
    let other = ("again", "add", r#"{"a": 2, "b": 1}"#);
    let dir = collection(&item(&http_block(&url), &[SUM, other], &asserting("3")));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--call", "again"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(
        ran.stdout.matches("Assertions: ").count(),
        1,
        "{}",
        ran.stdout
    );
    assert!(ran.stdout.contains("\nRequests: 2 ("), "{}", ran.stdout);
    let last_answer = ran
        .stdout
        .find("# again (tool add)")
        .expect("second answer");
    assert!(
        last_answer < ran.stdout.find("peer › sum").expect("row"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_without_checks_prints_no_report_and_list_alone_judges_nothing() {
    let url = http_peer().await;
    let plain = collection(&item(&http_block(&url), &[SUM], ""));
    let ran = mcp_call(plain.path(), &["peer.yml", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stdout, "# sum (tool add)\n3\nstructured: {\"sum\":3}\n");
    let checked = collection(&item(&http_block(&url), &[SUM], &asserting("4")));
    let listed = mcp_call(checked.path(), &["peer.yml"], &[]).await;
    assert_eq!(listed.code, Some(0), "{}", listed.stderr);
    assert!(!listed.stdout.contains("Requests:"), "{}", listed.stdout);
}

// The server echoes a secret argument; a test named after the answer must not print it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_a_test_name_is_masked() {
    const SECRET: &str = "s3cret-check-4";
    let url = http_peer().await;
    let calls = [("say", "echo", r#"{"note": "{{API_TOKEN}}"}"#)];
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"test(bru.mcp.response.result.content[0].text, () => expect(1).to.equal(2))\"\n";
    let dir = collection(&item(&http_block(&url), &calls, top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--env-var", "API_TOKEN", "--call", "say"],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    assert!(
        ran.stdout.contains("Tests: 0 passed, 1 failed"),
        "{}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains("s3cret"),
        "stdout leaks: {}",
        ran.stdout
    );
    assert!(
        !ran.stderr.contains("s3cret"),
        "stderr leaks: {}",
        ran.stderr
    );
}

fn lines(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_puts_a_checks_line_after_each_judged_result() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], &asserting("4")));
    let ran = mcp_call(dir.path(), &["peer.yml", "--json", "--call", "sum"], &[]).await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let out = lines(&ran.stdout);
    let types: Vec<&str> = out
        .iter()
        .map(|o| o["type"].as_str().expect("type"))
        .collect();
    assert_eq!(types, ["server", "result", "checks"], "{}", ran.stdout);
    assert_eq!(out[2]["title"], "sum");
    assert_eq!(out[2]["tool"], "add");
    let row = &out[2]["report"]["results"][0];
    assert_eq!(row["outcome"], "failed", "{row}");
    assert_eq!(row["assertions"][0]["verdict"], "fail", "{row}");
    assert!(!ran.stdout.contains("Assertions: "), "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn json_checks_mask_a_secret_and_stay_one_object_per_line() {
    const SECRET: &str = "s3cret-check-5";
    let url = http_peer().await;
    let calls = [("say", "echo", r#"{"note": "{{API_TOKEN}}"}"#)];
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"test(bru.mcp.response.result.content[0].text, () => expect(1).to.equal(2))\"\n";
    let dir = collection(&item(&http_block(&url), &calls, top));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--json",
            "--env-var",
            "API_TOKEN",
            "--call",
            "say",
        ],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(1), "{}", ran.stderr);
    let out = lines(&ran.stdout);
    assert_eq!(
        out.last().expect("a line")["type"],
        "checks",
        "{}",
        ran.stdout
    );
    assert_eq!(
        out.last().expect("a line")["report"]["results"][0]["tests"][0]["status"],
        json!("fail")
    );
    assert!(
        !ran.stdout.contains("s3cret"),
        "stdout leaks: {}",
        ran.stdout
    );
}

const PASSING_TEST: &str =
    "runtime:\n  scripts:\n    - type: tests\n      code: \"test('good', () => {})\"\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_scripts_lists_the_tests_script_as_skipped_and_counts_it() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], PASSING_TEST));
    let off = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--no-scripts"],
        &[],
    )
    .await;
    assert_eq!(off.code, Some(0), "{}", off.stderr);
    for line in [
        "   - this request's tests (skipped: scripts are off)\n",
        "Requests: 1 (1 passed (1 unverified), 0 failed, 0 errored, 0 not sent)\n",
        "\nTests: 0 passed, 0 failed, 1 skipped\n",
    ] {
        assert!(
            off.stdout.contains(line),
            "missing {line:?} in\n{}",
            off.stdout
        );
    }
}
