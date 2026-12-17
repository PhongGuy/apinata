//! `run_folder` over MCP items: one row per saved call on one session, stdio items skipped
//! unstarted, an untrusted host filed once, and the Host header checked before and during
//! the run.

use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, TestServer, request};

use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

/// An HTTP MCP item at `url`: `under` joins the `mcp` block after the URL, then the saved
/// `calls` (title, tool, JSON arguments), then `top` at the root.
pub fn mcp_item(
    name: &str,
    seq: u32,
    url: &str,
    under: &str,
    calls: &[(&str, &str, &str)],
    top: &str,
) -> String {
    let quote = |text: &str| serde_json::to_string(text).expect("quote");
    let mut text = format!(
        "info:\n  name: {name}\n  type: mcp\n  seq: {seq}\nmcp:\n  transport: http\n  url: \"{url}\"\n{under}"
    );
    if !calls.is_empty() {
        text.push_str("  calls:\n");
        for (title, tool, arguments) in calls {
            text.push_str(&format!(
                "    - title: {}\n      selected: false\n      tool: {}\n      arguments: {}\n",
                quote(title),
                quote(tool),
                quote(arguments)
            ));
        }
    }
    text.push_str(top);
    text
}

/// The `results` array of a run.
fn rows(r: &Value) -> &Vec<Value> {
    r["results"].as_array().expect("results")
}

#[tokio::test]
async fn each_saved_call_runs_as_its_own_row() {
    let s = mcp_server(McpScript::default()).await;
    let m = mcp_item("m", 1, &s.url, "", &[SUM, SUM, ("oops", "fail", "")], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert!(r.get("skipped_files").is_none(), "{r}");
    assert_eq!(r["summary"]["requests"], 3, "{r}");
    let outcomes: Vec<&str> = rows(&r)
        .iter()
        .map(|i| i["outcome"].as_str().expect("an outcome"))
        .collect();
    assert_eq!(outcomes, ["passed", "passed", "failed"], "{r}");
    for row in rows(&r) {
        assert_eq!(row["path"], "m.yml");
        assert_eq!(row["error"], Value::Null, "{row}");
    }
    assert_eq!(s.seen.tool_lists.load(Ordering::SeqCst), 1, "one session");
}

#[tokio::test]
async fn a_stdio_item_is_skipped_and_never_started() {
    let s = mcp_server(McpScript::default()).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("spawned");
    let local = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 1\nmcp:\n  transport: stdio\n  command: touch\n  args:\n    - '{}'\n  calls:\n    - title: \"t\"\n      selected: false\n      tool: \"add\"\n      arguments: \"{{}}\"\n",
        marker.display()
    );
    let m = mcp_item("m", 2, &s.url, "", &[SUM], "");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("local.yml", &local),
        ("m.yml", &m),
    ])
    .await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r).len(), 1, "{r}");
    assert_eq!(rows(&r)[0]["path"], "m.yml");
    let skipped: Vec<&str> = r["skipped_files"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|s| s.as_str().expect("a skip note"))
        .collect();
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert!(
        skipped[0].contains("local.yml")
            && skipped[0].contains("it runs a local command, which this run does not allow"),
        "{skipped:?}"
    );
    assert!(!marker.exists(), "the command ran");
}

#[tokio::test]
async fn an_untrusted_host_is_filed_once_and_every_row_says_so() {
    let m = mcp_item("m", 1, "http://api.example.com:9/mcp", "", &[SUM, SUM], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r).len(), 2, "{r}");
    for row in rows(&r) {
        assert_eq!(row["outcome"], "errored", "{row}");
        let e = row["error"].as_str().expect("an error");
        assert!(e.contains("`api.example.com`"), "{e}");
        assert!(
            e.contains("Approval requested in the Apinata app; retry after the user approves."),
            "{e}"
        );
        assert!(!e.contains("dismissed"), "{e}");
    }
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(
        (pending[0].host.as_str(), pending[0].request.as_str()),
        ("api.example.com", "m.yml")
    );
}

#[tokio::test]
async fn each_mcp_row_reports_its_call_and_other_rows_do_not() {
    let s = mcp_server(McpScript::default()).await;
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&api)
        .await;
    let a = request("a", 1, "GET", &format!("{}/a", api.uri()));
    let m = mcp_item("m", 2, &s.url, "", &[SUM, SUM, ("oops", "fail", "")], "");
    let server =
        TestServer::start(&[("opencollection.yml", ROOT), ("a.yml", &a), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r).len(), 4, "{r}");
    assert!(rows(&r)[0].get("mcp").is_none(), "{r}");
    let calls: Vec<(Value, Value, Value, Value)> = rows(&r)[1..]
        .iter()
        .map(|row| {
            let d = &row["mcp"];
            (
                d["call"].clone(),
                d["title"].clone(),
                d["tool"].clone(),
                d["is_error"].clone(),
            )
        })
        .collect();
    assert_eq!(
        calls,
        [
            (json!(0), json!("sum"), json!("add"), json!(false)),
            (json!(1), json!("sum"), json!("add"), json!(false)),
            (json!(2), json!("oops"), json!("fail"), json!(true)),
        ],
        "{r}"
    );
    for row in &rows(&r)[1..] {
        assert!(row["mcp"]["duration_ms"].is_u64(), "{row}");
    }
}

#[tokio::test]
async fn a_row_with_no_answer_reports_its_call_without_a_result() {
    let m = mcp_item("m", 1, "http://api.example.com:9/mcp", "", &[SUM], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(
        rows(&r)[0]["mcp"],
        json!({"call": 0, "title": "sum", "tool": "add", "is_error": null, "duration_ms": null}),
        "{r}"
    );
}

#[tokio::test]
async fn the_tool_description_tells_an_agent_about_mcp_items() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "run_folder")
        .expect("run_folder");
    let text = tool.description.as_deref().expect("a description");
    for words in [
        "MCP items over HTTP",
        "`mcp` (call, title, tool, is_error, duration_ms)",
        "never started",
    ] {
        assert!(text.contains(words), "{words}: {text}");
    }
}

/// A runtime capture of `name` from `expression` after the response.
fn action(name: &str, expression: &str) -> String {
    format!(
        "    - type: set-variable\n      phase: after-response\n      selector:\n        expression: {expression}\n        method: jsonq\n      variable:\n        name: {name}\n        scope: runtime\n"
    )
}

#[tokio::test]
async fn a_host_header_naming_another_host_refuses_the_run_before_anything_connects() {
    let s = mcp_server(McpScript::default()).await;
    let under = "  headers:\n    - name: Host\n      value: other.test\n";
    let m = mcp_item("m", 1, &s.url, under, &[SUM], "");
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let e = server.err("run_folder", json!({"path": ""})).await;
    assert_eq!(
        e,
        "`m.yml`: the Host header `other.test` differs from the URL's host; nothing was sent"
    );
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

#[tokio::test]
async fn a_secret_in_a_fronted_host_header_is_masked_in_the_refusal() {
    const SECRET: &str = "Front-Secret-77";
    let s = mcp_server(McpScript::default()).await;
    let under = "  headers:\n    - name: Host\n      value: \"{{front}}\"\n";
    let m = mcp_item("m", 1, &s.url, under, &[SUM], "");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("m.yml", &m),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: front\n    secret: true\n",
        ),
    ])
    .await;
    server.set_secret("dev", "front", SECRET);
    let e = server
        .err("run_folder", json!({"path": "", "environment": "dev"}))
        .await;
    assert!(e.contains("differs from the URL's host"), "{e}");
    assert!(!e.contains(SECRET), "{e}");
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

#[tokio::test]
async fn a_host_header_a_capture_changes_is_refused_at_connect() {
    let s = mcp_server(McpScript::default()).await;
    let api = MockServer::start().await;
    Mock::given(path("/login"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw("{\"token\":\"abc\"}", "application/json"),
        )
        .mount(&api)
        .await;
    // `h` starts as the server's own authority, so the pre-run check passes; login then
    // captures `abc` into it.
    let host = s
        .url
        .trim_start_matches("http://")
        .trim_end_matches("/mcp")
        .to_owned();
    let login = format!(
        "info:\n  name: login\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{}/login\"\nruntime:\n  actions:\n{}",
        api.uri(),
        action("h", "res.body.token")
    );
    let under = "  headers:\n    - name: Host\n      value: \"{{h}}\"\n";
    let m = mcp_item("m", 2, &s.url, under, &[SUM], "");
    let env = format!("name: dev\nvariables:\n  - name: h\n    value: \"{host}\"\n");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("login.yml", &login),
        ("m.yml", &m),
        ("environments/dev.yml", &env),
    ])
    .await;
    let r = server
        .ok("run_folder", json!({"path": "", "environment": "dev"}))
        .await;
    assert_eq!(rows(&r)[0]["outcome"], "passed", "{r}");
    assert_eq!(rows(&r)[1]["outcome"], "errored", "{r}");
    assert_eq!(
        rows(&r)[1]["error"],
        "the Host header differs from the URL's host; nothing was sent"
    );
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

const TOKEN: &str = "tok-mcp-91";
const CODE: &str = "bru.setVar('x', 1)";

#[tokio::test]
async fn an_inherited_oauth2_token_is_fetched_before_the_run_and_sent() {
    let s = mcp_server(McpScript::default()).await;
    let provider = MockServer::start().await;
    let body = json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&provider)
        .await;
    let root = format!(
        "{ROOT}request:\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs-1\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        provider.uri()
    );
    // A before-request script must not stop the token being fetched before the run.
    let top = format!(
        "runtime:\n  scripts:\n    - type: before-request\n      code: \"{CODE}\"\n  assertions:\n    - expression: res.body.content[0].text\n      operator: eq\n      value: \"Bearer {TOKEN}\"\n"
    );
    let m = mcp_item(
        "m",
        1,
        &s.url,
        "  auth: inherit\n",
        &[("who", "whoami", "")],
        &top,
    );
    let server = TestServer::start(&[("opencollection.yml", &root), ("m.yml", &m)]).await;
    server.approve_scripts(&[CODE]);
    let r = server.ok("run_folder", json!({"path": ""})).await;
    let row = &rows(&r)[0];
    assert_eq!(row["outcome"], "passed", "{r}");
    assert_eq!(
        r["summary"]["unverified"], 0,
        "the assertion was skipped: {r}"
    );
    let warnings = row["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|w| w == "before-request scripts don't run on MCP calls"),
        "{row}"
    );
    assert!(!r.to_string().contains(TOKEN), "{r}");
    let fetched = provider.received_requests().await.expect("recorded");
    assert_eq!(fetched.len(), 1);
}

/// An echo server for the HTTP item beside the MCP item in a parallel run.
async fn http_ok() -> MockServer {
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&api)
        .await;
    api
}

/// The one skip note of a parallel run, which must name `m.yml` and the sequential-only rule.
fn assert_mcp_skipped_in_parallel(r: &Value) {
    let skipped = r["skipped_files"].as_array().expect("skipped_files");
    assert_eq!(skipped.len(), 1, "{r}");
    let note = skipped[0].as_str().expect("a skip note");
    assert!(note.contains("m.yml"), "{note}");
    assert!(
        note.contains("MCP requests run only in sequential runs"),
        "{note}"
    );
}

#[tokio::test]
async fn a_parallel_run_skips_a_fronted_mcp_item_without_refusing_the_run() {
    let s = mcp_server(McpScript::default()).await;
    let api = http_ok().await;
    let under = "  headers:\n    - name: Host\n      value: other.test\n";
    let m = mcp_item("m", 2, &s.url, under, &[SUM], "");
    let get = request("get", 1, "GET", &format!("{}/ok", api.uri()));
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("get.yml", &get),
        ("m.yml", &m),
    ])
    .await;
    let r = server
        .ok("run_folder", json!({"path": "", "parallel": 2}))
        .await;
    assert_eq!(rows(&r).len(), 1, "{r}");
    assert_eq!(rows(&r)[0]["path"], "get.yml", "{r}");
    assert_eq!(rows(&r)[0]["outcome"], "passed", "{r}");
    assert_mcp_skipped_in_parallel(&r);
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

#[tokio::test]
async fn a_parallel_run_fetches_no_token_for_a_skipped_mcp_item() {
    let s = mcp_server(McpScript::default()).await;
    let api = http_ok().await;
    let provider = MockServer::start().await;
    let body = json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&provider)
        .await;
    let root = format!(
        "{ROOT}request:\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs-1\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        provider.uri()
    );
    let m = mcp_item(
        "m",
        2,
        &s.url,
        "  auth: inherit\n",
        &[("who", "whoami", "")],
        "",
    );
    // The HTTP item opts out of the collection's OAuth 2.0, so only the MCP item could ask.
    let get = format!(
        "{}  auth: none\n",
        request("get", 1, "GET", &format!("{}/ok", api.uri()))
    );
    let server = TestServer::start(&[
        ("opencollection.yml", &root),
        ("get.yml", &get),
        ("m.yml", &m),
    ])
    .await;
    let r = server
        .ok("run_folder", json!({"path": "", "parallel": 2}))
        .await;
    assert_eq!(rows(&r).len(), 1, "{r}");
    assert_eq!(rows(&r)[0]["outcome"], "passed", "{r}");
    assert_mcp_skipped_in_parallel(&r);
    let fetched = provider.received_requests().await.expect("recorded");
    assert!(fetched.is_empty(), "a token was fetched: {fetched:?}");
}

const CONNECT: &str = "bru.setVar('picked', 1)";

/// `runtime.scripts` with one before-connect entry holding `code`, double-quoted.
fn before_connect(code: &str) -> String {
    format!("runtime:\n  scripts:\n    - type: mcp:before-connect\n      code: \"{code}\"\n")
}

#[tokio::test]
async fn a_scripted_items_host_header_is_judged_at_connect_not_before_the_run() {
    let s = mcp_server(McpScript::default()).await;
    let under = "  headers:\n    - name: Host\n      value: other.test\n";
    let m = mcp_item("m", 1, &s.url, under, &[SUM], &before_connect(CONNECT));
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    server.approve_scripts(&[CONNECT]);
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r)[0]["outcome"], "errored", "{r}");
    assert_eq!(
        rows(&r)[0]["error"],
        "the Host header differs from the URL's host; nothing was sent"
    );
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

#[tokio::test]
async fn a_scripted_items_token_is_fetched_at_setup_with_what_the_script_set() {
    let s = mcp_server(McpScript::default()).await;
    let provider = MockServer::start().await;
    let body = json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&provider)
        .await;
    let root = format!(
        "{ROOT}request:\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{{{{tokenUrl}}}}\"\n    credentials:\n      clientId: app\n      clientSecret: cs-1\n    scope: read\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    );
    let code = format!("bru.setVar('tokenUrl', '{}/token')", provider.uri());
    let top = format!(
        "{}  assertions:\n    - expression: res.body.content[0].text\n      operator: eq\n      value: \"Bearer {TOKEN}\"\n",
        before_connect(&code)
    );
    let m = mcp_item(
        "m",
        1,
        &s.url,
        "  auth: inherit\n",
        &[("who", "whoami", "")],
        &top,
    );
    let server = TestServer::start(&[("opencollection.yml", &root), ("m.yml", &m)]).await;
    server.approve_scripts(&[&code]);
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r)[0]["outcome"], "passed", "{r}");
    assert!(!r.to_string().contains(TOKEN), "{r}");
    let fetched = provider.received_requests().await.expect("recorded");
    assert_eq!(fetched.len(), 1);
}

/// Only before-connect makes an MCP item scripted: an after-close script runs after the
/// session, so the item's Host header is still checked up front.
#[tokio::test]
async fn an_item_with_only_an_after_close_script_is_host_checked_before_the_run() {
    let s = mcp_server(McpScript::default()).await;
    let under = "  headers:\n    - name: Host\n      value: other.test\n";
    let top =
        format!("runtime:\n  scripts:\n    - type: mcp:after-close\n      code: \"{CONNECT}\"\n");
    let m = mcp_item("m", 1, &s.url, under, &[SUM], &top);
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    server.approve_scripts(&[CONNECT]);
    let e = server.err("run_folder", json!({"path": ""})).await;
    assert_eq!(
        e,
        "`m.yml`: the Host header `other.test` differs from the URL's host; nothing was sent"
    );
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}

const NAMED_TEST: &str =
    "test(bru.mcp.response.result.content[0].text, () => expect(1).to.equal(2))";

// One MCP file run alone gives its call's test results. `whoami` (a listed fixture tool)
// echoes the Authorization header, so the secret lands in the test's name and must be masked.
#[tokio::test]
async fn run_folder_on_one_mcp_file_reports_its_tests_and_masks_secrets() {
    const SECRET: &str = "Echo-Secret-31";
    let s = mcp_server(McpScript::default()).await;
    let under = "  headers:\n    - name: Authorization\n      value: \"Bearer {{tok}}\"\n";
    let top = format!("runtime:\n  scripts:\n    - type: tests\n      code: \"{NAMED_TEST}\"\n");
    let m = mcp_item("m", 1, &s.url, under, &[("who", "whoami", "")], &top);
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("m.yml", &m),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: tok\n    secret: true\n",
        ),
    ])
    .await;
    server.set_secret("dev", "tok", SECRET);
    server.approve_scripts(&[NAMED_TEST]);
    let r = server
        .ok("run_folder", json!({"path": "m.yml", "environment": "dev"}))
        .await;
    let row = &rows(&r)[0];
    assert_eq!(row["error"], serde_json::Value::Null, "{row}");
    assert_eq!(row["outcome"], "failed", "{r}");
    assert_eq!(row["tests"][0]["status"], "fail", "{row}");
    let name = row["tests"][0]["name"].as_str().unwrap_or_default();
    assert!(
        name.starts_with("Bearer "),
        "the header was not echoed: {row}"
    );
    assert_eq!(row["mcp"]["title"], "who", "{row}");
    assert!(!r.to_string().contains(SECRET), "{r}");
}

#[tokio::test]
async fn skip_scripts_lists_an_mcp_calls_tests_script_as_skipped() {
    let s = mcp_server(McpScript::default()).await;
    let top = "runtime:\n  scripts:\n    - type: tests\n      code: \"test('t', () => {})\"\n";
    let m = mcp_item("m", 1, &s.url, "", &[SUM], top);
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    let r = server
        .ok("run_folder", json!({"path": "", "skip_scripts": true}))
        .await;
    let row = &rows(&r)[0];
    assert_eq!(row["outcome"], "passed", "{r}");
    assert_eq!(row["tests"].as_array().map(Vec::len), Some(1), "{row}");
    assert_eq!(row["tests"][0]["name"], "this request's tests", "{row}");
    assert_eq!(row["tests"][0]["status"], "skipped", "{row}");
    assert_eq!(row["tests"][0]["message"], "scripts are off", "{row}");
    assert!(server.inbox().pending_scripts().expect("inbox").is_empty());
}

#[tokio::test]
async fn a_before_connect_skip_says_a_script_skipped_the_row() {
    const SKIP: &str = "bru.runner.skipRequest()";
    let s = mcp_server(McpScript::default()).await;
    let m = mcp_item("m", 1, &s.url, "", &[SUM], &before_connect(SKIP));
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    server.approve_scripts(&[SKIP]);
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(rows(&r)[0]["outcome"], "skipped", "{r}");
    assert_eq!(rows(&r)[0]["skipped_by"], "script", "{r}");
    assert!(s.seen.client_capabilities.lock().expect("lock").is_none());
}
