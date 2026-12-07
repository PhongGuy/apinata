//! MCP items on disk for the MCP tests.

use apinata_core::{Collection, ContextOptions, RequestFile, VarContext};
use tempfile::TempDir;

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
