//! A mask marker a result showed in place of a value is never written back as that value: an
//! entry sent back masked keeps what the file holds, and any other marker is refused.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::{Value, json};

const SECRET: &str = "sup3rs3cretvalue";
const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n  - name: base\n    value: \"http://127.0.0.1:9/sup3rs3cretvalue\"\n";

fn keyed() -> String {
    format!(
        "info:\n  name: keyed\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/keyed\"\n  headers:\n    - name: Authorization\n      value: \"Bearer {SECRET}\"\n    - name: X-Api-Key\n      value: \"{SECRET}\"\n  body:\n    type: json\n    data: '{{\"key\": \"{SECRET}\"}}'\n  auth:\n    type: bearer\n    token: \"{SECRET}\"\n"
    )
}

/// A request whose file already holds both markers as plain text.
const MARKED: &str = "info:\n  name: marked\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/marked\"\n  headers:\n    - name: X-Note\n      value: \"<secret>\"\n    - name: X-Other\n      value: \"was <redacted> once\"\n";

/// A Postman collection as a masked export would read: a header value is a marker.
const POSTMAN: &str = r#"{"info":{"name":"p","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[{"name":"r","request":{"method":"GET","url":"http://127.0.0.1:9/a","header":[{"key":"X-Key","value":"<secret>"}]}}]}"#;

async fn start(extra: &[(&str, &str)]) -> TestServer {
    let keyed = keyed();
    let folder = format!(
        "info:\n  name: shop\n  type: folder\nrequest:\n  headers:\n    - name: X-Shared\n      value: \"{SECRET}\"\n"
    );
    let mut files = vec![
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("keyed.yml", keyed.as_str()),
        ("marked.yml", MARKED),
        ("shop/folder.yml", folder.as_str()),
    ];
    files.extend_from_slice(extra);
    TestServer::start_with(&files, |o| o.env_var("token", SECRET)).await
}

fn disk(server: &TestServer, rel: &str) -> String {
    std::fs::read_to_string(server.root().join(rel)).expect("file")
}

/// Every file of the collection, to show a refusal wrote nothing anywhere.
fn all(server: &TestServer) -> Vec<(String, String)> {
    common::files_under(server.root())
}

/// Call `tool`, require a refusal that names masking, hides the secret and changes no file.
async fn refused(server: &TestServer, tool: &str, args: Value) -> String {
    let before = all(server);
    let message = server.err(tool, args).await;
    assert_eq!(all(server), before, "{tool}: a refusal writes nothing");
    assert!(message.contains("masked"), "{tool}: {message}");
    assert!(message.contains("{{variable}}"), "{tool}: {message}");
    assert!(!message.contains(SECRET), "{tool}: {message}");
    message
}

#[tokio::test]
async fn a_header_list_read_masked_and_sent_back_keeps_the_stored_values() {
    let server = start(&[]).await;
    let read = server
        .ok("read_request", json!({"path": "keyed.yml"}))
        .await;
    let mut headers = read["headers"].as_array().expect("headers").clone();
    assert_eq!(headers[0]["value"], "Bearer <secret>", "{read}");
    assert_eq!(headers[1]["value"], "<secret>", "{read}");
    headers.push(json!({"name": "X-Trace", "value": "1", "enabled": true}));
    let saved = server
        .ok(
            "update_request",
            json!({"path": "keyed.yml", "headers": headers}),
        )
        .await;
    assert!(!saved.to_string().contains(SECRET), "{saved}");
    let text = disk(&server, "keyed.yml");
    assert!(text.contains(&format!("Bearer {SECRET}")), "{text}");
    assert!(text.contains(&format!("value: {SECRET}\n")), "{text}");
    assert!(text.contains("X-Trace"), "{text}");
    assert!(
        !text.contains("<secret>") && !text.contains("<redacted>"),
        "{text}"
    );
}

#[tokio::test]
async fn a_whole_read_sent_back_masked_changes_only_what_was_edited() {
    let server = start(&[]).await;
    let mut read = server
        .ok("read_request", json!({"path": "keyed.yml"}))
        .await;
    assert!(read.to_string().contains("<secret>"), "{read}");
    read["path"] = json!("keyed.yml");
    read["docs"] = json!("edited");
    // A masked entry may move and be switched off and still be the entry the file holds.
    read["headers"].as_array_mut().expect("headers").reverse();
    read["headers"][0]["enabled"] = json!(false);
    server.ok("update_request", read).await;
    let text = disk(&server, "keyed.yml");
    assert!(text.contains("edited"), "{text}");
    assert_eq!(text.matches(SECRET).count(), 4, "{text}");
    assert!(!text.contains("<secret>"), "{text}");
}

#[tokio::test]
async fn a_changed_value_holding_a_marker_is_refused_and_nothing_is_written() {
    let server = start(&[]).await;
    for marker in ["<secret>", "<redacted>", "[redacted]"] {
        for value in [
            marker.to_owned(),
            format!("Basic {marker}"),
            format!("Bearer {marker} "),
        ] {
            let headers = json!([{"name": "Authorization", "value": value, "enabled": true}]);
            let message = refused(
                &server,
                "update_request",
                json!({"path": "keyed.yml", "headers": headers}),
            )
            .await;
            assert!(message.contains("headers"), "{message}");
        }
        // A masked value under another entry's name is a change, not that entry read back.
        let moved =
            json!([{"name": "X-New", "value": format!("Bearer {marker}"), "enabled": true}]);
        refused(
            &server,
            "update_request",
            json!({"path": "keyed.yml", "headers": moved}),
        )
        .await;
        for patch in [
            json!({"url": format!("http://127.0.0.1:9/{marker}")}),
            json!({"name": marker}),
            json!({"docs": format!("see {marker}")}),
            json!({"tags": [marker]}),
            json!({"body": {"type": "text", "text": marker}}),
            json!({"auth": {"type": "bearer", "token": format!("x{marker}")}}),
            json!({"vars": [{"name": "v", "value": marker, "enabled": true}]}),
        ] {
            let mut patch = patch;
            patch["path"] = json!("keyed.yml");
            refused(&server, "update_request", patch).await;
        }
    }
}

#[tokio::test]
async fn a_marker_the_file_already_holds_passes_unchanged() {
    let server = start(&[]).await;
    let read = server
        .ok("read_request", json!({"path": "marked.yml"}))
        .await;
    let mut headers = read["headers"].as_array().expect("headers").clone();
    headers.push(json!({"name": "X-Trace", "value": "1", "enabled": true}));
    server
        .ok(
            "update_request",
            json!({"path": "marked.yml", "headers": headers, "docs": "kept"}),
        )
        .await;
    let text = disk(&server, "marked.yml");
    assert!(text.contains("value: <secret>\n"), "{text}");
    assert!(text.contains("was <redacted> once"), "{text}");
    assert!(text.contains("X-Trace") && text.contains("kept"), "{text}");
    // Changing a value that holds a marker to another one that holds it is still refused.
    let changed = json!([{"name": "X-Note", "value": "<secret> again", "enabled": true}]);
    refused(
        &server,
        "update_request",
        json!({"path": "marked.yml", "headers": changed}),
    )
    .await;
}

#[tokio::test]
async fn angle_bracket_text_that_is_no_marker_passes() {
    let server = start(&[]).await;
    let headers = json!([
        {"name": "X-A", "value": "<b>bold</b> a < b > c", "enabled": true},
        {"name": "X-B", "value": "<secrets> <Secret> <redact> < secret >", "enabled": true},
    ]);
    server
        .ok(
            "update_request",
            json!({"path": "marked.yml", "headers": headers,
                   "body": {"type": "xml", "text": "<secret-key>1</secret-key>"}}),
        )
        .await;
    let text = disk(&server, "marked.yml");
    assert!(
        text.contains("<secrets> <Secret> <redact> < secret >"),
        "{text}"
    );
    assert!(text.contains("<secret-key>1</secret-key>"), "{text}");
}

#[tokio::test]
async fn a_session_kind_section_read_masked_keeps_its_values_and_refuses_a_changed_one() {
    let ws = format!(
        "info:\n  name: Feed\n  type: websocket\n  seq: 4\n\nwebsocket:\n  url: ws://127.0.0.1:9/feed\n  message:\n    - title: hello\n      selected: true\n      message:\n        type: text\n        data: \"{SECRET}\"\n"
    );
    let sio = format!(
        "info:\n  name: Chat\n  type: socketio\n  seq: 5\n\nsocketio:\n  url: http://127.0.0.1:9/sio\n  connectAuth: '{{\"token\": \"{SECRET}\"}}'\n  message:\n    - title: hello\n      selected: true\n      event: greet\n      args: '[\"{SECRET}\"]'\n      ack: false\n  auth: inherit\n"
    );
    let grpc = format!(
        "info:\n  name: Greeter\n  type: grpc\n  seq: 6\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /pkg.Greeter/Hello\n  metadata:\n    - name: x-key\n      value: \"{SECRET}\"\n  message:\n    - title: first\n      message: '{{\"key\": \"{SECRET}\"}}'\n  auth: inherit\n"
    );
    let mcp = format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 7\n\nmcp:\n  transport: stdio\n  command: server-bin\n  args:\n    - --token\n    - \"{SECRET}\"\n  env:\n    - name: API_KEY\n      value: \"{SECRET}\"\n"
    );
    let server = start(&[
        ("ws.yml", &ws),
        ("sio.yml", &sio),
        ("rpc.yml", &grpc),
        ("tools.yml", &mcp),
    ])
    .await;
    for (rel, section) in [
        ("ws.yml", "websocket"),
        ("sio.yml", "socketio"),
        ("rpc.yml", "grpc"),
        ("tools.yml", "mcp"),
    ] {
        let before = disk(&server, rel);
        let read = server.ok("read_request", json!({"path": rel})).await;
        let part = read[section].clone();
        assert!(part.to_string().contains("<secret>"), "{rel}: {read}");
        server
            .ok(
                "update_request",
                json!({"path": rel, section: part, "headers": read["headers"], "docs": "note"}),
            )
            .await;
        let after = disk(&server, rel);
        assert_eq!(
            after.matches(SECRET).count(),
            before.matches(SECRET).count(),
            "{rel}: {after}"
        );
        assert!(
            !after.contains("<secret>") && after.contains("note"),
            "{rel}: {after}"
        );
        // The same section with its masked text edited is a changed value.
        let edited = part.to_string().replace("<secret>", "<secret>-x");
        let edited: Value = serde_json::from_str(&edited).expect("json");
        let message = refused(
            &server,
            "update_request",
            json!({"path": rel, section: edited}),
        )
        .await;
        assert!(message.contains(section), "{rel}: {message}");
    }
}

#[tokio::test]
async fn update_folder_keeps_a_masked_entry_and_refuses_a_changed_one() {
    let server = start(&[]).await;
    let read = server.ok("read_folder", json!({"path": "shop"})).await;
    let mut headers = read["headers"].as_array().expect("headers").clone();
    assert_eq!(headers[0]["value"], "<secret>", "{read}");
    headers.push(json!({"name": "X-Trace", "value": "1", "enabled": true}));
    server
        .ok("update_folder", json!({"path": "shop", "headers": headers}))
        .await;
    let text = disk(&server, "shop/folder.yml");
    assert!(text.contains(SECRET) && text.contains("X-Trace"), "{text}");
    assert!(!text.contains("<secret>"), "{text}");
    for patch in [
        json!({"headers": [{"name": "X-Shared", "value": "<redacted>", "enabled": true}]}),
        json!({"docs": "<secret>"}),
        json!({"vars": [{"name": "v", "value": "a <secret>", "enabled": true}]}),
    ] {
        let mut patch = patch;
        patch["path"] = json!("shop");
        refused(&server, "update_folder", patch).await;
    }
}

#[tokio::test]
async fn update_environment_keeps_a_masked_value_and_refuses_a_changed_one() {
    let server = start(&[]).await;
    let read = server.ok("read_environment", json!({"name": "dev"})).await;
    let base = read["variables"][1].clone();
    assert_eq!(base["value"], "http://127.0.0.1:9/<secret>", "{read}");
    server
        .ok(
            "update_environment",
            json!({"name": "dev", "set": [
                {"name": "base", "value": base["value"], "enabled": false},
                {"name": "extra", "value": "1"},
            ]}),
        )
        .await;
    let text = disk(&server, "environments/dev.yml");
    assert!(text.contains(&format!("127.0.0.1:9/{SECRET}")), "{text}");
    assert!(
        text.contains("extra") && !text.contains("<secret>"),
        "{text}"
    );
    for set in [
        json!([{"name": "base", "value": "<secret>"}]),
        json!([{"name": "fresh", "value": "http://127.0.0.1:9/<secret>"}]),
        json!([{"name": "<redacted>", "value": "1"}]),
        json!([{"name": "base", "value": "[redacted]"}]),
    ] {
        refused(
            &server,
            "update_environment",
            json!({"name": "dev", "set": set}),
        )
        .await;
    }
}

#[tokio::test]
async fn update_global_environment_refuses_a_changed_marker() {
    let server = start(&[]).await;
    server
        .ok("create_global_environment", json!({"name": "shared"}))
        .await;
    server
        .ok(
            "update_global_environment",
            json!({"name": "shared", "set": [{"name": "host", "value": "h"}]}),
        )
        .await;
    let message = server
        .err(
            "update_global_environment",
            json!({"name": "shared", "set": [{"name": "host", "value": "<secret>"}]}),
        )
        .await;
    assert!(message.contains("masked"), "{message}");
    let read = server
        .ok("read_global_environment", json!({"name": "shared"}))
        .await;
    assert_eq!(read["variables"][0]["value"], "h", "{read}");
}

#[tokio::test]
async fn tools_that_write_new_text_refuse_a_marker() {
    let server = start(&[]).await;
    let calls = [
        (
            "create_request",
            json!({"parent": "", "name": "n", "url": "http://127.0.0.1:9/<secret>"}),
        ),
        (
            "create_request",
            json!({"parent": "", "name": "<redacted>"}),
        ),
        ("create_folder", json!({"parent": "", "name": "a <secret>"})),
        (
            "clone_request",
            json!({"path": "keyed.yml", "name": "<secret>"}),
        ),
        ("clone_folder", json!({"path": "shop", "name": "<secret>"})),
        (
            "rename_item",
            json!({"path": "keyed.yml", "name": "<secret>"}),
        ),
        (
            "import_request",
            json!({"parent": "", "name": "c",
            "text": "curl http://127.0.0.1:9/x -H 'X-Key: <secret>'"}),
        ),
        (
            "import_request",
            json!({"parent": "", "name": "<secret>",
            "text": "curl http://127.0.0.1:9/x"}),
        ),
        (
            "replace",
            json!({"pattern": "keyed", "replacement": "<secret>", "dry_run": false}),
        ),
        (
            "save_example",
            json!({"path": "keyed.yml", "name": "<secret>"}),
        ),
        (
            "rename_example",
            json!({"path": "keyed.yml", "example": "one", "name": "<secret>"}),
        ),
        ("create_environment", json!({"name": "<secret>"})),
        (
            "rename_environment",
            json!({"from": "dev", "to": "<secret>"}),
        ),
        ("create_global_environment", json!({"name": "<secret>"})),
        (
            "rename_global_environment",
            json!({"from": "x", "to": "<redacted>"}),
        ),
        (
            "import_collection",
            json!({"text": "{}", "into": "<secret>"}),
        ),
        ("capture_import", json!({"name": "<secret>"})),
        (
            "import_collection",
            json!({"text": "{}", "name": "<secret>"}),
        ),
        (
            "import_collection",
            json!({"format": "postman", "text": POSTMAN}),
        ),
    ];
    for (tool, args) in calls {
        refused(&server, tool, args).await;
    }
}

#[tokio::test]
async fn replace_may_search_for_a_marker_to_repair_a_file() {
    let server = start(&[]).await;
    server
        .ok(
            "replace",
            json!({"pattern": "<secret>", "replacement": "{{token}}", "case": true, "dry_run": false}),
        )
        .await;
    let text = disk(&server, "marked.yml");
    assert!(
        text.contains("{{token}}") && !text.contains("<secret>"),
        "{text}"
    );
}

#[tokio::test]
async fn add_example_refuses_a_marker_it_would_write_and_takes_one_it_writes_itself() {
    let server = start(&[]).await;
    let base = json!({"path": "keyed.yml", "name": "one", "status": 200, "environment": "dev"});
    for (key, value) in [
        ("body", json!("{\"token\": \"<secret>\"}")),
        ("name", json!("<secret>")),
        ("description", json!("got <redacted>")),
        ("status_text", json!("<secret>")),
        ("headers", json!([{"name": "X-Echo", "value": "<secret>"}])),
        (
            "headers",
            json!([{"name": "X-Echo", "value": "<redacted>"}]),
        ),
    ] {
        let mut args = base.clone();
        args[key] = value;
        refused(&server, "add_example", args).await;
    }
    // A cookie or credential header is masked by the tool whatever is sent, so its masked
    // form read from a response is what would be written anyway.
    let mut args = base.clone();
    args["headers"] = json!([
        {"name": "Set-Cookie", "value": "sid=[redacted]; Path=/"},
        {"name": "Authorization", "value": "Bearer <secret>"},
    ]);
    server.ok("add_example", args).await;
    let text = disk(&server, "keyed.yml");
    assert!(text.contains("sid=[redacted]"), "{text}");
    assert!(!text.contains("<secret>"), "{text}");
}

#[tokio::test]
async fn session_state_refuses_a_marker() {
    let server = start(&[]).await;
    refused(
        &server,
        "set_runtime_variable",
        json!({"name": "token", "value": "Bearer <secret>"}),
    )
    .await;
    assert_eq!(
        server.ok("list_runtime_variables", json!({})).await["variables"],
        json!([])
    );
    for (key, value) in [
        ("value", "<redacted>"),
        ("name", "<secret>"),
        ("path", "/<secret>"),
    ] {
        let mut args = json!({"url": "http://127.0.0.1:9/a", "name": "sid", "value": "v"});
        args[key] = json!(value);
        refused(&server, "set_cookie", args).await;
    }
    assert_eq!(
        server.ok("list_cookies", json!({})).await["cookies"],
        json!([])
    );
}
