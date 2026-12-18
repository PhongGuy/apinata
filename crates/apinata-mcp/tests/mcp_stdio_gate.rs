//! A stdio command line written through the server: the note update_request gives, and the
//! proof that it is never started here and reaches the app's question unaltered.

use crate::common::{ROOT, TestServer, request};
use crate::session_echo::{echo_of, stamp};
use crate::update_mcp::MCP_STDIO;

use serde_json::{Value, json};

pub const NOTE: &str = "This request starts a local command. The Apinata app shows the user the command line and asks before running it; this server never runs it, so mcp_call and run_folder leave it unstarted.";
const MCP_HTTP: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 7\n\nmcp:\n  transport: http\n  url: http://127.0.0.1:9/mcp\n  auth: inherit\n";

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("local.yml", MCP_STDIO),
        ("tools.yml", MCP_HTTP),
        ("get.yml", &request("Get", 9, "GET", "http://127.0.0.1:9/")),
    ])
    .await
}

/// The update result after `change` is made to an echo of `rel`'s read.
async fn updated(server: &TestServer, rel: &str, change: impl FnOnce(&mut Value)) -> Value {
    let mut doc = echo_of(server, rel).await;
    change(&mut doc);
    server.ok("update_request", doc).await
}

#[tokio::test]
async fn each_change_to_the_command_line_is_noted() {
    let changes: [(&str, fn(&mut Value)); 5] = [
        ("command", |d| d["mcp"]["command"] = json!("deno")),
        ("args", |d| d["mcp"]["args"] = json!(["other.js"])),
        ("cwd", |d| d["mcp"]["cwd"] = json!(null)),
        ("env value", |d| d["mcp"]["env"][0]["value"] = json!("2")),
        (
            "env row",
            |d| d["mcp"]["env"] = json!([{"name": "NODE_OPTIONS", "value": "x", "enabled": true}]),
        ),
    ];
    for (what, change) in changes {
        let server = start().await;
        let saved = updated(&server, "local.yml", change).await;
        assert_eq!(saved["notes"], json!([NOTE]), "{what}");
    }
}

#[tokio::test]
async fn an_edit_that_leaves_the_command_line_alone_has_no_note() {
    let server = start().await;
    let quiet: [(&str, fn(&mut Value)); 4] = [
        ("nothing", |_| {}),
        ("docs", |d| d["docs"] = json!("about")),
        ("calls", |d| d["mcp"]["calls"] = json!([])),
        ("settings", |d| {
            d["mcp"]["settings"]["timeout_ms"] = json!(5)
        }),
    ];
    for (what, change) in quiet {
        let saved = updated(&server, "local.yml", change).await;
        assert!(saved.get("notes").is_none(), "{what}: {saved}");
    }
    let saved = updated(&server, "get.yml", |d| d["docs"] = json!("about")).await;
    assert!(saved.get("notes").is_none(), "{saved}");
    let read = server
        .ok("read_request", json!({"path": "local.yml"}))
        .await;
    assert!(read.get("notes").is_none(), "{read}");
}

#[tokio::test]
async fn a_switch_to_stdio_is_noted_and_a_switch_away_is_not() {
    let server = start().await;
    let saved = updated(&server, "tools.yml", |d| {
        d["mcp"]["transport"] = json!("stdio");
        d["mcp"]["command"] = json!("node");
    })
    .await;
    assert_eq!(saved["notes"], json!([NOTE]));
    let saved = updated(&server, "local.yml", |d| {
        d["mcp"]["transport"] = json!("http")
    })
    .await;
    assert!(saved.get("notes").is_none(), "{saved}");
}

#[tokio::test]
async fn a_new_request_given_a_command_is_noted_and_its_result_echoes() {
    let server = start().await;
    let made = server
        .ok(
            "create_request",
            json!({"parent": "", "name": "Fresh", "kind": "mcp"}),
        )
        .await;
    assert_eq!(made, json!({"path": "Fresh.yml"}));
    let mut saved = updated(&server, "Fresh.yml", |d| {
        d["mcp"]["command"] = json!("node")
    })
    .await;
    assert_eq!(saved["notes"], json!([NOTE]));
    // The result, note included, is accepted back and changes nothing.
    let before = stamp(&server, "Fresh.yml");
    saved["path"] = json!("Fresh.yml");
    let again = server.ok("update_request", saved).await;
    assert!(again.get("notes").is_none(), "{again}");
    assert_eq!(stamp(&server, "Fresh.yml"), before);
}
