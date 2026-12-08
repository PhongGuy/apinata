//! `apinata mcp-call --json`: one JSON object per line, in step order.

use serde_json::{Value, json};

use crate::common::mcp_peer::{collection, http_block, http_peer, item, mcp_call};

fn lines(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}")))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_step_is_one_object_in_order() {
    let url = http_peer().await;
    let calls = [
        ("sum", "add", r#"{"a": 1, "b": 2}"#),
        ("broken", "fail", "{}"),
    ];
    let dir = collection(&item(&http_block(&url), &calls, ""));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml", "--json", "--list", "--call", "sum", "--call", "broken",
        ],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
    let out = lines(&ran.stdout);
    let types: Vec<&str> = out
        .iter()
        .map(|o| o["type"].as_str().expect("type"))
        .collect();
    assert_eq!(
        types,
        [
            "server",
            "tools",
            "resources",
            "prompts",
            "result",
            "result"
        ]
    );
    assert_eq!(out[0]["name"], "peer");
    assert_eq!(out[0]["version"], "1.0.0");
    let add = &out[1]["tools"][0];
    assert_eq!(add["name"], "add");
    assert_eq!(add["description"], "Adds a and b");
    assert_eq!(add["input_schema"]["properties"]["a"]["type"], "integer");
    assert_eq!(
        out[2]["resources"],
        json!([{"uri": "file:///readme.md", "name": "readme", "description": null, "mime_type": "text/markdown"}])
    );
    assert_eq!(
        out[3]["prompts"][0]["arguments"],
        json!([{"name": "topic", "description": null, "required": true}])
    );
    assert_eq!(
        out[4],
        json!({"type": "result", "title": "sum", "tool": "add", "is_error": false,
               "content": [{"type": "text", "text": "3"}], "structured": {"sum": 3}})
    );
    assert_eq!(
        out[5],
        json!({"type": "result", "title": "broken", "tool": "fail", "is_error": true,
               "content": [{"type": "text", "text": "it broke"}], "structured": null})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_call_is_an_error_object_and_an_ad_hoc_call_has_no_title() {
    let url = http_peer().await;
    let top = "settings:\n  timeout: 10000\n  callTimeout: 500\n";
    let dir = collection(&item(&http_block(&url), &[("wait", "hang", "{}")], top));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--json",
            "--call",
            "wait",
            "--tool",
            "add",
            "--args",
            r#"{"a": 4, "b": 4}"#,
        ],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    let out = lines(&ran.stdout);
    assert_eq!(out.len(), 3, "{}", ran.stdout);
    assert_eq!(out[1]["type"], "error");
    assert_eq!(out[1]["step"], "call");
    assert_eq!(out[1]["title"], "wait");
    assert_eq!(out[1]["tool"], "hang");
    assert_eq!(
        out[1]["message"],
        "the MCP server did not answer within 500 ms"
    );
    assert_eq!(out[2]["title"], Value::Null);
    assert_eq!(out[2]["structured"], json!({"sum": 8}));
}

// The server echoes a secret-sourced argument back; every line still parses and holds the
// placeholder in place of the value.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_the_server_echoes_is_masked_in_the_json_lines() {
    const SECRET: &str = "s3cret-echo-1";
    let url = http_peer().await;
    let calls = [("say", "echo", r#"{"note": "{{API_TOKEN}}"}"#)];
    let dir = collection(&item(&http_block(&url), &calls, ""));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--json",
            "--env-var",
            "API_TOKEN",
            "--call",
            "say",
        ],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        !ran.stdout.contains("s3cret"),
        "stdout leaks: {}",
        ran.stdout
    );
    assert!(
        !ran.stderr.contains("s3cret"),
        "stderr leaks: {}",
        ran.stderr
    );
    let out = lines(&ran.stdout);
    assert_eq!(
        out[1]["structured"],
        json!({"note": "[redacted]"}),
        "{}",
        ran.stdout
    );
    let text = out[1]["content"][0]["text"].as_str().expect("text");
    assert!(text.contains("[redacted]"), "{text}");
}
