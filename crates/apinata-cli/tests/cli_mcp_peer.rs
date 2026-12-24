//! The test peer itself answers over stdio and streamable HTTP, so a failing `mcp-call`
//! test points at the command, not the fixture.

use std::time::Duration;

use rmcp::ServiceExt as _;
use rmcp::transport::TokioChildProcess;

use crate::common::mcp_peer::{MODE, http_peer, peer_args};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_peer_serves_its_tools_over_stdio() {
    let mut cmd = tokio::process::Command::new(std::env::current_exe().expect("exe"));
    cmd.args(peer_args()).env(MODE, "serve").kill_on_drop(true);
    let exchange = async {
        let client =
            ().serve(TokioChildProcess::new(cmd).expect("spawns"))
                .await
                .expect("handshake");
        let tools = client.list_all_tools().await.expect("tools/list");
        client.cancel().await.expect("closes");
        tools.iter().map(|t| t.name.to_string()).collect::<Vec<_>>()
    };
    let names = tokio::time::timeout(Duration::from_secs(30), exchange)
        .await
        .expect("finishes within 30 s");
    assert_eq!(names, ["add", "fail", "hang", "token", "echo"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_peer_answers_initialize_over_http_on_loopback() {
    let url = http_peer().await;
    assert!(
        url.starts_with("http://127.0.0.1:") && url.ends_with("/mcp"),
        "{url}"
    );
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    let reply = reqwest::Client::new()
        .post(&url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(body)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .expect("sent");
    assert_eq!(reply.status(), 200);
    let text = reply.text().await.expect("body");
    assert!(text.contains(r#""name":"peer""#), "{text}");
}

/// Some clients send `null` for a tool without arguments; it means none, not a bad call.
#[tokio::test]
async fn a_tool_call_with_null_arguments_runs() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    let dir = tempfile::TempDir::new().expect("tempdir");
    let root = "opencollection: \"1.0.0\"\ninfo:\n  name: shop\n";
    std::fs::write(dir.path().join("opencollection.yml"), root).expect("write");
    let mut child = crate::common::apinata_tokio()
        .arg("mcp")
        .current_dir(dir.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawns");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
    let sent = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_collection","arguments":null}}"#,
        "\n"
    );
    stdin.write_all(sent.as_bytes()).await.expect("sent");
    let answer = async {
        while let Some(line) = lines.next_line().await.expect("stdout") {
            let message: serde_json::Value = serde_json::from_str(&line).expect("json");
            if message["id"] == 2 {
                return message;
            }
        }
        panic!("the server ended without an answer");
    };
    let answer = tokio::time::timeout(std::time::Duration::from_secs(30), answer)
        .await
        .expect("an answer within 30 s");
    assert!(answer["error"].is_null(), "{answer}");
    assert_eq!(
        answer["result"]["structuredContent"]["name"], "shop",
        "{answer}"
    );
}
