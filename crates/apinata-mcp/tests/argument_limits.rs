//! Every tool refuses an over-long path or environment name before it does any work, with one
//! wording, and takes a value exactly at the limit.

use crate::common;

use common::{ROOT, TestServer, text};
use serde_json::{Map, Value, json};

const PATH_LIMIT: usize = 4096;
const ENVIRONMENT_LIMIT: usize = 256;
/// Tools whose `path` is a cookie's path, which a server sets and no file system bounds.
const COOKIE_TOOLS: [&str; 2] = ["set_cookie", "delete_cookie"];

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: http://127.0.0.1:9/\n",
        ),
    ])
    .await
}

/// The start of a message that may repeat a very long value.
fn cut(message: &str) -> String {
    message.chars().take(120).collect()
}

/// What a call answers, whether a tool error or a protocol error.
async fn reply(server: &TestServer, tool: &str, args: Value) -> String {
    match server.try_call(tool, args).await {
        Ok(result) => text(&result),
        Err(e) => e,
    }
}

#[tokio::test]
async fn every_tool_with_a_path_or_environment_refuses_one_over_its_limit() {
    let server = start().await;
    let tools = server.tools().await;
    assert!(tools.len() > 20, "{} tools", tools.len());
    let (mut tried, mut missed) = (0, Vec::new());
    for tool in &tools {
        let Some(props) = tool
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
        else {
            continue;
        };
        for (name, limit, noun) in [
            ("path", PATH_LIMIT, "a path of at most 4096 bytes"),
            (
                "environment",
                ENVIRONMENT_LIMIT,
                "an environment name of at most 256 bytes",
            ),
        ] {
            if !props.contains_key(name) || (name == "path" && COOKIE_TOOLS.contains(&&*tool.name))
            {
                continue;
            }
            tried += 1;
            let mut args = Map::new();
            args.insert(name.to_owned(), json!("x".repeat(limit + 1)));
            let message = reply(&server, &tool.name, Value::Object(args)).await;
            let wanted = format!(
                "the {name} is {} bytes; {} takes {noun}",
                limit + 1,
                tool.name
            );
            if !message.starts_with(&wanted) {
                let cut: String = message.chars().take(120).collect();
                missed.push(format!("{} {name}: {cut}", tool.name));
            }
        }
    }
    assert!(tried > 30, "only {tried} arguments tried");
    assert!(
        missed.is_empty(),
        "no size refusal from:\n{}",
        missed.join("\n")
    );
}

#[tokio::test]
async fn a_read_tool_refuses_without_saying_that_nothing_was_written() {
    let server = start().await;
    let message = server
        .err("read_request", json!({"path": "p".repeat(PATH_LIMIT + 1)}))
        .await;
    assert_eq!(
        message,
        "the path is 4097 bytes; read_request takes a path of at most 4096 bytes"
    );
    let args = json!({"path": "r.yml", "target": "curl", "environment": "e".repeat(257)});
    let message = server.err("generate_code", args).await;
    assert_eq!(
        message,
        "the environment is 257 bytes; generate_code takes an environment name of at most 256 \
         bytes"
    );
}

#[tokio::test]
async fn a_tool_that_writes_files_says_that_nothing_was_written() {
    let server = start().await;
    let message = server
        .err("delete_item", json!({"path": "p".repeat(PATH_LIMIT + 1)}))
        .await;
    assert_eq!(
        message,
        "the path is 4097 bytes; delete_item takes a path of at most 4096 bytes; nothing was \
         written"
    );
    assert!(server.root().join("r.yml").exists());
}

#[tokio::test]
async fn a_path_or_environment_under_another_name_is_limited_too() {
    let server = start().await;
    let long = "p".repeat(PATH_LIMIT + 1);
    for (tool, args, wanted) in [
        (
            "create_folder",
            json!({"parent": long, "name": "new"}),
            "`parent` is 4097 bytes; create_folder takes a path of at most 4096 bytes; nothing \
             was written",
        ),
        (
            "move_item",
            json!({"path": "r.yml", "before": long}),
            "`before` is 4097 bytes; move_item takes a path of at most 4096 bytes; nothing was \
             written",
        ),
        (
            "git_commit",
            json!({"message": "m", "paths": ["r.yml", long]}),
            "a `paths` entry is 4097 bytes; git_commit takes a path of at most 4096 bytes",
        ),
        (
            "check_collection",
            json!({"env": "e".repeat(257)}),
            "`env` is 257 bytes; check_collection takes an environment name of at most 256 bytes",
        ),
        (
            "read_environment",
            json!({"name": "e".repeat(257)}),
            "`name` is 257 bytes; read_environment takes an environment name of at most 256 \
             bytes",
        ),
        (
            "rename_environment",
            json!({"from": "dev", "to": "e".repeat(257)}),
            "`to` is 257 bytes; rename_environment takes an environment name of at most 256 \
             bytes; nothing was written",
        ),
    ] {
        assert_eq!(server.err(tool, args).await, wanted, "{tool}");
    }
}

#[tokio::test]
async fn a_value_exactly_at_its_limit_passes_the_size_check() {
    let server = start().await;
    // No file name is this long, so each call gets as far as looking the item up.
    let path = "p".repeat(PATH_LIMIT);
    let message = server.err("read_request", json!({"path": path})).await;
    assert!(message.starts_with("no request at "), "{message}");
    let message = server.err("delete_item", json!({"path": path})).await;
    assert!(message.starts_with("no such item: "), "{message}");
    let args = json!({"path": "r.yml", "target": "curl", "environment": "e".repeat(256)});
    let message = server.err("generate_code", args).await;
    assert!(!message.contains(" bytes; "), "{message}");
    assert!(message.contains(&"e".repeat(256)), "{message}");
    let args = json!({"from": "e".repeat(256), "to": "next"});
    let message = server.err("rename_environment", args).await;
    assert!(!message.contains(" bytes; "), "{message}");
}

#[tokio::test]
async fn a_name_that_is_not_an_environment_keeps_its_own_rules() {
    let server = start().await;
    let args = json!({"parent": "", "name": "n".repeat(300)});
    let message = reply(&server, "create_folder", args).await;
    assert!(!message.contains("environment name"), "{message}");
}

#[tokio::test]
async fn an_unknown_tool_is_still_reported_as_unknown() {
    let server = start().await;
    let long = json!({"path": "p".repeat(PATH_LIMIT + 1)});
    let short = json!({"path": "r.yml"});
    assert_eq!(
        reply(&server, "no_such_tool", long).await,
        reply(&server, "no_such_tool", short).await
    );
}

#[tokio::test]
async fn the_path_is_reported_before_the_environment_whatever_the_key_order() {
    let server = start().await;
    let mut args = Map::new();
    args.insert("environment".to_owned(), json!("e".repeat(257)));
    args.insert("path".to_owned(), json!("p".repeat(4097)));
    let message = server.err("send_request", Value::Object(args)).await;
    assert!(message.starts_with("the path is 4097 bytes; "), "{message}");
}

#[tokio::test]
async fn a_cookie_path_is_not_a_collection_path_and_keeps_its_own_rules() {
    let server = start().await;
    let long = format!("/{}", "c".repeat(PATH_LIMIT));
    let args = json!({"domain": "127.0.0.1", "path": long, "name": "sid"});
    let message = reply(&server, "delete_cookie", args).await;
    assert!(!message.contains(" bytes; "), "{}", cut(&message));
    let args = json!({"url": "http://127.0.0.1:9/", "name": "sid", "value": "1", "path": long});
    let message = reply(&server, "set_cookie", args).await;
    assert!(!message.contains(" bytes; "), "{}", cut(&message));
}

#[tokio::test]
async fn a_take_spec_entry_is_measured_without_its_field_list() {
    let server = start().await;
    let call = |entry: String| json!({"text": "{}", "update": true, "take_spec": [entry]});
    let at = format!("{}:headers,body", "p".repeat(PATH_LIMIT));
    let message = reply(&server, "import_collection", call(at)).await;
    assert!(!message.contains(" bytes; "), "{}", cut(&message));
    let over = format!("{}:headers", "p".repeat(PATH_LIMIT + 1));
    assert_eq!(
        server.err("import_collection", call(over)).await,
        "a `take_spec` entry is 4097 bytes; import_collection takes a path of at most 4096 \
         bytes; nothing was written"
    );
}

#[tokio::test]
async fn a_take_spec_entry_cannot_hide_its_size_behind_a_colon() {
    let server = start().await;
    let call = |entry: String| json!({"text": "{}", "update": true, "take_spec": [entry]});
    // Neither a long field list nor a path after a colon is left unmeasured.
    for entry in [
        format!("a:{}", "x".repeat(PATH_LIMIT)),
        format!("a:{}", "p/".repeat(PATH_LIMIT / 2)),
        format!("a:{}", "p.".repeat(PATH_LIMIT / 2)),
    ] {
        let message = reply(&server, "import_collection", call(entry)).await;
        assert!(
            message.starts_with("a `take_spec` entry is 4098 bytes; import_collection takes"),
            "{}",
            cut(&message)
        );
    }
}
