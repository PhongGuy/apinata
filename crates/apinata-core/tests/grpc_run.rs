//! The run loop's gRPC path against the in-process echo server: outcomes by status, the
//! messages sent, errors, deadlines, cancel, bail, the checks warning, the guard, and
//! `send_one`'s refusal.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, dead_port, request, write_tree};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, GrpcTarget, ItemPath, Outcome,
    PlanOptions, RequestResult, ResolvedRequest, RunError, RunOptions, RunReport, StreamLimits,
    VarContext, Warning, run, send_one,
};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

/// `echo.proto` as source, matching `echo_descriptor_set()`.
pub const ECHO_PROTO: &str = "syntax = \"proto3\";\npackage echo;\n\nmessage EchoRequest {\n  string text = 1;\n  int32 count = 2;\n}\n\nmessage EchoReply {\n  string text = 1;\n}\n\nservice Echo {\n  rpc Unary(EchoRequest) returns (EchoReply);\n  rpc ServerStream(EchoRequest) returns (stream EchoReply);\n  rpc ClientStream(stream EchoRequest) returns (EchoReply);\n  rpc Bidi(stream EchoRequest) returns (stream EchoReply);\n}\n";

/// A `grpc.message` block, one entry per JSON text.
pub fn messages(list: &[&str]) -> String {
    let mut out = String::from("  message:\n");
    for (i, json) in list.iter().enumerate() {
        out.push_str(&format!("    - title: m{i}\n      message: '{json}'\n"));
    }
    out
}

/// A gRPC item reading its schema from `echo.proto`; `top` goes after the `grpc` block.
pub fn item(name: &str, seq: u32, url: &str, method: &str, msgs: &[&str], top: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: grpc\n  seq: {seq}\ngrpc:\n  url: \"{url}\"\n  method: {method}\n  protoFilePath: echo.proto\n{}{top}",
        messages(msgs)
    )
}

/// A collection with `echo.proto` and the given `(file, yaml)` items.
pub fn tree(items: &[(&str, String)]) -> TempDir {
    let mut files: Vec<(&str, &str)> =
        vec![("opencollection.yml", ROOT), ("echo.proto", ECHO_PROTO)];
    files.extend(items.iter().map(|(f, y)| (*f, y.as_str())));
    write_tree(&files)
}

/// Runs everything in `dir` with gRPC items planned, on an executor built from `exec`.
pub async fn run_grpc(
    dir: &Path,
    opts: RunOptions,
    exec: ExecOptions,
    cancel: CancelHandle,
) -> RunReport {
    let c = Collection::open(dir).expect("opens");
    let plan = c
        .plan_with(dir, &PlanOptions::new().grpc(true))
        .expect("plan");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let exec = Arc::new(Executor::new(exec).expect("client"));
    run(plan, ctx, exec, opts, cancel, Box::new(|_| {})).await
}

async fn one(dir: &TempDir, opts: RunOptions, exec: ExecOptions) -> RequestResult {
    let report = run_grpc(dir.path(), opts, exec, CancelHandle::new()).await;
    assert_eq!(report.results.len(), 1);
    (*report.results[0]).clone()
}

const UNARY: &str = "/echo.Echo/Unary";

#[tokio::test]
async fn a_unary_call_with_status_ok_passes() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    let r = one(&dir, RunOptions::new(), ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    assert!(r.error.is_none() && r.response.is_none());
    let g = r.grpc.expect("summary");
    assert_eq!(g.method, UNARY);
    assert_eq!((g.status, g.status_name.as_deref()), (Some(0), Some("OK")));
    assert_eq!((g.sent, g.received), (1, 1));
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[tokio::test]
async fn another_status_fails_with_its_name_and_message() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"fail\"}"], ""),
    )]);
    let r = one(&dir, RunOptions::new(), ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Failed);
    assert!(r.error.is_none(), "{:?}", r.error);
    let g = r.grpc.expect("summary");
    assert_eq!(
        (g.status, g.status_name.as_deref()),
        (Some(5), Some("NOT_FOUND"))
    );
    assert_eq!(g.message, "no such thing");
    assert_eq!(g.received, 0);
}

#[tokio::test]
async fn a_unary_call_sends_only_the_first_filled_message() {
    let s = grpc_server().await;
    let msgs = ["", "{\"text\":\"hi\"}", "{\"text\":\"fail\"}"];
    let dir = tree(&[("g.yml", item("g", 1, &s.url(false), UNARY, &msgs, ""))]);
    let r = one(&dir, RunOptions::new(), ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    assert_eq!(r.grpc.expect("summary").sent, 1);
}

#[tokio::test]
async fn client_and_bidi_calls_send_every_filled_message_then_half_close() {
    let s = grpc_server().await;
    let msgs = [
        "{\"text\":\"a\"}",
        "",
        "{\"text\":\"b\"}",
        "{\"text\":\"c\"}",
    ];
    let dir = tree(&[
        (
            "c.yml",
            item("c", 1, &s.url(false), "/echo.Echo/ClientStream", &msgs, ""),
        ),
        (
            "b.yml",
            item("b", 2, &s.url(false), "/echo.Echo/Bidi", &msgs, ""),
        ),
    ]);
    let report = run_grpc(
        dir.path(),
        RunOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let got: Vec<(Outcome, u64, u64)> = (report.results.iter())
        .map(|r| {
            let g = r.grpc.as_ref().expect("summary");
            (r.outcome, g.sent, g.received)
        })
        .collect();
    assert_eq!(got, [(Outcome::Passed, 3, 1), (Outcome::Passed, 3, 3)]);
}

#[tokio::test]
async fn a_server_that_ends_a_client_stream_early_decides_the_outcome() {
    let s = grpc_server().await;
    let msgs = ["{\"text\":\"deny\"}", "{\"text\":\"b\"}"];
    let dir = tree(&[(
        "c.yml",
        item("c", 1, &s.url(false), "/echo.Echo/ClientStream", &msgs, ""),
    )]);
    let r = one(&dir, RunOptions::new(), ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Failed, "{:?}", r.error);
    assert_eq!(
        r.grpc.expect("summary").status_name.as_deref(),
        Some("PERMISSION_DENIED")
    );
}

#[tokio::test]
async fn a_refused_connection_errors_as_an_exec_error() {
    let url = format!("grpc://127.0.0.1:{}", dead_port());
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &url, UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    let r = one(&dir, RunOptions::new(), ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Errored);
    assert!(matches!(r.error, Some(RunError::Exec(_))), "{:?}", r.error);
}

// Both a refused call and a refused reflection carry the short reach line a row shows.
#[tokio::test]
async fn a_refused_call_or_reflection_names_the_server_it_could_not_reach() {
    let port = dead_port();
    let url = format!("grpc://127.0.0.1:{port}");
    let reflected = format!(
        "info:\n  name: r\n  type: grpc\n  seq: 2\ngrpc:\n  url: \"{url}\"\n  method: {UNARY}\n{}",
        messages(&["{\"text\":\"hi\"}"])
    );
    let dir = tree(&[
        (
            "g.yml",
            item("g", 1, &url, UNARY, &["{\"text\":\"hi\"}"], ""),
        ),
        ("r.yml", reflected),
    ]);
    let report = run_grpc(
        dir.path(),
        RunOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let expected = format!("Couldn't reach 127.0.0.1:{port}: connection refused");
    for r in &report.results {
        assert_eq!(r.outcome, Outcome::Errored, "{}", r.name);
        let error = r.error.as_ref().expect("an error");
        assert_eq!(
            error.reach_failure().map(|f| f.to_string()),
            Some(expected.clone()),
            "{}: {error}",
            r.name
        );
    }
    assert_eq!(report.results.len(), 2);
}

#[tokio::test]
async fn a_parallel_run_sends_grpc_items_too() {
    let s = grpc_server().await;
    let dir = tree(&[
        (
            "a.yml",
            item("a", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
        ),
        (
            "b.yml",
            item("b", 2, &s.url(false), UNARY, &["{\"text\":\"fail\"}"], ""),
        ),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let plan = (c.plan_with(dir.path(), &PlanOptions::new().grpc(true)))
        .expect("plan")
        .parallel(2, &ctx, true)
        .expect("parallel");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let report = run(
        plan,
        ctx,
        exec,
        RunOptions::new(),
        CancelHandle::new(),
        Box::new(|_| {}),
    )
    .await;
    let outcomes: Vec<Outcome> = report.results.iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, [Outcome::Passed, Outcome::Failed]);
}

#[tokio::test]
async fn send_one_still_refuses_a_grpc_item() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let path = apinata_core::ItemPath::new("g.yml").expect("item path");
    let r = send_one(
        path,
        request(&c, "g.yml"),
        &ctx,
        &exec,
        &RunOptions::new(),
        &CancelHandle::new(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    assert!(r.grpc.is_none());
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn only_blank_messages_error_before_anything_is_sent() {
    let s = grpc_server().await;
    let dir = tree(&[("g.yml", item("g", 1, &s.url(false), UNARY, &["", " "], ""))]);
    let r = one(&dir, RunOptions::new(), ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Errored);
    match &r.error {
        Some(RunError::Grpc { message, .. }) => assert_eq!(
            message,
            "this request has no messages to send (blank saved messages are skipped)"
        ),
        other => panic!("{other:?}"),
    }
    assert!(r.grpc.is_none());
    assert!(s.seen.all().is_empty(), "nothing may reach the server");
}

#[tokio::test]
async fn an_undefined_variable_errors_as_a_resolve_error() {
    let s = grpc_server().await;
    let dir = tree(&[
        (
            "u.yml",
            item("u", 1, "{{host}}", UNARY, &["{\"text\":\"hi\"}"], ""),
        ),
        (
            "m.yml",
            item(
                "m",
                2,
                &s.url(false),
                UNARY,
                &["{\"text\":\"{{nope}}\"}"],
                "",
            ),
        ),
    ]);
    let report = run_grpc(
        dir.path(),
        RunOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    for r in &report.results {
        assert_eq!(r.outcome, Outcome::Errored, "{}", r.path.as_str());
        assert!(
            matches!(r.error, Some(RunError::Resolve(_))),
            "{:?}",
            r.error
        );
    }
}

#[tokio::test]
async fn the_stream_time_limit_is_the_call_deadline() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"sleep\"}"], ""),
    )]);
    let opts = RunOptions::new()
        .stream(StreamLimits::new().max_duration(Some(Duration::from_millis(300))));
    let r = tokio::time::timeout(Duration::from_secs(10), one(&dir, opts, ExecOptions::new()))
        .await
        .expect("the deadline ends the call");
    assert_eq!(r.outcome, Outcome::Failed);
    assert_eq!(
        r.grpc.expect("summary").status_name.as_deref(),
        Some("DEADLINE_EXCEEDED")
    );
}

#[tokio::test]
async fn the_run_wide_timeout_is_the_call_deadline() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"sleep\"}"], ""),
    )]);
    let exec = ExecOptions::new().timeout_cap(Some(Duration::from_millis(300)));
    let r = tokio::time::timeout(Duration::from_secs(10), one(&dir, RunOptions::new(), exec))
        .await
        .expect("the deadline ends the call");
    assert_eq!(r.outcome, Outcome::Failed);
    assert_eq!(
        r.grpc.expect("summary").status_name.as_deref(),
        Some("DEADLINE_EXCEEDED")
    );
}

#[tokio::test]
async fn cancelling_the_run_cancels_the_call() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"sleep\"}"], ""),
    )]);
    let cancel = CancelHandle::new();
    let stopper = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        stopper.cancel();
    });
    let report = tokio::time::timeout(
        Duration::from_secs(10),
        run_grpc(dir.path(), RunOptions::new(), ExecOptions::new(), cancel),
    )
    .await
    .expect("cancel ends the run");
    assert_eq!(report.results[0].outcome, Outcome::Cancelled);
}

#[tokio::test]
async fn bail_stops_after_a_failed_grpc_item() {
    let s = grpc_server().await;
    let dir = tree(&[
        (
            "a.yml",
            item("a", 1, &s.url(false), UNARY, &["{\"text\":\"fail\"}"], ""),
        ),
        (
            "b.yml",
            item("b", 2, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
        ),
    ]);
    let report = run_grpc(
        dir.path(),
        RunOptions::new().bail(true),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let outcomes: Vec<Outcome> = report.results.iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, [Outcome::Failed, Outcome::Skipped]);
}

#[tokio::test]
async fn assertions_or_scripts_on_the_item_add_the_not_run_warning() {
    let s = grpc_server().await;
    let asserted = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n";
    let scripted =
        "runtime:\n  scripts:\n    - type: before-request\n      code: \"console.log(1)\"\n";
    let dir = tree(&[
        (
            "a.yml",
            item(
                "a",
                1,
                &s.url(false),
                UNARY,
                &["{\"text\":\"hi\"}"],
                asserted,
            ),
        ),
        (
            "b.yml",
            item(
                "b",
                2,
                &s.url(false),
                UNARY,
                &["{\"text\":\"hi\"}"],
                scripted,
            ),
        ),
    ]);
    let report = run_grpc(
        dir.path(),
        RunOptions::new(),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    for r in &report.results {
        assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
        assert_eq!(r.warnings, [Warning::GrpcChecksNotRun]);
        assert!(r.assertions.is_empty() && r.tests.is_empty());
    }
    assert_eq!(
        Warning::GrpcChecksNotRun.to_string(),
        "scripts and assertions don't run on gRPC requests yet"
    );
}

#[tokio::test]
async fn a_run_with_a_guard_refuses_grpc_items_before_connecting() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    let guard = Arc::new(|_: &ResolvedRequest| None::<String>);
    let r = one(&dir, RunOptions::new().guard(guard), ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Errored);
    match &r.error {
        Some(RunError::Refused { message }) => assert_eq!(
            message,
            "gRPC requests cannot be checked by this run's guard, so this one was not sent"
        ),
        other => panic!("{other:?}"),
    }
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn a_grpc_guard_refusal_reaches_no_server() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    let guard = Arc::new(|_: &ResolvedRequest| None::<String>);
    let grpc_guard = Arc::new(|_: &GrpcTarget| Some("not this one".to_owned()));
    let opts = RunOptions::new().guard(guard).grpc_guard(grpc_guard);
    let r = one(&dir, opts, ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Errored);
    match &r.error {
        Some(RunError::Refused { message }) => assert_eq!(message, "not this one"),
        other => panic!("{other:?}"),
    }
    assert!(r.grpc.is_none(), "{:?}", r.grpc);
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn a_refusal_of_the_call_target_sends_nothing() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    // Only the call target carries a method, so this passes the connection check.
    let grpc_guard =
        Arc::new(|t: &GrpcTarget| t.has_method().then(|| "the call target".to_owned()));
    let r = one(
        &dir,
        RunOptions::new().grpc_guard(grpc_guard),
        ExecOptions::new(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    match &r.error {
        Some(RunError::Refused { message }) => assert_eq!(message, "the call target"),
        other => panic!("{other:?}"),
    }
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn the_grpc_guard_sees_the_connection_then_the_call_target() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    let calls: Arc<Mutex<Vec<(bool, String)>>> = Arc::default();
    let log = Arc::clone(&calls);
    let grpc_guard = Arc::new(move |t: &GrpcTarget| {
        let entry = (t.has_method(), t.origin().to_owned());
        log.lock().expect("log").push(entry);
        None::<String>
    });
    let guard = Arc::new(|_: &ResolvedRequest| None::<String>);
    let opts = RunOptions::new().guard(guard).grpc_guard(grpc_guard);
    let r = one(&dir, opts, ExecOptions::new()).await;
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    let calls = calls.lock().expect("log").clone();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!((calls[0].0, calls[1].0), (false, true), "{calls:?}");
    assert_eq!(calls[0].1, calls[1].1);
}

#[tokio::test]
async fn a_plan_of_selected_items_with_grpc_on_runs_the_call() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &["{\"text\":\"hi\"}"], ""),
    )]);
    let c = Collection::open(dir.path()).expect("opens");
    let plan = c.plan_selected_with(
        &[ItemPath::new("g.yml").expect("item")],
        &PlanOptions::new().grpc(true),
    );
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let report = run(
        plan,
        ctx,
        exec,
        RunOptions::new(),
        CancelHandle::new(),
        Box::new(|_| {}),
    )
    .await;
    assert_eq!(report.results.len(), 1);
    assert_eq!(
        report.results[0].outcome,
        Outcome::Passed,
        "{:?}",
        report.results[0].error
    );
}
