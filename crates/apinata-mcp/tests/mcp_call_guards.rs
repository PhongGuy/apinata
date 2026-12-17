//! `mcp_call`'s guards before anything connects: stdio and other kinds refused up front,
//! the Host header checked as run_folder checks it, and scripts run only as approved.

use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, TestServer, request};
use crate::run_folder_mcp::mcp_item;

use serde_json::json;

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);
const FRONTED: &str = "  headers:\n    - name: Host\n      value: other.test\n";
const TESTED: &str = "test('t', () => expect(1).to.equal(1))";

fn nothing_connected(s: &crate::common::mcp_server::McpServer) {
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

#[tokio::test]
async fn a_stdio_item_or_another_kind_is_refused_and_never_started() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("spawned");
    let local = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 1\nmcp:\n  transport: stdio\n  command: touch\n  args:\n    - '{}'\n",
        marker.display()
    );
    let a = request("a", 2, "GET", "http://127.0.0.1:9/a");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("local.yml", &local),
        ("a.yml", &a),
    ])
    .await;
    let e = server
        .err("mcp_call", json!({"path": "local.yml", "tool": "add"}))
        .await;
    assert_eq!(
        e,
        "`local.yml` is an MCP request that runs a local command; it is not run here; nothing was started"
    );
    let e = server
        .err("mcp_call", json!({"path": "a.yml", "tool": "add"}))
        .await;
    assert_eq!(
        e,
        "`a.yml` is not an MCP request; mcp_call calls MCP requests only; nothing was sent"
    );
    assert!(!marker.exists(), "the command ran");
}

#[tokio::test]
async fn a_host_header_naming_another_host_is_refused_before_anything_connects() {
    let s = mcp_server(McpScript::default()).await;
    let m = mcp_item("m", 1, &s.url, FRONTED, &[SUM], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let e = server
        .err("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert_eq!(
        e,
        "`m.yml`: the Host header `other.test` differs from the URL's host; nothing was sent"
    );
    nothing_connected(&s);
}

#[tokio::test]
async fn a_secret_in_a_fronted_host_header_is_masked_in_the_refusal() {
    const SECRET: &str = "Front-Secret-77";
    let s = mcp_server(McpScript::default()).await;
    let under = "  headers:\n    - name: Host\n      value: \"{{front}}\"\n";
    let m = mcp_item("m", 1, &s.url, under, &[], "");
    let env = "name: dev\nvariables:\n  - name: front\n    secret: true\n";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("m.yml", &m),
        ("environments/dev.yml", env),
    ])
    .await;
    server.set_secret("dev", "front", SECRET);
    let args = json!({"path": "m.yml", "environment": "dev", "tool": "add"});
    let e = server.err("mcp_call", args).await;
    assert!(e.contains("differs from the URL's host"), "{e}");
    assert!(!e.contains(SECRET), "{e}");
    nothing_connected(&s);
}

#[tokio::test]
async fn a_scripted_items_host_header_is_judged_at_connect() {
    const CONNECT: &str = "bru.setVar('picked', 1)";
    let s = mcp_server(McpScript::default()).await;
    let top = format!(
        "runtime:\n  scripts:\n    - type: mcp:before-connect\n      code: \"{CONNECT}\"\n"
    );
    let m = mcp_item("m", 1, &s.url, FRONTED, &[SUM], &top);
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    server.approve_scripts(&[CONNECT]);
    let r = server
        .ok("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert_eq!(r["item"]["outcome"], "errored", "{r}");
    assert_eq!(
        r["item"]["error"],
        "the Host header differs from the URL's host; nothing was sent"
    );
    nothing_connected(&s);
}

#[tokio::test]
async fn scripts_run_only_once_approved_and_skip_scripts_lists_them_skipped() {
    let s = mcp_server(McpScript::default()).await;
    let top = format!("runtime:\n  scripts:\n    - type: tests\n      code: \"{TESTED}\"\n");
    let m = mcp_item("m", 1, &s.url, "", &[SUM], &top);
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let e = server
        .err("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert_eq!(
        e,
        "scripts need approval in the Apinata app; retry after the user approves. Nothing was sent; set skip_scripts to send without them."
    );
    assert_eq!(server.inbox().pending_scripts().expect("inbox").len(), 1);
    nothing_connected(&s);
    let r = server
        .ok(
            "mcp_call",
            json!({"path": "m.yml", "call": 0, "skip_scripts": true}),
        )
        .await;
    assert_eq!(r["item"]["tests"][0]["status"], "skipped", "{r}");
    server.approve_scripts(&[TESTED]);
    let r = server
        .ok("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert_eq!(r["item"]["tests"][0]["name"], "t", "{r}");
    assert_eq!(r["item"]["tests"][0]["status"], "pass", "{r}");
}

#[tokio::test]
async fn an_approved_after_close_script_runs_after_the_call() {
    const CLOSED: &str = "test('closed', () => expect(bru.mcp.session.calls.length).to.equal(1))";
    let s = mcp_server(McpScript::default()).await;
    let top =
        format!("runtime:\n  scripts:\n    - type: mcp:after-close\n      code: \"{CLOSED}\"\n");
    let m = mcp_item("m", 1, &s.url, "", &[], &top);
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    server.approve_scripts(&[CLOSED]);
    let args = json!({"path": "m.yml", "tool": "add", "arguments": {"a": 1, "b": 1}});
    let r = server.ok("mcp_call", args).await;
    let closed: Vec<_> = (r["item"]["tests"].as_array().expect("tests").iter())
        .filter(|t| t["phase"] == "after-close")
        .map(|t| (t["name"].clone(), t["status"].clone()))
        .collect();
    assert_eq!(closed, [(json!("closed"), json!("pass"))], "{r}");
}

#[tokio::test]
async fn a_refused_token_host_fails_the_call_as_run_folder_reports_it() {
    const CLIENT_SECRET: &str = "cs-5e1d-SECRET";
    let s = mcp_server(McpScript::default()).await;
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"https://auth.example.test/token\"\n    credentials:\n      clientId: app\n      clientSecret: {CLIENT_SECRET}\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    );
    let m = mcp_item("m", 1, &s.url, &auth, &[SUM], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let ran = server.err("run_folder", json!({"path": ""})).await;
    let e = server
        .err("mcp_call", json!({"path": "m.yml", "call": 0}))
        .await;
    assert_eq!(e, ran);
    assert!(e.contains("`auth.example.test`"), "{e}");
    assert!(!e.contains(CLIENT_SECRET), "{e}");
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].host, "auth.example.test");
    nothing_connected(&s);
}
