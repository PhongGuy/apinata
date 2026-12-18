//! read_request shows an MCP request's own section and update_request writes it as the app's
//! editors do.

use crate::common;

use common::{ROOT, TestServer, request};
use serde_json::json;

pub const MCP_STDIO: &str = "info:\n  name: Local\n  type: mcp\n  seq: 5\n\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - server.js\n  cwd: tools\n  env:\n    - name: A\n      value: \"1\"\n  calls:\n    - title: sum\n      selected: true\n      tool: add\n      arguments: '{\"a\": 1}'\n      note: first\n    - title: echo\n      selected: false\n      tool: echo\n      arguments: '{}'\n      note: second\n";
/// An MCP item with the values an echo is most likely to disturb: a transport name outside the
/// two, a number among the args, a `cwd` that is not text, a call with one key, no settings
/// block, and one assertion.
const MCP_ODD: &str = "info:\n  name: Odd\n  type: mcp\n  seq: 6\n\nmcp:\n  transport: sse\n  command: node\n  args:\n    - server.js\n    - 3000\n  cwd: 5\n  calls:\n    - tool: add\n\nruntime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"0\"\n";
const MCP_HTTP: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 7\n\nmcp:\n  transport: http\n  url: http://127.0.0.1:9/mcp\n  headers:\n    - name: x-key\n      value: abc\n  auth: inherit\n";

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("local.yml", MCP_STDIO),
        ("odd.yml", MCP_ODD),
        ("tools.yml", MCP_HTTP),
        ("get.yml", &request("Get", 9, "GET", "http://127.0.0.1:9/")),
    ])
    .await
}

fn stdio_section() -> serde_json::Value {
    json!({
        "transport": "stdio", "command": "node", "args": ["server.js"], "cwd": "tools",
        "env": [{"name": "A", "value": "1", "enabled": true}],
        "settings": {"timeout_ms": 10000, "call_timeout_ms": 30000},
        "calls": [
            {"title": "sum", "selected": true, "tool": "add", "arguments": "{\"a\": 1}"},
            {"title": "echo", "selected": false, "tool": "echo", "arguments": "{}"}
        ]
    })
}

#[tokio::test]
async fn an_mcp_read_shows_its_section_and_other_kinds_do_not() {
    let server = start().await;
    let doc = server
        .ok("read_request", json!({"path": "local.yml"}))
        .await;
    assert_eq!(doc["mcp"], stdio_section());
    assert!(doc.get("notes").is_none(), "{doc}");
    let odd = server.ok("read_request", json!({"path": "odd.yml"})).await;
    assert_eq!(odd["mcp"]["transport"], json!(null), "{odd}");
    assert_eq!(odd["mcp"]["cwd"], json!(null), "{odd}");
    assert_eq!(odd["mcp"]["args"], json!(["server.js", "3000"]), "{odd}");
    assert_eq!(
        odd["mcp"]["calls"],
        json!([{"title": "", "selected": false, "tool": "add", "arguments": ""}])
    );
    assert_eq!(odd["assertions"][0]["expression"], "res.status", "{odd}");
    let tools = server
        .ok("read_request", json!({"path": "tools.yml"}))
        .await;
    assert_eq!(tools["mcp"]["transport"], "http");
    assert_eq!(tools["mcp"]["command"], "");
    assert_eq!(tools["url"], "http://127.0.0.1:9/mcp");
    assert_eq!(tools["headers"][0]["name"], "x-key");
    let http = server.ok("read_request", json!({"path": "get.yml"})).await;
    assert!(http.get("mcp").is_none(), "{http}");
}
