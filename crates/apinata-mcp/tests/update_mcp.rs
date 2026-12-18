//! read_request shows an MCP request's own section and update_request writes it as the app's
//! editors do.

use crate::common;
use crate::session_echo::{echo_of, refused, stamp, via_core};

use apinata_core::{KeyValue, McpSettings, McpTransport};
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

#[tokio::test]
async fn an_echoed_mcp_read_writes_nothing() {
    let server = start().await;
    let made = server
        .ok(
            "create_request",
            json!({"parent": "", "name": "Fresh", "kind": "mcp"}),
        )
        .await;
    assert_eq!(made, json!({"path": "Fresh.yml"}));
    for rel in ["local.yml", "odd.yml", "tools.yml", "Fresh.yml"] {
        let before = stamp(&server, rel);
        let doc = echo_of(&server, rel).await;
        assert!(doc.get("mcp").is_some(), "{rel}: {doc}");
        let saved = server.ok("update_request", doc).await;
        assert!(saved.get("notes").is_none(), "{rel}: {saved}");
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn every_part_is_written_as_core_writes_it() {
    let server = start().await;
    let section = json!({
        "transport": "stdio", "command": "deno", "args": ["run", "main.ts"], "cwd": "srv",
        "env": [{"name": "A", "value": "2", "enabled": true},
                {"name": "B", "value": "x", "enabled": false}],
        "settings": {"timeout_ms": 5000, "call_timeout_ms": 60000},
        "calls": stdio_section()["calls"].clone()
    });
    let saved = server
        .ok(
            "update_request",
            json!({"path": "local.yml", "mcp": section}),
        )
        .await;
    assert_eq!(saved["mcp"], section);
    let expected = via_core(MCP_STDIO, |r| {
        r.set_mcp_command("deno").expect("command");
        r.set_mcp_args(&["run".to_owned(), "main.ts".to_owned()])
            .expect("args");
        r.set_mcp_cwd(Some("srv")).expect("cwd");
        let mut env = r.mcp_env();
        env[0].value = "2".to_owned();
        let mut b = KeyValue::new("B", "x");
        b.enabled = false;
        env.push(b);
        r.set_mcp_env(env).expect("env");
        r.set_mcp_settings(McpSettings::new(5000, 60000))
            .expect("settings");
    });
    assert_eq!(stamp(&server, "local.yml").0, expected);
}

#[tokio::test]
async fn an_http_transport_uses_the_shared_url_and_headers() {
    let server = start().await;
    let mut section = stdio_section();
    section["transport"] = json!("http");
    let saved = server
        .ok(
            "update_request",
            json!({"path": "local.yml", "url": "http://127.0.0.1:9/mcp",
                   "headers": [{"name": "x-key", "value": "abc"}], "mcp": section}),
        )
        .await;
    assert_eq!(saved["mcp"]["transport"], "http");
    assert_eq!(saved["url"], "http://127.0.0.1:9/mcp");
    let expected = via_core(MCP_STDIO, |r| {
        r.set_url("http://127.0.0.1:9/mcp");
        r.set_headers(vec![KeyValue::new("x-key", "abc")])
            .expect("headers");
        r.set_mcp_transport(McpTransport::Http).expect("transport");
    });
    assert_eq!(stamp(&server, "local.yml").0, expected);
}

#[tokio::test]
async fn a_null_transport_is_refused_on_a_real_write_and_a_null_cwd_clears_one() {
    let server = start().await;
    let before = stamp(&server, "local.yml");
    let mut doc = echo_of(&server, "local.yml").await;
    doc["mcp"]["transport"] = json!(null);
    let err = server.err("update_request", doc).await;
    assert!(err.contains("`mcp.transport` is null"), "{err}");
    assert_eq!(stamp(&server, "local.yml"), before);
    // The odd file reads as null, so only a section that changes nothing may keep the null.
    let before = stamp(&server, "odd.yml");
    let mut doc = echo_of(&server, "odd.yml").await;
    doc["mcp"]["command"] = json!("deno");
    let err = server.err("update_request", doc).await;
    assert!(err.contains("`mcp.transport` is null"), "{err}");
    assert_eq!(stamp(&server, "odd.yml"), before);

    let mut doc = echo_of(&server, "local.yml").await;
    doc["mcp"]["cwd"] = json!(null);
    let saved = server.ok("update_request", doc).await;
    assert_eq!(saved["mcp"]["cwd"], json!(null));
    let expected = via_core(MCP_STDIO, |r| r.set_mcp_cwd(None).expect("cwd"));
    assert_eq!(stamp(&server, "local.yml").0, expected);
}

#[tokio::test]
async fn a_bad_section_is_refused_and_writes_nothing() {
    let server = start().await;
    let mut unknown_key = stdio_section();
    unknown_key["shell"] = json!(true);
    let mut unknown_call_key = stdio_section();
    unknown_call_key["calls"][0]["note"] = json!("x");
    let mut bad_transport = stdio_section();
    bad_transport["transport"] = json!("sse");
    let mut no_cwd = stdio_section();
    no_cwd.as_object_mut().expect("object").remove("cwd");
    let mut no_transport = stdio_section();
    no_transport
        .as_object_mut()
        .expect("object")
        .remove("transport");
    let before = stamp(&server, "local.yml");
    for (what, section) in [
        ("unknown key", unknown_key),
        ("unknown call key", unknown_call_key),
        ("bad transport", bad_transport),
        ("cwd left out", no_cwd),
        ("transport left out", no_transport),
    ] {
        let args = json!({"path": "local.yml", "name": "Renamed", "mcp": section});
        assert!(refused(&server, "update_request", args).await, "{what}");
    }
    assert_eq!(stamp(&server, "local.yml"), before);

    // Another kind's section, and this section on another kind, with an accepted part first.
    let before = stamp(&server, "get.yml");
    let err = server
        .err(
            "update_request",
            json!({"path": "get.yml", "name": "Renamed", "mcp": stdio_section()}),
        )
        .await;
    assert!(err.contains("`mcp` cannot be set on"), "{err}");
    assert_eq!(stamp(&server, "get.yml"), before);
    let before = stamp(&server, "local.yml");
    let grpc = json!({"method": "/a.B/C", "method_type": null, "proto_path": null, "messages": []});
    let err = server
        .err(
            "update_request",
            json!({"path": "local.yml", "name": "Renamed", "grpc": grpc}),
        )
        .await;
    assert!(err.contains("`grpc` cannot be set on"), "{err}");
    assert_eq!(stamp(&server, "local.yml"), before);
}

#[tokio::test]
async fn the_schema_requires_every_key_of_the_section() {
    let server = start().await;
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "update_request")
        .expect("listed");
    // The schema's required list is written by hand; hold it to every key of the section.
    let doc = &tool.input_schema["$defs"]["McpDoc"];
    let mut required: Vec<&str> = (doc["required"].as_array().expect("required").iter())
        .filter_map(|name| name.as_str())
        .collect();
    required.sort_unstable();
    let mut keys: Vec<&str> = (doc["properties"].as_object().expect("properties").keys())
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(required, keys);
    assert!(required.contains(&"transport") && required.contains(&"cwd"));
}
