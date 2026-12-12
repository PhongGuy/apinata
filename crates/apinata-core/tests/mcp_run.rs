//! MCP items in a collection run: one row per saved call in order, one session per item and
//! pass, and the rows a setup failure, a missing tool, a stop or a dead server leaves.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use apinata_core::{
    CancelHandle, ContextOptions, ExecOptions, LaunchConsent, McpPlan, McpTarget, Outcome,
    PlanOptions, RequestResult, ResolveError, RunError, RunOptions, RunReport, RunStop,
};
use tempfile::TempDir;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::common::dead_port;
use crate::common::mcp::{http_block, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::mcp_stdio::{STARTS, starts, stdio_block};
use crate::script_support::{on, script};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

async fn go(files: &[(&str, String)], opts: RunOptions) -> RunReport {
    go_with(files, opts, ExecOptions::new(), CancelHandle::new()).await
}

async fn go_with(
    files: &[(&str, String)],
    opts: RunOptions,
    exec: ExecOptions,
    cancel: CancelHandle,
) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new());
    run_items(files, &plan, opts, ContextOptions::new(), exec, cancel).await
}

/// Each row as `name#call:outcome`, `-` for a row with no call.
fn rows(report: &RunReport) -> Vec<String> {
    (report.results.iter())
        .map(|r| {
            let call = (r.mcp.as_ref()).map_or_else(|| "-".to_owned(), |m| m.index.to_string());
            format!("{}#{call}:{:?}", r.name, r.outcome)
        })
        .collect()
}

fn error(r: &RequestResult) -> String {
    r.error
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default()
}

#[tokio::test]
async fn each_saved_call_runs_as_its_own_row_in_order() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [SUM, ("", "fail", "")];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(report.results.len(), 2);
    let (sum, fail) = (&report.results[0], &report.results[1]);
    assert_eq!((sum.path.as_str(), sum.name.as_str()), ("m.yml", "m"));
    assert_eq!(sum.outcome, Outcome::Passed, "{:?}", sum.error);
    assert!(sum.response.is_none());
    let s = sum.mcp.as_ref().expect("summary");
    assert_eq!(
        (s.index, s.title.as_str(), s.tool.as_str(), s.is_error),
        (0, "sum", "add", Some(false))
    );
    assert!(s.duration.is_some());
    let f = fail.mcp.as_ref().expect("summary");
    assert_eq!(
        (f.index, f.title.as_str(), f.tool.as_str(), f.is_error),
        (1, "", "fail", Some(true))
    );
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn each_item_opens_its_own_session() {
    let server = mcp_server(McpScript::default()).await;
    let block = http_block(&server.url);
    let report = go(
        &[
            ("a.yml", mcp_yaml("a", 1, &block, &[SUM, SUM], "")),
            ("b.yml", mcp_yaml("b", 2, &block, &[SUM, SUM], "")),
        ],
        RunOptions::new(),
    )
    .await;
    assert_eq!(
        rows(&report),
        ["a#0:Passed", "a#1:Passed", "b#0:Passed", "b#1:Passed"]
    );
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_tool_the_server_lacks_fails_its_row_without_a_call() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("x", "nope", "{}"), SUM];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Failed", "m#1:Passed"]);
    let missing = &report.results[0];
    assert_eq!(error(missing), "the server offers no tool `nope`");
    let s = missing.mcp.as_ref().expect("summary");
    assert_eq!((s.is_error, s.duration), (None, None));
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_errors_every_call_row() {
    let port = dead_port();
    let block = http_block(&format!("http://127.0.0.1:{port}/mcp"));
    let report = go(
        &[("m.yml", mcp_yaml("m", 1, &block, &[SUM, SUM], ""))],
        RunOptions::new(),
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    assert_eq!(error(&report.results[0]), error(&report.results[1]));
    assert!(error(&report.results[0]).contains("could not connect"));
    let reach = (report.results[0].error.as_ref()).and_then(RunError::reach_failure);
    assert_eq!(
        reach.map(|r| r.to_string()),
        Some(format!(
            "Couldn't reach 127.0.0.1:{port}: connection refused"
        ))
    );
    assert_eq!(
        report.results[1].mcp.as_ref().and_then(|m| m.is_error),
        None
    );
}

#[tokio::test]
async fn a_failed_listing_errors_every_call_row_once() {
    let script = McpScript {
        tools_fail: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    assert!(error(&report.results[1]).contains("tools are broken"));
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_server_that_declares_no_tools_is_not_asked_for_them() {
    let script = McpScript {
        tools_undeclared: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM], "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Failed"]);
    assert_eq!(error(&report.results[0]), "the server offers no tool `add`");
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_unresolved_argument_errors_its_row_and_later_calls_run() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("bad", "add", r#"{"a": {{nope}}}"#), SUM];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Passed"]);
    assert!(
        matches!(
            report.results[0].error,
            Some(RunError::Resolve(ResolveError::UndefinedVariable { .. }))
        ),
        "{:?}",
        report.results[0].error
    );
}

#[tokio::test]
async fn an_item_without_a_transport_errors_every_call_row() {
    let m = mcp_yaml(
        "m",
        1,
        "mcp:\n  transport: carrier-pigeon\n",
        &[SUM, SUM],
        "",
    );
    let report = go(&[("m.yml", m)], RunOptions::new()).await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Errored"]);
    assert!(matches!(
        report.results[1].error,
        Some(RunError::Resolve(ResolveError::McpNoTransport))
    ));
}

async fn go_stdio(files: &[(&str, String)], opts: RunOptions) -> RunReport {
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    run_items(
        files,
        &plan,
        opts,
        ContextOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await
}

/// A start log in its own directory and a consent callback for any target.
fn consenting() -> (TempDir, PathBuf, RunOptions) {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    // The root only scopes revocation; nothing revokes it here.
    let root = spot.path().to_path_buf();
    let consent = Arc::new(move |t: &McpTarget| LaunchConsent::for_collection(&root, t));
    (spot, log, RunOptions::new().mcp_consent(consent))
}

#[tokio::test]
async fn bail_stops_between_two_calls_of_one_item() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("x", "nope", "{}"), SUM];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let report = go(&[("m.yml", m)], RunOptions::new().bail(true)).await;
    assert_eq!(rows(&report), ["m#0:Failed", "m#1:Skipped"]);
    assert_eq!(report.summary.stop, Some(RunStop::FirstFailure));
    let skipped = report.results[1].mcp.as_ref().expect("summary");
    assert_eq!((skipped.title.as_str(), skipped.is_error), ("sum", None));
}

#[tokio::test]
async fn a_jump_back_restarts_the_item_on_a_new_session() {
    let server = mcp_server(McpScript::default()).await;
    let web = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&web)
        .await;
    let again = "if (!bru.getVar('again')) { bru.setVar('again', '1'); bru.setNextRequest('m'); }";
    let h = format!(
        "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{}/x\"\nruntime:\n  scripts:\n{}",
        web.uri(),
        script("tests", again)
    );
    let m = mcp_yaml("m", 1, &http_block(&server.url), &[SUM, SUM], "");
    let report = go(&[("m.yml", m), ("h.yml", h)], on()).await;
    assert_eq!(
        rows(&report),
        [
            "m#0:Passed",
            "m#1:Passed",
            "h#-:Passed",
            "m#0:Passed",
            "m#1:Passed",
            "h#-:Passed"
        ]
    );
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_runs_timeout_caps_each_call_and_the_session_survives() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("wait", "slow", "{}"), SUM];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let exec = ExecOptions::new().timeout_cap(Some(Duration::from_millis(1500)));
    let report = go_with(
        &[("m.yml", m)],
        RunOptions::new(),
        exec,
        CancelHandle::new(),
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Errored", "m#1:Passed"]);
    assert!(
        error(&report.results[0]).contains("did not answer within 1500 ms"),
        "{}",
        error(&report.results[0])
    );
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_cancel_during_a_call_cancels_its_row_and_skips_the_rest() {
    let server = mcp_server(McpScript::default()).await;
    let calls = [("wait", "slow", "{}"), SUM];
    let m = mcp_yaml("m", 1, &http_block(&server.url), &calls, "");
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        later.cancel();
    });
    let report = go_with(
        &[("m.yml", m)],
        RunOptions::new(),
        ExecOptions::new(),
        cancel,
    )
    .await;
    assert_eq!(rows(&report), ["m#0:Cancelled", "m#1:Skipped"]);
    assert_eq!(report.summary.stop, Some(RunStop::Cancelled));
}

#[tokio::test]
async fn a_stdio_item_spawns_once_per_item_per_iteration() {
    let (_spot, log, opts) = consenting();
    let s = mcp_yaml(
        "s",
        1,
        &stdio_block("serve", &[(STARTS, &log.to_string_lossy())]),
        &[SUM, SUM],
        "",
    );
    let report = go_stdio(&[("s.yml", s)], opts.iteration_count(2)).await;
    let outcomes: Vec<Outcome> = report.results.iter().map(|r| r.outcome).collect();
    assert_eq!(
        outcomes,
        [Outcome::Passed; 4],
        "{:?}",
        report.results[0].error
    );
    assert_eq!(starts(&log), 2);
}

#[tokio::test]
async fn default_options_refuse_a_stdio_item_before_it_spawns() {
    let spot = TempDir::new().expect("tempdir");
    let log = spot.path().join("starts");
    let s = mcp_yaml(
        "s",
        1,
        &stdio_block("serve", &[(STARTS, &log.to_string_lossy())]),
        &[SUM, SUM],
        "",
    );
    let report = go_stdio(&[("s.yml", s.clone())], RunOptions::new()).await;
    assert!(report.results.iter().all(|r| r.outcome == Outcome::Errored));
    let text = report.results[1]
        .error
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(text.contains("has not been approved to run"), "{text}");
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let refusing = RunOptions::new().mcp_consent(Arc::new(move |_: &McpTarget| {
        counter.fetch_add(1, Ordering::SeqCst);
        None
    }));
    let report = go_stdio(&[("s.yml", s)], refusing).await;
    assert_eq!(report.results.len(), 2);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(starts(&log), 0);
}

#[tokio::test]
async fn a_server_that_dies_mid_item_errors_the_rest_of_it() {
    let (_spot, log, opts) = consenting();
    let block = stdio_block("die_second", &[(STARTS, &log.to_string_lossy())]);
    let s = mcp_yaml("s", 1, &block, &[SUM, SUM, SUM], "");
    let report = go_stdio(&[("s.yml", s)], opts).await;
    assert_eq!(rows(&report), ["s#0:Passed", "s#1:Errored", "s#2:Errored"]);
    assert_eq!(error(&report.results[1]), error(&report.results[2]));
    assert!(!error(&report.results[2]).is_empty());
    assert_eq!(starts(&log), 1);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_bail_closes_the_items_session_before_the_next_row() {
    use std::sync::Mutex;

    use apinata_core::{Collection, Executor, RunEvent, VarContext, run};

    use crate::common::{ROOT, bounded, write_tree};
    use crate::mcp_child::alive;

    let (_spot, log, opts) = consenting();
    let block = stdio_block("serve", &[(STARTS, &log.to_string_lossy())]);
    let s = mcp_yaml("s", 1, &block, &[("x", "nope", "{}"), SUM], "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("s.yml", &s)]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    let plan = c.plan_with(dir.path(), &plan).expect("plans");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("executor"));
    // Whether the server was still running when the failed first call was reported.
    let seen: Arc<Mutex<Option<bool>>> = Arc::default();
    let at_report = Arc::clone(&seen);
    let on_event = Box::new(move |event: RunEvent| {
        if let RunEvent::RequestFinished { index: 0, .. } = event {
            let text = std::fs::read_to_string(&log).expect("start log");
            let pid: u32 = text.trim().parse().expect("one pid");
            *at_report.lock().expect("lock") = Some(alive(pid));
        }
    });
    let report = bounded(run(
        plan,
        ctx,
        exec,
        opts.bail(true),
        CancelHandle::new(),
        on_event,
    ))
    .await;
    assert_eq!(rows(&report), ["s#0:Failed", "s#1:Skipped"]);
    assert_eq!(*seen.lock().expect("lock"), Some(false));
}

#[tokio::test]
async fn a_stdio_connect_reports_a_weak_session_before_its_first_row_ends() {
    use std::sync::{Mutex, Weak};

    use apinata_core::{Collection, Executor, McpSession, RunEvent, VarContext, run};

    use crate::common::{ROOT, bounded, write_tree};

    let (_spot, log, opts) = consenting();
    let block = stdio_block("serve", &[(STARTS, &log.to_string_lossy())]);
    let s = mcp_yaml("s", 1, &block, &[SUM, SUM], "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("s.yml", &s)]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = PlanOptions::new().mcp(McpPlan::new().stdio(true));
    let plan = c.plan_with(dir.path(), &plan).expect("plans");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("executor"));
    let order: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept: Arc<Mutex<Vec<Weak<McpSession>>>> = Arc::default();
    let (o, k) = (Arc::clone(&order), Arc::clone(&kept));
    let on_event = Box::new(move |event: RunEvent| match event {
        RunEvent::McpStarted { index, session, .. } => {
            o.lock()
                .unwrap()
                .push(format!("mcp{index}:{}", session.upgrade().is_some()));
            k.lock().unwrap().push(session);
        }
        RunEvent::RequestFinished { index, .. } => o.lock().unwrap().push(format!("done{index}")),
        _ => {}
    });
    let report = bounded(run(plan, ctx, exec, opts, CancelHandle::new(), on_event)).await;
    assert_eq!(rows(&report), ["s#0:Passed", "s#1:Passed"]);
    assert_eq!(*order.lock().unwrap(), ["mcp0:true", "done0", "done1"]);
    let kept = kept.lock().unwrap();
    assert!(
        kept[0].upgrade().is_none(),
        "the walk held the only strong reference"
    );
}
