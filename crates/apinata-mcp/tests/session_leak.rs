//! A secret the session has resolved never appears in a read or update result of the session
//! kinds' own sections, and the tool text names those sections.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::{Value, json};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "S3cret-value-91xz";
const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";

fn sio() -> String {
    format!(
        "info:\n  name: Chat\n  type: socketio\n  seq: 2\n\nsocketio:\n  url: http://127.0.0.1:9/sio\n  connectAuth: '{{\"token\": \"{SECRET}\"}}'\n  message:\n    - title: hello\n      selected: true\n      event: greet\n      args: '[\"{SECRET}\"]'\n      ack: false\n  auth: inherit\n"
    )
}

fn grpc() -> String {
    format!(
        "info:\n  name: Greeter\n  type: grpc\n  seq: 3\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /pkg.Greeter/Hello\n  metadata:\n    - name: x-key\n      value: \"{SECRET}\"\n  message:\n    - title: first\n      message: '{{\"key\": \"{SECRET}\"}}'\n  auth: inherit\n"
    )
}

fn ws() -> String {
    format!(
        "info:\n  name: Feed\n  type: websocket\n  seq: 4\n\nwebsocket:\n  url: ws://127.0.0.1:9/feed\n  message:\n    - title: hello\n      selected: true\n      message:\n        type: text\n        data: \"{SECRET}\"\n"
    )
}

#[tokio::test]
async fn a_session_secret_never_appears_in_a_kind_sections_result() {
    let mock = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock)
        .await;
    let http = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/a\"\n  headers:\n    - name: X-Key\n      value: \"{{{{token}}}}\"\n",
        mock.uri()
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("a.yml", &http),
        ("sio.yml", &sio()),
        ("rpc.yml", &grpc()),
        ("ws.yml", &ws()),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    // The send resolves the secret, so the session's redactor knows it from here on.
    server
        .ok(
            "send_request",
            json!({"path": "a.yml", "environment": "dev"}),
        )
        .await;
    for rel in ["sio.yml", "rpc.yml", "ws.yml"] {
        let read = server.call("read_request", json!({"path": rel})).await;
        assert_ne!(read.is_error, Some(true), "{rel}");
        let text = serde_json::to_string(&read).expect("json");
        assert!(!text.contains(SECRET), "{rel} read: {text}");
        // The file holds the secret, so a result without a mask would mean it was not read.
        let disk = std::fs::read_to_string(server.root().join(rel)).expect("read");
        assert!(disk.contains(SECRET), "{rel}");
        assert!(
            text.contains("<secret>") || text.contains("<redacted>"),
            "{rel} read: {text}"
        );
        let update = server
            .call("update_request", json!({"path": rel, "docs": "note"}))
            .await;
        assert_ne!(update.is_error, Some(true), "{rel}");
        let text = serde_json::to_string(&update).expect("json");
        assert!(!text.contains(SECRET), "{rel} update: {text}");
    }
}

fn mcp() -> String {
    format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 5\n\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - server.js\n  env:\n    - name: API_KEY\n      value: \"{SECRET}\"\n  calls:\n    - title: first\n      selected: true\n      tool: add\n      arguments: '{{\"key\": \"{SECRET}\"}}'\n"
    )
}

#[tokio::test]
async fn a_session_secret_never_appears_through_mcp_env_or_call_arguments() {
    let mock = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock)
        .await;
    let http = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/a\"\n  headers:\n    - name: X-Key\n      value: \"{{{{token}}}}\"\n",
        mock.uri()
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("a.yml", &http),
        ("local.yml", &mcp()),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    // The send resolves the secret, so the session's redactor knows it from here on.
    server
        .ok(
            "send_request",
            json!({"path": "a.yml", "environment": "dev"}),
        )
        .await;
    let masked = |what: &str, result: &rmcp::model::CallToolResult| {
        let text = serde_json::to_string(result).expect("json");
        assert!(!text.contains(SECRET), "{what}: {text}");
        text
    };
    let read = server
        .call("read_request", json!({"path": "local.yml"}))
        .await;
    assert_ne!(read.is_error, Some(true));
    let text = masked("read", &read);
    // The file holds the secret, so a result without a mask would mean it was not read.
    let disk = std::fs::read_to_string(server.root().join("local.yml")).expect("read");
    assert!(disk.contains(SECRET));
    assert!(
        text.contains("<secret>") || text.contains("<redacted>"),
        "{text}"
    );

    // A section that writes the secret into a new env row, a new call and the command line.
    let section = json!({
        "transport": "stdio", "command": "node", "args": [format!("--key={SECRET}")],
        "cwd": null,
        "env": [{"name": "OTHER", "value": SECRET, "enabled": true}],
        "settings": {"timeout_ms": 10000, "call_timeout_ms": 30000},
        "calls": [{"title": "second", "selected": false, "tool": "add",
                   "arguments": format!("{{\"k\": \"{SECRET}\"}}")}]
    });
    let update = server
        .call(
            "update_request",
            json!({"path": "local.yml", "mcp": section.clone()}),
        )
        .await;
    assert_ne!(update.is_error, Some(true));
    let text = masked("update", &update);
    assert!(text.contains("notes"), "{text}");
    let disk = std::fs::read_to_string(server.root().join("local.yml")).expect("read");
    assert!(
        disk.contains(&format!("--key={SECRET}")),
        "the write kept the value"
    );

    // A refusal that carries the section back in its error stays masked too.
    let mut bad = section;
    bad["transport"] = json!(null);
    let refused = server
        .try_call("update_request", json!({"path": "local.yml", "mcp": bad}))
        .await;
    match refused {
        Ok(result) => {
            assert_eq!(result.is_error, Some(true));
            masked("refusal", &result);
        }
        Err(message) => assert!(!message.contains(SECRET), "{message}"),
    }
    // The refusals that name the request never name its values.
    for (tool, args) in [
        ("mcp_call", json!({"path": "local.yml", "call": 0})),
        ("run_folder", json!({"path": ""})),
    ] {
        let result = server.call(tool, args).await;
        let text = masked(tool, &result);
        // Each answer is the one about the local command, so it is the refusal that was checked.
        assert!(text.contains("local command"), "{tool}: {text}");
    }
}

#[tokio::test]
async fn the_tool_text_names_the_kind_sections_and_never_the_upstream_author() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let tools = server.tools().await;
    for name in ["read_request", "update_request"] {
        let tool = tools.iter().find(|t| t.name == name).expect("listed");
        let text = tool.description.as_deref().unwrap_or_default();
        for section in ["`websocket`", "`socketio`", "`grpc`", "`mcp`"] {
            assert!(text.contains(section), "{name} {section}: {text}");
        }
    }
    let update = tools
        .iter()
        .find(|t| t.name == "update_request")
        .expect("listed");
    let text = update.description.as_deref().unwrap_or_default();
    assert!(text.contains("proto_path"), "{text}");
    assert!(
        text.contains("never runs it") && text.contains("`notes`"),
        "{text}"
    );
    for name in ["read_request", "update_request", "create_request"] {
        let tool = tools.iter().find(|t| t.name == name).expect("listed");
        let all = serde_json::to_string(tool).expect("json").to_lowercase();
        assert!(!all.contains("bruno"), "{name}");
    }
    let schema: &Value = &Value::Object((*update.input_schema).clone());
    let fields = &schema["properties"];
    for section in ["websocket", "socketio", "grpc", "mcp"] {
        assert!(fields.get(section).is_some(), "{section}: {fields}");
    }
}
