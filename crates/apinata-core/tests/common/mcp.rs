//! MCP items on disk for the MCP tests.

use apinata_core::{
    Collection, ContextOptions, ExecOptions, Executor, GlobalProxy, McpError, McpOptions,
    McpSession, NetworkSettings, RequestFile, VarContext, prepare_mcp,
};
use tempfile::TempDir;

use crate::common::bounded;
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
