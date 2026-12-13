//! An MCP item's after-close script in a run: what `bru.mcp.session` shows, when it runs, and
//! how its tests merge into the item's last call row.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use apinata_core::{
    CancelHandle, ContextOptions, ExecError, ExecOptions, LaunchConsent, McpPlan, McpTarget,
    PlanOptions, RunError, RunOptions, RunReport, RunStop, ScriptPhase,
};
use tempfile::TempDir;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::mcp_stdio::{STARTS, stdio_block};
use crate::script_support::{console, on, script, tests};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);
const FAIL: (&str, &str, &str) = ("oops", "fail", "");
const GOOD: &str = "test('good', () => {})";
const BAD: &str = "test('bad', () => expect(1).to.equal(2))";

fn scripts(items: &[(&str, &str)]) -> String {
    let body: String = items
        .iter()
        .map(|(kind, code)| script(kind, code))
        .collect();
    format!("runtime:\n  scripts:\n{body}")
}

fn closing_with(code: &str) -> String {
    scripts(&[("mcp:after-close", code)])
}

async fn go_with(
    files: &[(&str, String)],
    plan: PlanOptions,
    opts: RunOptions,
    cancel: CancelHandle,
) -> RunReport {
    let ctx = ContextOptions::new();
    run_items(files, &plan, opts, ctx, ExecOptions::new(), cancel).await
}

async fn go(files: &[(&str, String)], opts: RunOptions) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new());
    go_with(files, plan, opts, CancelHandle::new()).await
}

/// Each row as `name#call:outcome`.
fn rows(report: &RunReport) -> Vec<String> {
    (report.results.iter())
        .map(|r| {
            let call = (r.mcp.as_ref()).map_or_else(|| "-".to_owned(), |m| m.index.to_string());
            format!("{}#{call}:{:?}", r.name, r.outcome)
        })
        .collect()
}

/// Row `i`'s after-close entries, as `tests` prints them.
fn closing(report: &RunReport, i: usize) -> Vec<String> {
    let all = tests(&report.results[i]);
    all.into_iter()
        .filter(|t| t.starts_with("after-close "))
        .collect()
}

const SESSION: &str = "const s = bru.mcp.session;
test('info', () => {
  expect(s.serverInfo.name).to.equal('fixture');
  expect(s.serverInfo.version).to.equal('1.2.3');
  expect(typeof s.serverInfo.protocolVersion).to.equal('string');
});
test('tools', () => expect(s.tools.includes('add') && s.tools.includes('fail')).to.equal(true));
test('calls', () => expect(s.calls.map(c => [c.index, c.title, c.tool, c.isError, c.error])).to.deep.equal([[0, 'sum', 'add', false, null], [1, 'oops', 'fail', true, null]]));
test('timed', () => expect(s.calls.every(c => typeof c.responseTime === 'number')).to.equal(true));";

#[tokio::test]
async fn after_close_sees_the_session_once_per_iteration_on_its_last_row() {
    let server = mcp_server(McpScript::default()).await;
    let m = mcp_yaml(
        "m",
        1,
        &http_block(&server.url),
        &[SUM, FAIL],
        &closing_with(SESSION),
    );
    let report = go(&[("m.yml", m)], on().iteration_count(2)).await;
    assert_eq!(
        rows(&report),
        ["m#0:Passed", "m#1:Failed", "m#0:Passed", "m#1:Failed"]
    );
    let want = [
        "after-close info: pass",
        "after-close tools: pass",
        "after-close calls: pass",
        "after-close timed: pass",
    ];
    for i in [1, 3] {
        assert_eq!(closing(&report, i), want, "row {i}");
    }
    for i in [0, 2] {
        assert!(closing(&report, i).is_empty(), "row {i}");
    }
}

#[tokio::test]
async fn a_failing_session_test_fails_a_passed_row_and_a_passing_one_never_rescues() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let report = go(
        &[
            (
                "a.yml",
                mcp_yaml("a", 1, &block, &[SUM], &closing_with(BAD)),
            ),
            (
                "b.yml",
                mcp_yaml("b", 2, &block, &[FAIL], &closing_with(GOOD)),
            ),
        ],
        on(),
    )
    .await;
    assert_eq!(rows(&report), ["a#0:Failed", "b#0:Failed"]);
    assert_eq!(
        closing(&report, 0),
        ["after-close bad: fail expected 1 to equal 2"]
    );
    assert_eq!(closing(&report, 1), ["after-close good: pass"]);
}

#[tokio::test]
async fn a_throwing_after_close_errors_a_clean_last_row() {
    let server = mcp_server(McpScript::default()).await;
    let code = "throw new Error('closing broke')";
    let m = mcp_yaml(
        "m",
        1,
        &http_block(&server.url),
        &[SUM],
        &closing_with(code),
    );
    let report = go(&[("m.yml", m)], on()).await;
    assert_eq!(rows(&report), ["m#0:Errored"]);
    let r = &report.results[0];
    match &r.error {
        Some(RunError::Script { phase, message, .. }) => {
            assert_eq!(*phase, ScriptPhase::AfterClose);
            assert!(message.contains("closing broke"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(
        console(r)
            .iter()
            .any(|l| l.starts_with("error:") && l.contains("closing broke"))
    );
}

#[tokio::test]
async fn with_scripts_off_after_close_does_not_run() {
    let server = mcp_server(McpScript::default()).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM], &closing_with(BAD));
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Passed"]);
    assert!(closing(&report, 0).is_empty());
}

#[tokio::test]
async fn an_after_close_failure_can_bail_the_run() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let report = go(
        &[
            (
                "a.yml",
                mcp_yaml("a", 1, &block, &[SUM], &closing_with(BAD)),
            ),
            ("b.yml", mcp_yaml("b", 2, &block, &[SUM], "")),
        ],
        on().bail(true),
    )
    .await;
    assert_eq!(rows(&report), ["a#0:Failed", "b#0:Skipped"]);
    assert_eq!(report.summary.stop, Some(RunStop::FirstFailure));
}

#[tokio::test]
async fn after_close_runs_after_a_bail() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("x", "nope", "{}"), SUM];
    let m = mcp_yaml(
        "m",
        1,
        &http_block(&server.url),
        &calls,
        &closing_with(GOOD),
    );
    let report = go(&[("m.yml", m)], on().bail(true)).await;
    assert_eq!(rows(&report), ["m#0:Failed", "m#1:Skipped"]);
    assert_eq!(closing(&report, 0), ["after-close good: pass"]);
}

#[tokio::test]
async fn after_close_does_not_run_after_a_cancel() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("wait", "slow", "{}"), SUM];
    let m = mcp_yaml(
        "m",
        1,
        &http_block(&server.url),
        &calls,
        &closing_with(GOOD),
    );
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        later.cancel();
    });
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = go_with(&[("m.yml", m)], plan, on(), cancel).await;
    assert_eq!(rows(&report), ["m#0:Cancelled", "m#1:Skipped"]);
    assert!(closing(&report, 0).is_empty());
}

/// The after-close script announces itself with a request to a local mock, then sleeps far
/// past any test bound; the cancel waits for that request, so it always lands mid-script.
#[tokio::test]
async fn a_cancel_during_after_close_keeps_the_row_and_stops_the_run() {
    let server = mcp_server(McpScript::default()).await;
    let marker = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&marker)
        .await;
    let code = format!(
        "await bru.sendRequest({{ url: '{}/closing', method: 'GET' }});\nawait bru.sleep(20000);\ntest('late', () => {{}})",
        marker.uri()
    );
    let m = mcp_yaml(
        "m",
        1,
        &http_block(&server.url),
        &[SUM],
        &closing_with(&code),
    );
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    let watcher = tokio::spawn(async move {
        let started = async {
            while marker
                .received_requests()
                .await
                .unwrap_or_default()
                .is_empty()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let seen = tokio::time::timeout(Duration::from_secs(15), started).await;
        later.cancel();
        seen.is_ok()
    });
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = go_with(&[("m.yml", m)], plan, on(), cancel).await;
    assert!(
        watcher.await.expect("watcher"),
        "after-close never announced itself"
    );
    assert_eq!(rows(&report), ["m#0:Passed"]);
    assert!(closing(&report, 0).is_empty());
    assert_eq!(report.summary.stop, Some(RunStop::Cancelled));
}

#[tokio::test]
async fn a_jump_back_into_the_item_runs_after_close_for_each_session() {
    let server = mcp_server(McpScript::default()).await;
    let again = "if (bru.mcp.request.index === 1 && !bru.getVar('again')) {
  bru.setVar('again', '1');
  bru.setNextRequest('m');
}";
    let top = scripts(&[("tests", again), ("mcp:after-close", GOOD)]);
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], &top);
    let report = go(&[("m.yml", m)], on()).await;
    assert_eq!(
        rows(&report),
        ["m#0:Passed", "m#1:Passed", "m#0:Passed", "m#1:Passed"]
    );
    assert_eq!(closing(&report, 1), ["after-close good: pass"]);
    assert_eq!(closing(&report, 3), ["after-close good: pass"]);
    assert!(closing(&report, 0).is_empty() && closing(&report, 2).is_empty());
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 2);
}

/// A start log in its own directory, and scripts on with consent for any target.
fn consenting() -> (TempDir, PathBuf, RunOptions) {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    let root = spot.path().to_path_buf();
    let consent = Arc::new(move |t: &McpTarget| LaunchConsent::for_collection(&root, t));
    (spot, log, on().mcp_consent(consent))
}

#[tokio::test]
async fn a_session_that_died_still_runs_after_close_with_what_it_kept() {
    let (_spot, log, opts) = consenting();
    let block = stdio_block("die_second", &[(STARTS, &log.to_string_lossy())]);
    let code = "const s = bru.mcp.session;
test('info', () => expect(s.serverInfo.name).to.equal('stdio-fixture'));
test('calls', () => expect(s.calls.map(c => [c.index, c.isError, c.error === null])).to.deep.equal([[0, false, true], [1, null, false], [2, null, false]]));";
    let s = mcp_yaml("s", 1, &block, &[SUM, SUM, SUM], &closing_with(code));
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    let report = go_with(&[("s.yml", s)], plan, opts, CancelHandle::new()).await;
    assert_eq!(rows(&report), ["s#0:Passed", "s#1:Errored", "s#2:Errored"]);
    assert_eq!(
        closing(&report, 2),
        ["after-close info: pass", "after-close calls: pass"]
    );
}

/// A script send after-close refused is reported on the item's last row.
#[tokio::test]
async fn a_send_after_close_refused_is_reported_on_the_last_row() {
    let server = mcp_server(McpScript::default()).await;
    let code = "try { await bru.sendRequest({url: 'http://api.example.com/x'}); } catch (e) {}";
    let m = mcp_yaml(
        "m",
        1,
        &http_block(&server.url),
        &[SUM, SUM],
        &closing_with(code),
    );
    let exec = ExecOptions::new().host_policy(Arc::new(|host: &str| host == "127.0.0.1"));
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let ctx = ContextOptions::new();
    let report = run_items(&[("m.yml", m)], &plan, on(), ctx, exec, CancelHandle::new()).await;
    assert_eq!(rows(&report), ["m#0:Passed", "m#1:Passed"]);
    assert!(report.results[0].script_refusals().is_empty());
    let refusals = report.results[1].script_refusals();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(
        matches!(&refusals[0], ExecError::HostNotAllowed { host, .. } if host == "api.example.com"),
        "{refusals:?}"
    );
}
