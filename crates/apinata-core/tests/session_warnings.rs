//! The send-time warnings of a WebSocket, Socket.IO, gRPC or MCP item reach its target and,
//! for the kinds a run sends, its result row; what goes on the wire stays as written.

use crate::common::grpc_server::grpc_server;
use crate::common::mcp::{http_block, mcp_item, mcp_yaml, run_items};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::sio_server::sio_server;
use crate::common::ws_peer::{Script, Then, peer};
use crate::common::ws_server::ws_exec;
use crate::common::{ROOT, bounded, request, write_tree};
use crate::grpc_run::{ECHO_PROTO, item as grpc_item};
use crate::socketio_target::sio_item;
use crate::websocket_session::item_with as ws_item;
use apinata_core::HttpVersionPolicy::Auto;
use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, McpPlan, Outcome, PlanOptions,
    RequestResult, RunOptions, VarContext, Warning, WsOptions, prepare_grpc, prepare_mcp,
    prepare_sio, prepare_ws, run,
};
use std::sync::Arc;

/// A header whose value takes the variable `zw`, indented under a kind's block as `name`.
fn key_row(name: &str) -> String {
    format!("  {name}:\n    - name: X-Key\n      value: \"a{{{{zw}}}}b\"\n")
}

/// A context where `zw` is a zero width space, or plain text when `clean`.
fn zw(clean: bool) -> ContextOptions {
    ContextOptions::new().env_var("zw", if clean { "c" } else { "\u{200b}" })
}

const IN_VALUE: &str =
    "hidden character U+200B in the value of header \"X-Key\", from variable \"zw\"";
const IN_URL: &str = "hidden character U+200B in the URL, from variable \"zw\"";

fn lines(warnings: &[Warning]) -> Vec<String> {
    warnings.iter().map(ToString::to_string).collect()
}

fn sent_key(headers: &[(String, String)]) -> Option<&str> {
    (headers.iter())
        .find(|(name, _)| name.eq_ignore_ascii_case("x-key"))
        .map(|(_, value)| value.as_str())
}

#[tokio::test]
async fn a_websocket_target_carries_the_warning_and_the_handshake_is_unchanged() {
    let p = peer(Script::open(Then::Echo)).await;
    let url = format!("{}?q=a{{{{zw}}}}", p.ws("/ws"));
    let it = ws_item(ROOT, &url, &key_row("headers"), "", zw(false));
    let target = prepare_ws(&it.file, &it.ctx).expect("resolves");
    assert_eq!(lines(&target.warnings()), [IN_URL, IN_VALUE]);
    assert_eq!(sent_key(target.request().headers()), Some("a\u{200b}b"));
    let session = bounded(ws_exec(Auto).connect_ws(&target, WsOptions::new()))
        .await
        .expect("connects");
    assert!(target.request().url().ends_with("/ws?q=a%E2%80%8B"));
    let seen = p.seen.lines();
    // The peer shows a value that is not plain ASCII as `?`, so the character was not removed.
    assert!(seen.contains(&"x-key: ?".to_owned()), "{seen:?}");
    drop(session);

    let clean = ws_item(ROOT, &url, &key_row("headers"), "", zw(true));
    let target = prepare_ws(&clean.file, &clean.ctx).expect("resolves");
    assert_eq!(target.warnings(), []);
}

#[tokio::test]
async fn a_websocket_item_with_scripts_is_not_told_its_scripts_did_not_run() {
    let top = "runtime:\n  scripts:\n    - type: before-request\n      code: \"1\"\n";
    let it = ws_item(ROOT, "ws://127.0.0.1:9/ws", "", top, zw(true));
    let target = prepare_ws(&it.file, &it.ctx).expect("resolves");
    assert!(
        target
            .request()
            .warnings()
            .contains(&Warning::ScriptsNotRun)
    );
    assert_eq!(target.warnings(), []);
}

#[tokio::test]
async fn a_socketio_target_carries_the_warning_and_still_connects() {
    let server = sio_server().await;
    let it = sio_item(&server.http(), &key_row("headers"), "", zw(false));
    let target = prepare_sio(&it.file, &it.ctx).expect("resolves");
    assert_eq!(lines(&target.warnings()), [IN_VALUE]);
    assert_eq!(sent_key(target.request().headers()), Some("a\u{200b}b"));
    bounded(ws_exec(Auto).connect_sio(&target, WsOptions::new()))
        .await
        .expect("connects");

    let clean = sio_item(&server.http(), &key_row("headers"), "", zw(true));
    let target = prepare_sio(&clean.file, &clean.ctx).expect("resolves");
    assert_eq!(target.warnings(), []);
}

/// Runs the one gRPC item `g.yml` with `x-key` metadata from `zw` and `top` after its block.
async fn grpc_row(url: &str, clean: bool, top: &str) -> RequestResult {
    let yaml = grpc_item("g", 1, url, "/echo.Echo/Unary", &["{\"text\":\"hi\"}"], top)
        .replace("  message:\n", &(key_row("metadata") + "  message:\n"));
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("echo.proto", ECHO_PROTO),
        ("g.yml", &yaml),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, zw(clean)).expect("context");
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("resolves");
    let plan = c
        .plan_with(dir.path(), &PlanOptions::new().grpc(true))
        .expect("plan");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    let run = run(
        plan,
        ctx,
        exec,
        RunOptions::new(),
        CancelHandle::new(),
        Box::new(|_| {}),
    );
    let report = bounded(run).await;
    assert_eq!(report.results.len(), 1);
    let row = (*report.results[0]).clone();
    assert_eq!(target.warnings(), row.warnings);
    row
}

#[tokio::test]
async fn a_grpc_row_carries_the_warning_and_the_call_is_refused_as_before() {
    let s = grpc_server().await;
    // Text metadata is ASCII only, so the call is refused unsent; the warning says where from.
    let row = grpc_row(&s.url(false), false, "").await;
    assert_eq!(lines(&row.warnings), [IN_VALUE]);
    assert_eq!(row.outcome, Outcome::Errored);
    let error = row.error.as_ref().map(ToString::to_string);
    assert!(
        error.as_deref().is_some_and(|e| e.contains("x-key")),
        "{error:?}"
    );
    let carried = (s.seen.all().iter()).any(|headers| headers.contains_key("x-key"));
    assert!(!carried, "nothing with the value reached the server");

    let clean = grpc_row(&s.url(false), true, "").await;
    assert_eq!(clean.outcome, Outcome::Passed, "{:?}", clean.error);
    assert_eq!(clean.warnings, []);
}

#[tokio::test]
async fn a_grpc_row_that_passes_carries_its_other_send_time_warnings() {
    let s = grpc_server().await;
    let row = grpc_row(&s.url(false), true, "settings:\n  encodeUrl: false\n").await;
    assert_eq!(row.outcome, Outcome::Passed, "{:?}", row.error);
    assert_eq!(row.warnings, [Warning::EncodeUrlIgnored]);
    let sent = s.seen.all();
    let key = sent
        .iter()
        .filter_map(|headers| headers.get("x-key"))
        .next_back();
    assert_eq!(key.map(http::HeaderValue::as_bytes), Some("acb".as_bytes()));
}

/// Runs an MCP item with one saved call and an `X-Key` header from `zw`.
async fn mcp_rows(url: &str, clean: bool) -> Vec<Arc<RequestResult>> {
    let block = http_block(url) + &key_row("headers");
    let calls = [("sum", "add", r#"{"a": 1, "b": 2}"#), ("", "add", "{}")];
    let m = mcp_yaml("m", 1, &block, &calls, "");
    let plan = PlanOptions::new().mcp(McpPlan::new());
    let report = run_items(
        &[("m.yml", m)],
        &plan,
        RunOptions::new(),
        zw(clean),
        ExecOptions::new(),
        CancelHandle::new(),
    )
    .await;
    report.results
}

#[tokio::test]
async fn the_first_mcp_call_row_carries_the_session_warning() {
    let server = mcp_server(McpScript::default()).await;
    let rows = mcp_rows(&server.url, false).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(lines(&rows[0].warnings), [IN_VALUE], "{:?}", rows[0].error);
    assert_eq!(rows[1].warnings, [], "{:?}", rows[1].error);
    assert_eq!(rows[0].outcome, Outcome::Passed, "{:?}", rows[0].error);

    let clean = mcp_rows(&server.url, true).await;
    assert_eq!(clean.len(), 2);
    assert!(clean.iter().all(|row| row.warnings.is_empty()));
}

#[tokio::test]
async fn an_mcp_target_carries_the_warning_and_a_stdio_one_has_none() {
    let under = format!("  url: \"http://127.0.0.1:9/mcp\"\n{}", key_row("headers"));
    let it = mcp_item(ROOT, "http", &under, "", zw(false));
    let target = prepare_mcp(&it.file, &it.ctx, it.dir.path()).expect("resolves");
    assert_eq!(lines(&target.warnings()), [IN_VALUE]);
    let sent = target.request().expect("http").headers();
    assert_eq!(sent_key(sent), Some("a\u{200b}b"));

    let it = mcp_item(ROOT, "stdio", "  command: \"/bin/true\"\n", "", zw(false));
    let target = prepare_mcp(&it.file, &it.ctx, it.dir.path()).expect("resolves");
    assert_eq!(target.warnings(), []);
}
