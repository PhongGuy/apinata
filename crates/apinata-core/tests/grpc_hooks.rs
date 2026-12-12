//! A gRPC run member's call hooks: what before-call-start may change and stop, what
//! after-call-end and tests see, and what never runs.

use crate::common::grpc_server::{GrpcServer, grpc_server};
use crate::grpc_run::{item, run_grpc, tree};
use crate::script_support::{limited, on, script};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, GrpcTarget, Outcome,
    PlanOptions, RequestResult, RunError, RunOptions, RunReport, ScriptOptions, ScriptPhase,
    VarContext, run,
};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const UNARY: &str = "/echo.Echo/Unary";
const HI: &str = "{\"text\":\"hi\"}";
const SECRET: &str = "S3cret-grpc-hook-41";

fn hooked(scripts: &[(&str, &str)]) -> String {
    let mut out = String::from("runtime:\n  scripts:\n");
    for (kind, code) in scripts {
        out.push_str(&script(kind, code));
    }
    out
}

async fn run_with(
    dir: &Path,
    opts: RunOptions,
    ctx: ContextOptions,
    cancel: CancelHandle,
) -> RunReport {
    let c = Collection::open(dir).expect("opens");
    let plan = c
        .plan_with(dir, &PlanOptions::new().grpc(true))
        .expect("plan");
    let ctx = VarContext::new(&c, ctx).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    run(plan, ctx, exec, opts, cancel, Box::new(|_| {})).await
}

async fn one(
    s: &GrpcServer,
    msg: &str,
    scripts: &[(&str, &str)],
    opts: RunOptions,
) -> RequestResult {
    let dir = tree(&[(
        "g.yml",
        item("g", 1, &s.url(false), UNARY, &[msg], &hooked(scripts)),
    )]);
    let report = run_grpc(dir.path(), opts, ExecOptions::new(), CancelHandle::new()).await;
    (*report.results[0]).clone()
}

fn script_error(r: &RequestResult) -> String {
    match &r.error {
        Some(RunError::Script { phase, message }) => {
            assert_eq!(*phase, ScriptPhase::BeforeCallStart, "{message}");
            message.clone()
        }
        other => panic!("expected a before-call-start error, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_hook_that_throws_sends_nothing() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "throw new Error('no');")],
        on(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    assert!(script_error(&r).contains("no"));
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_http_state_api_in_the_start_hook_stops_the_row() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "bru.cookies.get('a');")],
        on(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    assert_eq!(
        script_error(&r),
        "bru.cookies is not supported in gRPC scripts"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unapproved_start_hook_sends_nothing() {
    let s = grpc_server().await;
    let opts = RunOptions::new().scripts(
        ScriptOptions::new()
            .enabled(true)
            .only_approved(BTreeSet::new()),
    );
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "console.log(1);")],
        opts,
    )
    .await;
    assert!(script_error(&r).contains("is not approved"));
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_hook_past_its_time_limit_errors_unsent() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "while (true) {}")],
        limited(200),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Errored);
    script_error(&r);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_during_the_start_hook_sends_nothing() {
    let s = grpc_server().await;
    let wait = "await new Promise((done) => setTimeout(done, 5000));";
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &hooked(&[("grpc:before-call-start", wait)]),
        ),
    )]);
    let cancel = CancelHandle::new();
    let stopper = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        stopper.cancel();
    });
    let report = tokio::time::timeout(
        Duration::from_secs(10),
        run_with(dir.path(), on(), ContextOptions::new(), cancel),
    )
    .await
    .expect("cancel ends the run");
    assert_eq!(report.results[0].outcome, Outcome::Cancelled);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_hook_skip_ends_the_row_unsent() {
    let s = grpc_server().await;
    let r = one(
        &s,
        HI,
        &[("grpc:before-call-start", "bru.runner.skipRequest();")],
        on(),
    )
    .await;
    assert_eq!(r.outcome, Outcome::Skipped);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metadata_the_start_hook_writes_reaches_the_server() {
    let s = grpc_server().await;
    let code = "bru.grpc.request.metadata.upsert('x-added', 'v1');\nbru.grpc.request.metadata.remove('x-gone');";
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &format!(
                "  metadata:\n    - name: x-gone\n      value: \"1\"\n{}",
                hooked(&[("grpc:before-call-start", code)])
            ),
        ),
    )]);
    let report = run_grpc(dir.path(), on(), ExecOptions::new(), CancelHandle::new()).await;
    assert_eq!(
        report.results[0].outcome,
        Outcome::Passed,
        "{:?}",
        report.results[0].error
    );
    let seen = s.seen.all();
    let added = |h: &http::HeaderMap| h.get("x-added").and_then(|v| v.to_str().ok()) == Some("v1");
    assert!(seen.iter().any(added), "{seen:?}");
    assert!(seen.iter().all(|h| h.get("x-gone").is_none()), "{seen:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fronted_host_from_the_start_hook_is_refused_before_reflection() {
    let s = grpc_server().await;
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &hooked(&[(
                "grpc:before-call-start",
                "bru.grpc.request.metadata.upsert('host', 'evil.example');",
            )]),
        ),
    )]);
    let checks: Arc<Mutex<Vec<bool>>> = Arc::default();
    let log = Arc::clone(&checks);
    let grpc_guard = Arc::new(move |t: &GrpcTarget| {
        log.lock().expect("log").push(t.has_method());
        t.metadata()
            .iter()
            .any(|m| m.name == "host")
            .then(|| "fronted".to_owned())
    });
    let report = run_with(
        dir.path(),
        on().grpc_guard(grpc_guard),
        ContextOptions::new(),
        CancelHandle::new(),
    )
    .await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Errored);
    assert!(
        matches!(&r.error, Some(RunError::Refused { message }) if message == "fronted"),
        "{:?}",
        r.error
    );
    assert_eq!(*checks.lock().expect("log"), [false]);
    assert!(s.seen.all().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_the_start_hook_reads_is_hidden_at_both_checks() {
    let s = grpc_server().await;
    let code = "bru.grpc.request.metadata.upsert('x-key', bru.getEnvVar('tok'));";
    let dir = tree(&[(
        "g.yml",
        item(
            "g",
            1,
            &s.url(false),
            UNARY,
            &[HI],
            &hooked(&[("grpc:before-call-start", code)]),
        ),
    )]);
    let hidden: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let log = Arc::clone(&hidden);
    let grpc_guard = Arc::new(move |t: &GrpcTarget| {
        log.lock().expect("log").push(t.hidden_values());
        None::<String>
    });
    let ctx = ContextOptions::new().sensitive_env_var("tok", SECRET);
    let report = run_with(
        dir.path(),
        on().grpc_guard(grpc_guard),
        ctx,
        CancelHandle::new(),
    )
    .await;
    let r = &report.results[0];
    assert_eq!(r.outcome, Outcome::Passed, "{:?}", r.error);
    let hidden = hidden.lock().expect("log").clone();
    assert_eq!(hidden.len(), 2);
    assert!(
        hidden.iter().all(|h| h.iter().any(|v| v == SECRET)),
        "{hidden:?}"
    );
    assert!(r.hidden_values().iter().any(|v| v == SECRET));
}
