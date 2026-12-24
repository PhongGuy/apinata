//! MCP items on disk for the MCP tests.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, GlobalProxy, McpError,
    McpEventKind, McpOptions, McpSession, NetworkSettings, PlanOptions, RequestFile, RunOptions,
    RunReport, VarContext, prepare_mcp, run,
};
use tempfile::TempDir;

use crate::common::bounded;
use crate::common::mcp_server::McpSeen;
use crate::common::{ROOT, request, write_tree};

/// An MCP item `m.yml` in a collection whose root file is `root`, with its context; `dir`
/// keeps the files alive and is the collection root.
pub struct McpItem {
    pub dir: TempDir,
    pub file: RequestFile,
    pub ctx: VarContext,
}

/// Writes `root` and an MCP item with `transport`, the `under` lines under `mcp:` after it, and
/// the `top` lines at the top level.
pub fn mcp_item(
    root: &str,
    transport: &str,
    under: &str,
    top: &str,
    options: ContextOptions,
) -> McpItem {
    let text =
        format!("info:\n  name: m\n  type: mcp\nmcp:\n  transport: {transport}\n{under}{top}");
    let dir = write_tree(&[("opencollection.yml", root), ("m.yml", &text)]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, options).expect("context");
    let file = request(&c, "m.yml").clone();
    McpItem { dir, file, ctx }
}

/// An HTTP MCP item at `url` in the plain collection, with extra `under` and `top` lines.
pub fn http_item(url: &str, under: &str, top: &str) -> McpItem {
    let under = format!("  url: \"{url}\"\n{under}");
    mcp_item(ROOT, "http", &under, top, ContextOptions::new())
}

/// An executor with the system proxy off, as the other session tests use.
pub fn mcp_exec() -> Executor {
    let network = NetworkSettings::new().proxy(GlobalProxy::Off);
    Executor::new(ExecOptions::new().network(network)).expect("executor")
}

/// Prepares `item` and connects it through `exec` with default options, bounded.
pub async fn connect(item: &McpItem, exec: &Executor) -> Result<McpSession, McpError> {
    let target = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    bounded(exec.connect_mcp(&target, McpOptions::new())).await
}

/// Connects `item` to a running fixture, failing the test if it does not connect.
pub async fn open(item: &McpItem) -> McpSession {
    match connect(item, &mcp_exec()).await {
        Ok(session) => session,
        Err(e) => panic!("connect failed: {e}"),
    }
}

/// Drives `pending` until the fixture's handler is waiting on it, then drops it unanswered.
/// Waiting on the server, not the client log, keeps the cancel from overtaking the request:
/// over HTTP they are separate POSTs, and a server ignores a cancel for an id it has not seen.
pub async fn drop_once_waiting<F: Future>(seen: &McpSeen, pending: F) {
    let before = seen.waiting.load(Ordering::SeqCst);
    let mut pending = Box::pin(pending);
    bounded(async {
        while seen.waiting.load(Ordering::SeqCst) == before {
            tokio::select! {
                biased;
                _ = &mut pending => panic!("the request answered before it was dropped"),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await;
    drop(pending);
}

/// Waits until the fixture saw a request cancelled, then checks the log sent that cancel with
/// the reason rmcp gives an abandoned request.
pub async fn saw_cancel(s: &McpSession, seen: &McpSeen) {
    bounded(async {
        while !seen.cancelled.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let cancelled = McpEventKind::Sent {
        method: Some("notifications/cancelled".to_owned()),
    };
    let events = s.events_since(0).events;
    let row = events
        .iter()
        .find(|e| e.kind == cancelled)
        .expect("a sent cancel row");
    assert!(
        row.data.contains("request abandoned by the caller"),
        "{}",
        row.data
    );
}

/// `"mcp:\n  transport: http\n  url: \"<url>\"\n"`.
pub fn http_block(url: &str) -> String {
    format!("mcp:\n  transport: http\n  url: \"{url}\"\n")
}

/// `"  calls:\n"` and one entry per (title, tool, arguments), each a JSON-quoted string with
/// `selected: false`; empty for no calls.
pub fn calls_yaml(calls: &[(&str, &str, &str)]) -> String {
    if calls.is_empty() {
        return String::new();
    }
    let quote = |text: &str| serde_json::to_string(text).expect("quote");
    let mut text = String::from("  calls:\n");
    for (title, tool, arguments) in calls {
        text.push_str(&format!(
            "    - title: {}\n      selected: false\n      tool: {}\n      arguments: {}\n",
            quote(title),
            quote(tool),
            quote(arguments)
        ));
    }
    text
}

/// An MCP item: `info` (name, type mcp, seq), then `block`, `calls_yaml(calls)` and `top`.
pub fn mcp_yaml(
    name: &str,
    seq: u32,
    block: &str,
    calls: &[(&str, &str, &str)],
    top: &str,
) -> String {
    format!(
        "info:\n  name: {name}\n  type: mcp\n  seq: {seq}\n{block}{}{top}",
        calls_yaml(calls)
    )
}

/// Writes `ROOT` and `files`, plans the root with `plan` and runs it under `opts` and `ctx` on
/// an executor built from `exec` with the system proxy off, bounded to 60 s.
pub async fn run_items(
    files: &[(&str, String)],
    plan: &PlanOptions,
    opts: RunOptions,
    ctx: ContextOptions,
    exec: ExecOptions,
    cancel: CancelHandle,
) -> RunReport {
    let mut all: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    all.extend(files.iter().map(|(f, y)| (*f, y.as_str())));
    let dir = write_tree(&all);
    let c = Collection::open(dir.path()).expect("opens");
    let planned = c.plan_with(dir.path(), plan).expect("plan");
    let ctx = VarContext::new(&c, ctx).expect("context");
    let network = NetworkSettings::new().proxy(GlobalProxy::Off);
    let exec = Arc::new(Executor::new(exec.network(network)).expect("executor"));
    bounded(run(planned, ctx, exec, opts, cancel, Box::new(|_| {}))).await
}

/// A server's answer to the initialize request `id`, picking protocol `version`.
pub fn initialize_reply(id: &serde_json::Value, version: &str) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {
        "protocolVersion": version,
        "capabilities": {},
        "serverInfo": {"name": "t", "version": "0"},
    }})
}
