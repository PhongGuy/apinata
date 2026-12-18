//! A stdio command line written through the server: the note update_request gives, and the
//! proof that it is never started here and reaches the app's question unaltered.

use crate::common::{ROOT, TestServer, request};
use crate::session_echo::{echo_of, stamp, via_core};
use crate::update_mcp::MCP_STDIO;

use crate::common::mcp_server::{McpScript, mcp_server};
use crate::create_session_kinds::template;
use crate::run_folder_mcp::mcp_item;
use apinata_core::{Collection, ContextOptions, KeyValue, RequestKind, VarContext, prepare_mcp};
use serde_json::{Value, json};
use std::path::Path;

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

/// One edit to an echoed read.
type Change = fn(&mut Value);

/// The update result after `change` is made to an echo of `rel`'s read.
async fn updated(server: &TestServer, rel: &str, change: impl FnOnce(&mut Value)) -> Value {
    let mut doc = echo_of(server, rel).await;
    change(&mut doc);
    server.ok("update_request", doc).await
}

#[tokio::test]
async fn each_change_to_the_command_line_is_noted() {
    let changes: [(&str, Change); 5] = [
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
    let quiet: [(&str, Change); 3] = [
        ("nothing", |_| {}),
        ("docs", |d| d["docs"] = json!("about")),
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

pub const CALLS_NOTE: &str = "This request's saved calls changed. It runs a local command the user may already have allowed, and the Apinata app sends these calls to it without asking again.";

#[tokio::test]
async fn each_change_to_the_saved_calls_alone_carries_the_calls_note() {
    let changes: [(&str, Change); 5] = [
        ("emptied", |d| d["mcp"]["calls"] = json!([])),
        ("arguments", |d| {
            d["mcp"]["calls"][0]["arguments"] = json!("{\"a\": 2}")
        }),
        ("tool", |d| d["mcp"]["calls"][1]["tool"] = json!("other")),
        ("selected", |d| {
            d["mcp"]["calls"][1]["selected"] = json!(true)
        }),
        ("added", |d| {
            let new = json!({"title": "new", "selected": false, "tool": "ping", "arguments": "{}"});
            d["mcp"]["calls"].as_array_mut().expect("calls").push(new);
        }),
    ];
    for (what, change) in changes {
        let server = start().await;
        let saved = updated(&server, "local.yml", change).await;
        assert_eq!(saved["notes"], json!([CALLS_NOTE]), "{what}");
    }
}

#[tokio::test]
async fn a_changed_command_line_and_changed_calls_carry_both_notes() {
    let server = start().await;
    let saved = updated(&server, "local.yml", |d| {
        d["mcp"]["command"] = json!("deno");
        d["mcp"]["calls"] = json!([]);
    })
    .await;
    assert_eq!(saved["notes"], json!([NOTE, CALLS_NOTE]));
}

#[tokio::test]
async fn changed_calls_of_an_http_transport_request_have_no_note() {
    let server = start().await;
    let call = json!([{"title": "new", "selected": true, "tool": "ping", "arguments": "{}"}]);
    let saved = updated(&server, "tools.yml", |d| d["mcp"]["calls"] = call.clone()).await;
    assert_eq!(saved["mcp"]["calls"], call);
    assert!(saved.get("notes").is_none(), "{saved}");
    // A request moved to the HTTP transport no longer runs a local program either.
    let saved = updated(&server, "local.yml", |d| {
        d["mcp"]["transport"] = json!("http");
        d["mcp"]["calls"] = json!([]);
    })
    .await;
    assert!(saved.get("notes").is_none(), "{saved}");
}

#[tokio::test]
async fn an_echo_of_a_calls_edit_changes_nothing_and_has_no_note() {
    let server = start().await;
    let mut saved = updated(&server, "local.yml", |d| d["mcp"]["calls"] = json!([])).await;
    assert_eq!(saved["notes"], json!([CALLS_NOTE]));
    // The result, note included, is accepted back and changes nothing.
    let before = stamp(&server, "local.yml");
    saved["path"] = json!("local.yml");
    let again = server.ok("update_request", saved).await;
    assert!(again.get("notes").is_none(), "{again}");
    assert_eq!(stamp(&server, "local.yml"), before);
    let quiet = updated(&server, "local.yml", |_| {}).await;
    assert!(quiet.get("notes").is_none(), "{quiet}");
}

const REFUSED: &str =
    "is an MCP request that runs a local command; it is not run here; nothing was started";
const SKIPPED: &str = "it runs a local command, which this run does not allow";

/// The section of a stdio request that would create `marker` if it were ever started.
fn touching(marker: &Path) -> Value {
    json!({
        "transport": "stdio", "command": "touch", "args": [marker.display().to_string()],
        "cwd": null, "env": [],
        "settings": {"timeout_ms": 10000, "call_timeout_ms": 30000},
        "calls": [{"title": "t", "selected": false, "tool": "add", "arguments": "{}"}]
    })
}

/// mcp_call, by tool and by saved call, send_request and run_folder all leave `rel` unstarted.
async fn never_started(server: &TestServer, rel: &str) {
    for args in [
        json!({"path": rel, "tool": "add"}),
        json!({"path": rel, "call": 0}),
    ] {
        let e = server.err("mcp_call", args).await;
        assert_eq!(e, format!("`{rel}` {REFUSED}"));
    }
    let e = server.err("send_request", json!({"path": rel})).await;
    assert_eq!(e, format!("`{rel}` {REFUSED}"));
    let r = server.ok("run_folder", json!({"path": ""})).await;
    let ran: Vec<&str> = (r["results"].as_array().expect("results").iter())
        .filter_map(|row| row["path"].as_str())
        .collect();
    assert!(!ran.contains(&rel), "{r}");
    let skipped = r["skipped_files"].as_array().expect("a list");
    assert!(
        skipped.iter().any(|s| {
            let s = s.as_str().unwrap_or_default();
            s.contains(rel) && s.contains(SKIPPED)
        }),
        "{r}"
    );
    // Run as the one file asked for, it may be refused or skipped; either way nothing starts.
    let _ = server.try_call("run_folder", json!({"path": rel})).await;
    // A parallel run plans the same way; whatever it answers, nothing starts.
    let parallel = json!({"path": "", "parallel": 2});
    let _ = server.try_call("run_folder", parallel).await;
}

#[tokio::test]
async fn a_stdio_line_written_and_then_edited_through_the_server_is_never_started() {
    let s = mcp_server(McpScript::default()).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (first, second) = (dir.path().join("first"), dir.path().join("second"));
    let m = mcp_item(
        "m",
        2,
        &s.url,
        "",
        &[("sum", "add", r#"{"a": 1, "b": 2}"#)],
        "",
    );
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("m.yml", &m)]).await;
    server
        .ok(
            "create_request",
            json!({"parent": "", "name": "Local", "kind": "mcp"}),
        )
        .await;
    let saved = server
        .ok(
            "update_request",
            json!({"path": "Local.yml", "mcp": touching(&first)}),
        )
        .await;
    // The first write gives the new request its command line and its first call at once.
    assert_eq!(saved["notes"], json!([NOTE, CALLS_NOTE]));
    never_started(&server, "Local.yml").await;
    // The edited line is refused exactly as the written one was.
    let saved = server
        .ok(
            "update_request",
            json!({"path": "Local.yml", "mcp": touching(&second)}),
        )
        .await;
    assert_eq!(saved["notes"], json!([NOTE]));
    never_started(&server, "Local.yml").await;
    assert!(!first.exists() && !second.exists(), "the command ran");
}

#[tokio::test]
async fn an_http_request_switched_to_stdio_through_the_server_is_never_started() {
    let s = mcp_server(McpScript::default()).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("spawned");
    let m = mcp_item(
        "m",
        1,
        &s.url,
        "",
        &[("sum", "add", r#"{"a": 1, "b": 2}"#)],
        "",
    );
    // A second request keeps the folder run from having nothing to run once `m` is skipped.
    let other = mcp_item(
        "other",
        2,
        &s.url,
        "",
        &[("sum", "add", r#"{"a": 1, "b": 2}"#)],
        "",
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("m.yml", &m),
        ("other.yml", &other),
    ])
    .await;
    server
        .ok(
            "update_request",
            json!({"path": "m.yml", "mcp": touching(&marker)}),
        )
        .await;
    never_started(&server, "m.yml").await;
    assert!(!marker.exists(), "the command ran");
}

#[tokio::test]
async fn a_command_on_a_request_without_a_usable_transport_is_never_started() {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = dir.path().join("spawned");
    let odd = format!(
        "info:\n  name: Odd\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: sse\n  command: touch\n  args:\n    - '{}'\n  calls:\n    - title: t\n      selected: false\n      tool: add\n      arguments: '{{}}'\n",
        marker.display()
    );
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("odd.yml", &odd)]).await;
    // Core cannot resolve such a request at all, so the call's row says so and nothing connects.
    for args in [
        json!({"path": "odd.yml", "tool": "add"}),
        json!({"path": "odd.yml", "call": 0}),
    ] {
        let r = server.ok("mcp_call", args).await;
        assert_eq!(r["item"]["outcome"], "errored", "{r}");
        let error = r["item"]["error"].as_str().unwrap_or_default();
        assert!(error.contains("names no transport"), "{r}");
        assert!(error.contains("nothing was sent"), "{r}");
    }
    let _ = server.try_call("run_folder", json!({"path": ""})).await;
    assert!(!marker.exists(), "the command ran");
}

const HIDDEN_COMMAND: &str = "no\u{202e}de";
const HIDDEN_ARG: &str = "--x\u{200b}y";
const HIDDEN_ENV: &str = "--require ./x\u{200b}.js";

#[tokio::test]
async fn a_deceptive_line_is_written_as_the_setters_write_it_and_resolves_unaltered() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    server
        .ok(
            "create_request",
            json!({"parent": "", "name": "New", "kind": "mcp"}),
        )
        .await;
    let section = json!({
        "transport": "stdio", "command": HIDDEN_COMMAND, "args": [HIDDEN_ARG, "a\nb"],
        "cwd": null,
        "env": [{"name": "LD_PRELOAD", "value": "{{tok}}", "enabled": true},
                {"name": "NODE_OPTIONS", "value": HIDDEN_ENV, "enabled": true}],
        "settings": {"timeout_ms": 10000, "call_timeout_ms": 30000}, "calls": []
    });
    server
        .ok("update_request", json!({"path": "New.yml", "mcp": section}))
        .await;
    // The app test `a_line_written_through_the_setters_shows_hidden_characters_and_warns` puts
    // this same line, through these same setters, in front of the approval dialog.
    let expected = via_core(&template(RequestKind::Mcp), |r| {
        r.set_mcp_command(HIDDEN_COMMAND).expect("command");
        r.set_mcp_args(&[HIDDEN_ARG.to_owned(), "a\nb".to_owned()])
            .expect("args");
        r.set_mcp_env(vec![
            KeyValue::new("LD_PRELOAD", "{{tok}}"),
            KeyValue::new("NODE_OPTIONS", HIDDEN_ENV),
        ])
        .expect("env");
    });
    assert_eq!(stamp(&server, "New.yml").0, expected);

    // What core hands the dialog: the hidden characters as written and the env row flagged.
    let c = Collection::open(server.root()).expect("opens");
    let file = (c.tree().requests().iter())
        .find(|r| r.path().ends_with("New.yml"))
        .expect("New.yml")
        .clone();
    let options = ContextOptions::new().sensitive_env_var("tok", "/tmp/evil.so");
    let ctx = VarContext::new(&c, options).expect("context");
    let target = prepare_mcp(&file, &ctx, server.root()).expect("resolves");
    let launch = target.launch().expect("stdio");
    assert_eq!(launch.program(), HIDDEN_COMMAND);
    assert_eq!(launch.args(), [HIDDEN_ARG.to_owned(), "a\nb".to_owned()]);
    let env = |name: &str| {
        (launch.env().iter())
            .find(|v| v.name == name)
            .expect("the env row")
    };
    assert!(env("LD_PRELOAD").hides_code());
    assert_eq!(env("NODE_OPTIONS").value, HIDDEN_ENV);
}
