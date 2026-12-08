//! The run loop's gRPC path against the in-process echo server: outcomes by status, the
//! messages sent, errors, deadlines, cancel, bail, the checks warning, the guard, and
//! `send_one`'s refusal.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, dead_port, request, write_tree};
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, Outcome, PlanOptions,
    RequestResult, RunError, RunOptions, RunReport, VarContext, run, send_one,
};
use std::path::Path;
use std::sync::Arc;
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
