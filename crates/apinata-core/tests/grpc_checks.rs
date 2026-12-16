//! A gRPC run member's assertions through the call view, and how checks and status decide it.

use crate::common::grpc_server::{GrpcServer, grpc_server};
use crate::grpc_run::{item, run_grpc, tree};
use crate::script_support::{on, script, tests};
use apinata_core::{CancelHandle, ExecOptions, Outcome, RequestResult, RunOptions, Verdict};

const UNARY: &str = "/echo.Echo/Unary";
const STREAM: &str = "/echo.Echo/ServerStream";
const HI: &str = "{\"text\":\"hi\"}";

fn asserted(rows: &[(&str, &str)]) -> String {
    let mut out = String::from("runtime:\n  assertions:\n");
    for (expression, value) in rows {
        out.push_str(&format!(
            "    - expression: \"{expression}\"\n      operator: eq\n      value: \"{value}\"\n"
        ));
    }
    out
}

async fn one(
    s: &GrpcServer,
    method: &str,
    msg: &str,
    top: &str,
    opts: RunOptions,
) -> RequestResult {
    let dir = tree(&[("g.yml", item("g", 1, &s.url(false), method, &[msg], top))]);
    let report = run_grpc(dir.path(), opts, ExecOptions::new(), CancelHandle::new()).await;
    (*report.results[0]).clone()
}

fn verdicts(r: &RequestResult) -> Vec<&'static str> {
    (r.assertions.iter())
        .map(|a| match a.verdict() {
            Verdict::Pass => "pass",
            Verdict::Fail { .. } => "fail",
            Verdict::Skipped { .. } => "skipped",
            _ => "other",
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unary_assertions_pass_and_fail() {
    let s = grpc_server().await;
    let good = asserted(&[
        ("res.status", "0"),
        ("res.body[0].text", "'hi'"),
        ("res.headers['x-head']", "'h'"),
    ]);
    let r = one(&s, UNARY, HI, &good, RunOptions::new()).await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass"; 3]),
        "{:?}",
        r.error
    );
    let bad = asserted(&[("res.body[0].text", "'bye'")]);
    let r = one(&s, UNARY, HI, &bad, RunOptions::new()).await;
    assert_eq!((r.outcome, verdicts(&r)), (Outcome::Failed, vec!["fail"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_stream_assertions_read_every_received_message() {
    let s = grpc_server().await;
    let msg = "{\"text\":\"s\",\"count\":2}";
    let good = asserted(&[("res.body[0].text", "'s0'"), ("res.body[1].text", "'s1'")]);
    let r = one(&s, STREAM, msg, &good, RunOptions::new()).await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass"; 2]),
        "{:?}",
        r.error
    );
    let bad = asserted(&[("res.body[1].text", "'s0'")]);
    let r = one(&s, STREAM, msg, &bad, RunOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expected_not_found_passes_on_its_assertion() {
    let s = grpc_server().await;
    let r = one(
        &s,
        UNARY,
        "{\"text\":\"fail\"}",
        &asserted(&[("res.status", "5")]),
        RunOptions::new(),
    )
    .await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass"]),
        "{:?}",
        r.error
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_skipped_checks_leave_a_not_found_failed() {
    let s = grpc_server().await;
    let r = one(
        &s,
        UNARY,
        "{\"text\":\"fail\"}",
        &asserted(&[("res.body.length", "1")]),
        RunOptions::new(),
    )
    .await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Failed, vec!["skipped"])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ok_call_with_a_failing_assertion_fails() {
    let s = grpc_server().await;
    let r = one(
        &s,
        UNARY,
        HI,
        &asserted(&[("res.status", "3")]),
        RunOptions::new(),
    )
    .await;
    assert_eq!((r.outcome, verdicts(&r)), (Outcome::Failed, vec!["fail"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_test_fails_an_ok_call_and_assertion_results_reach_tests() {
    let s = grpc_server().await;
    let code = "test('ok', () => {});
test('bad', () => expect(1).to.equal(2));
const a = await bru.getAssertionResults();
test('seen', () => expect(a.results.length).to.equal(1));";
    let top = format!(
        "{}  scripts:\n{}",
        asserted(&[("res.status", "0")]),
        script("tests", code)
    );
    let r = one(&s, UNARY, HI, &top, on()).await;
    assert_eq!(r.outcome, Outcome::Failed);
    assert_eq!(
        tests(&r),
        [
            "tests ok: pass",
            "tests bad: fail expected 1 to equal 2",
            "tests seen: pass"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_after_call_end_throw_is_an_entry_and_assertions_still_run() {
    let s = grpc_server().await;
    let top = format!(
        "{}  scripts:\n{}",
        asserted(&[("res.status", "0")]),
        script("grpc:after-call-end", "throw new Error('late');")
    );
    let r = one(&s, UNARY, HI, &top, on()).await;
    assert_eq!(r.outcome, Outcome::Failed);
    assert_eq!(verdicts(&r), ["pass"]);
    assert_eq!(r.tests.len(), 1);
    assert!(r.tests[0].script_error);
    assert_eq!(r.tests[0].name, "After-call-end hook error");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bin_header_compares_as_its_wire_base64() {
    let s = grpc_server().await;
    let top = asserted(&[("res.headers['x-raw-bin']", "'abc'")]);
    let r = one(&s, UNARY, "{\"text\":\"bin\"}", &top, RunOptions::new()).await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass"]),
        "{:?}",
        r.assertions
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trailer_assertion_passes_on_the_call_trailers() {
    let s = grpc_server().await;
    let top = asserted(&[("res.trailers['x-why']", "'gone'"), ("res.status", "5")]);
    let r = one(&s, UNARY, "{\"text\":\"fail\"}", &top, RunOptions::new()).await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass"; 2]),
        "{:?}",
        r.assertions
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_header_is_not_a_trailer() {
    let s = grpc_server().await;
    let top = asserted(&[("res.trailers['x-head']", "'h'")]);
    let r = one(&s, UNARY, HI, &top, RunOptions::new()).await;
    assert_eq!((r.outcome, verdicts(&r)), (Outcome::Failed, vec!["fail"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_trailer_fails_its_assertion() {
    let s = grpc_server().await;
    let top = asserted(&[("res.trailers['x-why']", "'gone'")]);
    let r = one(&s, UNARY, HI, &top, RunOptions::new()).await;
    assert_eq!((r.outcome, verdicts(&r)), (Outcome::Failed, vec!["fail"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ok_call_trailer_passes_its_assertion() {
    let s = grpc_server().await;
    let msg = "{\"text\":\"trail\",\"count\":1}";
    let top = asserted(&[("res.trailers['x-tail']", "'t'"), ("res.status", "0")]);
    let r = one(&s, STREAM, msg, &top, RunOptions::new()).await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass"; 2]),
        "{:?}",
        r.assertions
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_message_skips_body_assertions() {
    let s = grpc_server().await;
    let msg = format!("{{\"text\":\"{}\"}}", "a".repeat(1_100_000));
    let top = asserted(&[("res.status", "0"), ("res.body[0].text", "'a'")]);
    let r = one(&s, UNARY, &msg, &top, RunOptions::new()).await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass", "skipped"])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overflowed_ring_skips_body_assertions() {
    let s = grpc_server().await;
    let top = asserted(&[("res.status", "0"), ("res.body[0].text", "'x0'")]);
    let r = one(
        &s,
        STREAM,
        "{\"text\":\"x\",\"count\":10050}",
        &top,
        RunOptions::new(),
    )
    .await;
    assert_eq!(
        (r.outcome, verdicts(&r)),
        (Outcome::Passed, vec!["pass", "skipped"])
    );
}
