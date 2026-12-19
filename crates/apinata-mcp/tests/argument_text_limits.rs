//! Names, URLs, texts and nested paths are refused over their limit before anything is written,
//! while a value the file already holds stays editable.

use crate::common;

use common::{ROOT, TestServer, text};
use serde_json::{Value, json};
use std::fs;

const R: &str =
    "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: http://127.0.0.1:9/\n";
const KIB: usize = 1024;
const MIB: usize = 1024 * 1024;

async fn start() -> TestServer {
    TestServer::start(&[("opencollection.yml", ROOT), ("r.yml", R)]).await
}

/// A request whose first header has a name longer than a tool now takes.
fn with_long_header(name: &str) -> String {
    format!("{R}  headers:\n    - name: {name}\n      value: old\n")
}

/// What a call answers, whether a tool error or a protocol error, without a long value.
async fn reply(server: &TestServer, tool: &str, args: Value) -> String {
    let message = match server.try_call(tool, args).await {
        Ok(result) => text(&result),
        Err(e) => e,
    };
    message.chars().take(200).collect()
}

#[tokio::test]
async fn a_file_path_inside_a_request_document_is_refused_over_the_path_limit() {
    let server = start().await;
    let body = |size: usize| {
        json!({"path": "r.yml", "body": {"type": "file", "files": [
            {"path": "ok.bin", "content_type": "", "selected": false},
            {"path": "p".repeat(size), "content_type": "", "selected": true},
        ]}})
    };
    assert_eq!(
        server.err("update_request", body(4097)).await,
        "`body.files[1].path` is 4097 bytes; update_request takes a path of at most 4096 bytes; \
         nothing was written"
    );
    assert_eq!(fs::read_to_string(server.root().join("r.yml")).unwrap(), R);
    let message = reply(&server, "update_request", body(4096)).await;
    assert!(!message.contains(" bytes; "), "{message}");
}

#[tokio::test]
async fn a_multipart_file_path_and_a_field_name_are_limited_too() {
    let server = start().await;
    let field = |name: String, path: String| {
        json!({"path": "r.yml", "body": {"type": "multipart", "fields": [
            {"name": name, "value": {"type": "files", "paths": [path]}, "content_type": ""},
        ]}})
    };
    assert_eq!(
        server
            .err("update_request", field("f".into(), "p".repeat(4097)))
            .await,
        "`body.fields[0].value.paths[0]` is 4097 bytes; update_request takes a path of at most \
         4096 bytes; nothing was written"
    );
    assert_eq!(
        server
            .err("update_request", field("f".repeat(1025), "a.bin".into()))
            .await,
        "`body.fields[0].name` is 1025 bytes; update_request takes a name of at most 1024 bytes; \
         nothing was written"
    );
    assert_eq!(fs::read_to_string(server.root().join("r.yml")).unwrap(), R);
}

#[tokio::test]
async fn free_text_arguments_are_refused_over_their_limit() {
    let server = start().await;
    for (tool, args, wanted) in [
        (
            "git_commit",
            json!({"message": "m".repeat(64 * KIB + 1)}),
            "`message` is 65537 bytes; git_commit takes a short text of at most 64 KiB",
        ),
        (
            "search",
            json!({"query": "q".repeat(64 * KIB + 1)}),
            "`query` is 65537 bytes; search takes a short text of at most 64 KiB",
        ),
        (
            "create_request",
            json!({"parent": "", "name": "n", "url": "u".repeat(64 * KIB + 1)}),
            "`url` is 65537 bytes; create_request takes a URL of at most 64 KiB; nothing was \
             written",
        ),
        (
            "create_request",
            json!({"parent": "", "name": "n".repeat(1025)}),
            "`name` is 1025 bytes; create_request takes a name of at most 1024 bytes; nothing \
             was written",
        ),
        (
            "save_example",
            json!({"path": "r.yml", "name": "e", "description": "d".repeat(64 * KIB + 1)}),
            "`description` is 65537 bytes; save_example takes a short text of at most 64 KiB; \
             nothing was written",
        ),
        (
            "send_request",
            json!({"path": "r.yml", "vars": {"token": "v".repeat(2 * MIB + 1)}}),
            "`vars.token` is 2097153 bytes; send_request takes a text of at most 2 MiB",
        ),
        (
            "send_request",
            json!({"path": "r.yml", "vars": {"k".repeat(1025): "v"}}),
            "a key of `vars` is 1025 bytes; send_request takes a name of at most 1024 bytes",
        ),
        (
            "update_request",
            json!({"path": "r.yml", "docs": "d".repeat(2 * MIB + 1)}),
            "`docs` is 2097153 bytes; update_request takes a text of at most 2 MiB; nothing was \
             written",
        ),
        (
            "update_folder",
            json!({"path": "", "auth": {"type": "bearer", "token": "t".repeat(2 * MIB + 1)}}),
            "`auth.token` is 2097153 bytes; update_folder takes a text of at most 2 MiB; nothing \
             was written",
        ),
    ] {
        assert_eq!(server.err(tool, args).await, wanted, "{tool}");
    }
    assert_eq!(fs::read_to_string(server.root().join("r.yml")).unwrap(), R);
    assert!(!server.root().join("n.yml").exists());
}

#[tokio::test]
async fn a_text_exactly_at_its_limit_is_saved() {
    let server = start().await;
    let docs = "d".repeat(2 * MIB);
    let doc = server
        .ok("update_request", json!({"path": "r.yml", "docs": docs}))
        .await;
    assert_eq!(doc["docs"].as_str().map(str::len), Some(2 * MIB));
    let name = "n".repeat(1024);
    let doc = server
        .ok("update_request", json!({"path": "r.yml", "name": name}))
        .await;
    assert_eq!(doc["name"].as_str().map(str::len), Some(1024));
}

#[tokio::test]
async fn an_environment_variable_value_is_limited_and_nothing_is_written() {
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", "name: dev\nvariables: []\n"),
    ])
    .await;
    let args = json!({"name": "dev", "set": [{"name": "a", "value": "v".repeat(2 * MIB + 1)}]});
    assert_eq!(
        server.err("update_environment", args).await,
        "`set[0].value` is 2097153 bytes; update_environment takes a text of at most 2 MiB; \
         nothing was written"
    );
    let disk = fs::read_to_string(server.root().join("environments/dev.yml")).unwrap();
    assert_eq!(disk, "name: dev\nvariables: []\n");
}

#[tokio::test]
async fn a_longer_value_already_in_the_file_is_read_and_left_alone_by_an_edit() {
    let long = "h".repeat(3000);
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &with_long_header(&long)),
    ])
    .await;
    let read = server.ok("read_request", json!({"path": "r.yml"})).await;
    assert_eq!(read["headers"][0]["name"], long);
    let doc = server
        .ok("update_request", json!({"path": "r.yml", "docs": "notes"}))
        .await;
    assert_eq!(doc["headers"][0]["name"], long);
    assert_eq!(doc["docs"], "notes");
}

#[tokio::test]
async fn a_section_sent_back_whole_may_carry_the_longer_value_it_was_read_with() {
    let long = "h".repeat(3000);
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &with_long_header(&long)),
    ])
    .await;
    let read = server.ok("read_request", json!({"path": "r.yml"})).await;
    let mut headers = read["headers"].as_array().expect("headers").clone();
    headers.insert(
        0,
        json!({"name": "Accept", "value": "*/*", "enabled": true}),
    );
    let doc = server
        .ok(
            "update_request",
            json!({"path": "r.yml", "headers": headers}),
        )
        .await;
    assert_eq!(doc["headers"][0]["name"], "Accept");
    assert_eq!(doc["headers"][1]["name"], long);
    // The whole read echoed back applies as well.
    let mut echo = server.ok("read_request", json!({"path": "r.yml"})).await;
    echo["path"] = json!("r.yml");
    echo["docs"] = json!("echoed");
    let doc = server.ok("update_request", echo).await;
    assert_eq!(doc["docs"], "echoed");
    assert_eq!(doc["headers"][1]["name"], long);
}

#[tokio::test]
async fn a_new_over_long_value_is_refused_beside_the_one_the_file_holds() {
    let long = "h".repeat(3000);
    let file = with_long_header(&long);
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("r.yml", &file)]).await;
    let headers = json!([
        {"name": long, "value": "old", "enabled": true},
        {"name": "i".repeat(3000), "value": "new", "enabled": true},
    ]);
    assert_eq!(
        server
            .err(
                "update_request",
                json!({"path": "r.yml", "headers": headers})
            )
            .await,
        "`headers[1].name` is 3000 bytes; update_request takes a name of at most 1024 bytes; \
         nothing was written"
    );
    assert_eq!(
        fs::read_to_string(server.root().join("r.yml")).unwrap(),
        file
    );
}

#[tokio::test]
async fn one_call_takes_at_most_eight_mebibytes_of_text() {
    let server = start().await;
    let vars: serde_json::Map<String, Value> = (0..5)
        .map(|i| (format!("v{i}"), json!("x".repeat(2 * MIB))))
        .collect();
    let message = server
        .err("send_request", json!({"path": "r.yml", "vars": vars}))
        .await;
    assert_eq!(
        message,
        "the arguments hold 10485775 bytes of text; send_request takes at most 8 MiB in one call"
    );
}

#[tokio::test]
async fn a_selector_and_an_import_text_have_no_limit_of_their_own() {
    let server = start().await;
    let args = json!({"path": "r.yml", "example": "e".repeat(5000)});
    let message = reply(&server, "delete_example", args).await;
    assert!(!message.contains(" bytes; "), "{message}");
    let curl = format!("curl http://127.0.0.1:9/ -d '{}'", "b".repeat(2 * MIB + 1));
    let message = reply(&server, "import_request", json!({"text": curl})).await;
    assert!(!message.contains(" bytes; "), "{message}");
}

#[tokio::test]
async fn a_variable_with_a_longer_name_can_still_be_changed_by_that_name() {
    let long = "v".repeat(2000);
    let file = format!("name: dev\nvariables:\n  - name: {long}\n    value: old\n");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", &file),
    ])
    .await;
    let args = json!({"name": "dev", "set": [{"name": long, "value": "new"}]});
    let doc = server.ok("update_environment", args).await;
    assert_eq!(doc["variables"][0]["value"], "new");
    // The stored name is no licence for a value of that length elsewhere.
    let args = json!({"name": "dev", "set": [{"name": "w".repeat(2000), "value": "x"}]});
    assert_eq!(
        server.err("update_environment", args).await,
        "`set[0].name` is 2000 bytes; update_environment takes a name of at most 1024 bytes; \
         nothing was written"
    );
}
