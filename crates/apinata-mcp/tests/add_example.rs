//! `add_example`: a response example written by hand, masked like a saved one.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::{Value, json};

const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
const TOKEN: &str = "hand-Secret-591";
const USERS: &str =
    "info:\n  name: users\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"/users\"\n";
const KEYED: &str = "info:\n  name: keyed\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://api.test/keyed\"\n  headers:\n    - name: X-Token\n      value: \"{{token}}\"\n";
const QUERY: &str =
    "info:\n  name: q\n  type: graphql\n  seq: 3\ngraphql:\n  url: \"http://api.test/graphql\"\n";

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("users.yml", USERS),
        ("keyed.yml", KEYED),
        ("q.yml", QUERY),
    ])
    .await
}

fn disk(server: &TestServer, rel: &str) -> String {
    std::fs::read_to_string(server.root().join(rel)).expect("file")
}

/// Call `add_example` with `args`, require a refusal that wrote nothing to `rel`.
async fn refused(server: &TestServer, rel: &str, args: Value) -> String {
    let before = disk(server, rel);
    let message = server.err("add_example", args).await;
    assert_eq!(disk(server, rel), before, "a refusal writes nothing");
    message
}

#[tokio::test]
async fn an_example_is_written_and_listed() {
    let server = start().await;
    let added = server
        .ok(
            "add_example",
            json!({
                "path": "users.yml",
                "name": "  two users  ",
                "description": "the happy path",
                "status": 200,
                "status_text": "OK",
                "headers": [{"name": "Content-Type", "value": "application/json"}],
                "body": "{\"users\":[1,2]}"
            }),
        )
        .await;
    assert_eq!(
        added,
        json!({
            "path": "users.yml",
            "name": "two users",
            "index": 0,
            "body_kind": "json",
            "masked": [],
            "warnings": []
        })
    );
    let text = disk(&server, "users.yml");
    assert!(text.contains("examples:"), "{text}");
    assert!(
        text.contains("{\"users\":[1,2]}"),
        "kept as written: {text}"
    );
    let read = server
        .ok("read_request", json!({"path": "users.yml"}))
        .await;
    assert_eq!(read["examples"][0]["name"], "two users");
    assert_eq!(read["examples"][0]["status"], 200);

    let second = server
        .ok(
            "add_example",
            json!({"path": "users.yml", "name": "none", "status": 204}),
        )
        .await;
    assert_eq!(second["index"], 1);
    assert!(second.get("body_kind").is_none(), "{second}");
}

#[tokio::test]
async fn json_that_does_not_parse_is_kept_with_a_warning() {
    let server = start().await;
    let added = server
        .ok(
            "add_example",
            json!({
                "path": "users.yml",
                "name": "broken",
                "status": 200,
                "headers": [{"name": "content-type", "value": "application/json"}],
                "body": "{\"users\": [1,"
            }),
        )
        .await;
    assert_eq!(added["body_kind"], "json");
    let warnings = added["warnings"].to_string();
    assert!(warnings.contains("not valid JSON"), "{warnings}");
    assert!(disk(&server, "users.yml").contains("[1,"));
}

#[tokio::test]
async fn secrets_cookies_and_credentials_are_masked() {
    let server = start().await;
    server.set_secret("dev", "token", TOKEN);
    let added = server
        .ok(
            "add_example",
            json!({
                "path": "keyed.yml",
                "name": "leaky",
                "status": 200,
                "environment": "dev",
                "headers": [
                    {"name": "Content-Type", "value": "text/plain"},
                    {"name": "Authorization", "value": "Bearer abc.def-123"},
                    {"name": "Set-Cookie", "value": "sid=cookie-Value-77; Path=/"},
                    {"name": "X-Echo", "value": TOKEN}
                ],
                "body": format!("token is {TOKEN}")
            }),
        )
        .await;
    assert_eq!(
        added["masked"],
        json!(["Authorization", "Set-Cookie", "X-Echo"])
    );
    assert!(
        added["warnings"].to_string().contains("placeholder"),
        "{added}"
    );
    assert!(!added.to_string().contains(TOKEN), "{added}");
    let text = disk(&server, "keyed.yml");
    for hidden in [TOKEN, "cookie-Value-77", "abc.def-123"] {
        assert!(!text.contains(hidden), "{hidden} was written:\n{text}");
    }
    assert!(text.contains("token is {{token}}"), "{text}");
}

#[tokio::test]
async fn a_dropped_content_length_does_not_shift_the_masked_names() {
    let server = start().await;
    server.set_secret("dev", "token", TOKEN);
    let added = server
        .ok(
            "add_example",
            json!({
                "path": "keyed.yml",
                "name": "sized",
                "status": 200,
                "environment": "dev",
                "headers": [
                    {"name": "X-Plain", "value": "kept"},
                    {"name": "Content-Length", "value": "24"},
                    {"name": "X-After", "value": "also kept"},
                    {"name": "X-Echo", "value": TOKEN}
                ],
                "body": format!("token is {TOKEN}")
            }),
        )
        .await;
    // The body changed, so its recorded length is gone; only X-Echo was masked.
    assert_eq!(added["masked"], json!(["X-Echo"]));
    let text = disk(&server, "keyed.yml");
    assert!(!text.contains("Content-Length"), "{text}");
    assert!(text.contains("also kept"), "{text}");
    assert!(!text.contains(TOKEN), "{text}");
}

#[tokio::test]
async fn secrets_that_cannot_be_checked_refuse_the_write() {
    let server = start().await;
    // `token` has no value, so the request does not resolve and its secrets are unknown.
    for args in [
        json!({"path": "keyed.yml", "name": "x", "status": 200, "environment": "dev"}),
        json!({"path": "keyed.yml", "name": "x", "status": 200}),
        json!({"path": "keyed.yml", "name": "x", "status": 200, "environment": "missing"}),
    ] {
        let message = refused(&server, "keyed.yml", args).await;
        assert!(
            message.contains("could not check for secret values"),
            "{message}"
        );
        assert!(message.ends_with("nothing was written"), "{message}");
        assert!(!message.contains("nothing was sent"), "{message}");
    }
}

#[tokio::test]
async fn invalid_values_are_refused_and_nothing_is_written() {
    let server = start().await;
    let png = json!([{"name": "Content-Type", "value": "image/png"}]);
    let cases = [
        (
            json!({"path": "users.yml", "name": "x", "status": 99}),
            "between 100 and 599",
        ),
        (
            json!({"path": "users.yml", "name": "x", "status": 200, "status_text": "OK\nX: 1"}),
            "status text",
        ),
        (
            json!({"path": "users.yml", "name": "x", "status": 200,
                   "headers": [{"name": "bad name", "value": "v"}]}),
            "header 1",
        ),
        (
            json!({"path": "users.yml", "name": "x", "status": 200, "headers": png, "body": "x"}),
            "binary bodies cannot be written by hand",
        ),
    ];
    for (args, expected) in cases {
        let message = refused(&server, "users.yml", args).await;
        assert!(message.contains(expected), "{message}");
        assert!(message.ends_with("nothing was written"), "{message}");
    }
}

#[tokio::test]
async fn a_blank_or_taken_name_and_a_missing_request_are_refused() {
    let server = start().await;
    server
        .ok(
            "add_example",
            json!({"path": "users.yml", "name": "one", "status": 200}),
        )
        .await;
    let taken = json!({"path": "users.yml", "name": " one ", "status": 201});
    let message = refused(&server, "users.yml", taken).await;
    assert!(message.contains("already"), "{message}");
    let blank = json!({"path": "users.yml", "name": "  ", "status": 200});
    let message = refused(&server, "users.yml", blank).await;
    assert!(message.contains("must not be blank"), "{message}");
    let missing = server
        .err(
            "add_example",
            json!({"path": "nope.yml", "name": "x", "status": 200}),
        )
        .await;
    assert!(missing.contains("nope.yml"), "{missing}");
    let graphql = json!({"path": "q.yml", "name": "x", "status": 200});
    refused(&server, "q.yml", graphql).await;
}

#[tokio::test]
async fn a_secret_in_the_name_description_or_status_text_is_replaced() {
    let server = start().await;
    server.set_secret("dev", "token", TOKEN);
    let added = server
        .ok(
            "add_example",
            json!({
                "path": "keyed.yml",
                "name": format!("for {TOKEN}"),
                "description": format!("uses {TOKEN}"),
                "status": 200,
                "status_text": format!("OK {TOKEN}"),
                "environment": "dev"
            }),
        )
        .await;
    assert_eq!(added["name"], "for {{token}}");
    assert!(!added.to_string().contains(TOKEN), "{added}");
    let text = disk(&server, "keyed.yml");
    assert!(!text.contains(TOKEN), "{text}");
    for kept in ["for {{token}}", "uses {{token}}", "OK {{token}}"] {
        assert!(text.contains(kept), "{kept} missing:\n{text}");
    }
}

#[tokio::test]
async fn a_request_that_is_not_http_is_named_as_such() {
    let server = start().await;
    let args = json!({"path": "q.yml", "name": "x", "status": 200});
    let message = refused(&server, "q.yml", args).await;
    assert!(message.contains("no HTTP request at"), "{message}");
}

#[tokio::test]
async fn the_tool_is_listed_as_a_closed_world_write() {
    let server = start().await;
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "add_example")
        .expect("listed");
    let a = tool.annotations.as_ref().expect("annotations");
    assert_ne!(a.read_only_hint, Some(true));
    assert_eq!(a.open_world_hint, Some(false));
    assert_eq!(a.destructive_hint, Some(false));
    assert!(tool.output_schema.is_some());
    let description = tool.description.as_deref().unwrap_or_default();
    assert!(
        !description.to_lowercase().contains("bruno"),
        "{description}"
    );
}

/// A raw HTTP/1.1 GET to the mock on 127.0.0.1:`port`; the whole reply, head and body.
async fn raw_get(port: u16, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    String::from_utf8_lossy(&raw).into_owned()
}

#[tokio::test]
async fn the_mock_serves_a_hand_written_example() {
    let server = start().await;
    // Before any example the mock has no route for the request.
    let empty = server.ok("mock_start", json!({})).await;
    assert_eq!(empty["routes"], json!([]));
    server.ok("mock_stop", json!({})).await;

    server
        .ok(
            "add_example",
            json!({
                "path": "users.yml",
                "name": "teapot",
                "status": 418,
                "headers": [
                    {"name": "Content-Type", "value": "application/json"},
                    {"name": "X-Mock", "value": "by-hand"}
                ],
                "body": "{\"users\":[]}"
            }),
        )
        .await;
    let started = server.ok("mock_start", json!({})).await;
    let port = common::port_of(started["url"].as_str().expect("url"));
    let reply = raw_get(port, "/users").await;
    assert!(reply.starts_with("HTTP/1.1 418"), "{reply}");
    assert!(
        reply.to_ascii_lowercase().contains("x-mock: by-hand"),
        "{reply}"
    );
    assert!(reply.contains("{\"users\":[]}"), "{reply}");
}

#[tokio::test]
async fn a_body_of_2_mib_is_refused_and_one_byte_less_is_saved() {
    let server = start().await;
    let limit = 2 * 1024 * 1024;
    let message = refused(
        &server,
        "users.yml",
        json!({"path": "users.yml", "name": "big", "status": 200, "body": "a".repeat(limit)}),
    )
    .await;
    assert!(message.contains("under 2 MiB"), "{message}");
    assert!(message.ends_with("nothing was written"), "{message}");
    assert!(message.len() < 200, "the body is not echoed");
    server
        .ok(
            "add_example",
            json!({"path": "users.yml", "name": "big", "status": 200, "body": "a".repeat(limit - 1)}),
        )
        .await;
}

#[tokio::test]
async fn a_request_that_is_not_http_is_refused_before_its_secrets_are_resolved() {
    // The URL holds a variable nothing defines, so resolving this request's secrets fails.
    let query =
        "info:\n  name: g\n  type: graphql\n  seq: 4\ngraphql:\n  url: \"{{nowhere}}/graphql\"\n";
    let server = TestServer::start(&[("opencollection.yml", ROOT), ("g.yml", query)]).await;
    let message = server
        .err(
            "add_example",
            json!({"path": "g.yml", "name": "x", "status": 200}),
        )
        .await;
    assert!(message.contains("no HTTP request at"), "{message}");
    assert!(!message.contains("secret values"), "{message}");
}

#[tokio::test]
async fn every_refusal_says_nothing_was_written() {
    let server = start().await;
    server
        .ok(
            "add_example",
            json!({"path": "users.yml", "name": "one", "status": 200}),
        )
        .await;
    let cases = [
        (
            json!({"path": "../users.yml", "name": "x", "status": 200}),
            "invalid item path",
        ),
        (
            json!({"path": "nope.yml", "name": "x", "status": 200}),
            "no HTTP request at",
        ),
        (
            json!({"path": "q.yml", "name": "x", "status": 200}),
            "no HTTP request at",
        ),
        (
            json!({"path": "users.yml", "name": " ", "status": 200}),
            "must not be blank",
        ),
        (
            json!({"path": "users.yml", "name": "one", "status": 200}),
            "users.yml already has an example named `one`",
        ),
    ];
    for (args, expected) in cases {
        let message = refused(&server, "users.yml", args).await;
        assert!(message.contains(expected), "{message}");
        assert!(message.ends_with("; nothing was written"), "{message}");
    }
}

#[tokio::test]
async fn a_name_over_256_bytes_is_refused_and_one_of_256_is_saved() {
    let server = start().await;
    let args = |name: String| json!({"path": "users.yml", "name": name, "status": 200});
    let message = refused(&server, "users.yml", args("n".repeat(257))).await;
    assert_eq!(
        message,
        "the name is 257 bytes; add_example takes a name of at most 256 bytes; nothing was written"
    );
    let added = server.ok("add_example", args("n".repeat(256))).await;
    assert_eq!(added["name"], "n".repeat(256));
}

#[tokio::test]
async fn a_description_over_16_kib_is_refused_and_one_of_16_kib_is_saved() {
    let server = start().await;
    let limit = 16 * 1024;
    let args = |name: &str, description: String| json!({"path": "users.yml", "name": name, "description": description, "status": 200});
    let message = refused(&server, "users.yml", args("long", "d".repeat(limit + 1))).await;
    assert_eq!(
        message,
        "the description is 16385 bytes; add_example takes a description of at most 16 KiB; \
         nothing was written"
    );
    server
        .ok("add_example", args("fits", "d".repeat(limit)))
        .await;
    assert!(disk(&server, "users.yml").contains(&"d".repeat(limit)));
}

#[tokio::test]
async fn a_path_over_4096_bytes_is_refused_and_one_of_4096_passes_the_size_check() {
    let server = start().await;
    let args = |path: String| json!({"path": path, "name": "x", "status": 200});
    let message = refused(&server, "users.yml", args("p".repeat(4097))).await;
    assert_eq!(
        message,
        "the path is 4097 bytes; add_example takes a path of at most 4096 bytes; nothing was \
         written"
    );
    // No file name is this long, so the path is looked up and not found.
    let message = refused(&server, "users.yml", args("p".repeat(4096))).await;
    assert!(message.starts_with("no HTTP request at "), "{message}");
    assert!(message.ends_with("; nothing was written"), "{message}");
}

#[tokio::test]
async fn an_environment_over_256_bytes_is_refused_and_one_of_256_passes_the_size_check() {
    let server = start().await;
    let args = |environment: String| json!({"path": "users.yml", "name": "x", "status": 200, "environment": environment});
    let message = refused(&server, "users.yml", args("e".repeat(257))).await;
    assert_eq!(
        message,
        "the environment is 257 bytes; add_example takes an environment name of at most 256 \
         bytes; nothing was written"
    );
    // No environment has this name, so the call gets as far as looking it up.
    let message = refused(&server, "users.yml", args("e".repeat(256))).await;
    assert!(
        message.starts_with("could not check for secret values: "),
        "{message}"
    );
    assert!(message.ends_with("; nothing was written"), "{message}");
}

// A directory that takes no new file fails the save before the request file is replaced.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_write_says_the_request_file_was_not_changed() {
    let server =
        TestServer::start(&[("opencollection.yml", ROOT), ("locked/users.yml", USERS)]).await;
    let folder = server.root().join("locked");
    let guard = common::ModeGuard::set(&folder, 0o555);
    // Permissions are not enforced for root, so the failure cannot be staged there.
    if std::fs::write(folder.join("probe"), "").is_ok() {
        return;
    }
    let before = disk(&server, "locked/users.yml");
    let args = json!({"path": "locked/users.yml", "name": "x", "status": 200});
    let message = server.err("add_example", args).await;
    let after = disk(&server, "locked/users.yml");
    let left: Vec<_> = (std::fs::read_dir(&folder).expect("folder"))
        .map(|e| e.expect("entry").file_name())
        .collect();
    guard.restore();
    assert!(
        message.ends_with("; the request file was not changed"),
        "{message}"
    );
    assert!(message.contains("users.yml"), "{message}");
    assert_eq!(after, before);
    assert_eq!(left, ["users.yml"], "no temporary file is left");
}

#[tokio::test]
async fn a_blank_name_is_refused_before_the_secrets_are_resolved() {
    let server = start().await;
    // `token` has no value, so resolving this request's secrets would fail.
    let args = json!({"path": "keyed.yml", "name": "  ", "status": 200, "environment": "dev"});
    let message = refused(&server, "keyed.yml", args).await;
    assert!(message.contains("must not be blank"), "{message}");
    assert!(!message.contains("secret values"), "{message}");
    // A byte order mark alone is blank to the save, so it is blank here too.
    let args = json!({"path": "keyed.yml", "name": "\u{feff}", "status": 200});
    let message = refused(&server, "keyed.yml", args).await;
    assert!(message.contains("must not be blank"), "{message}");
}

#[tokio::test]
async fn the_tool_and_its_parameters_name_the_name_and_description_limits() {
    let server = start().await;
    let tools = server.tools().await;
    let tool = (tools.iter().find(|t| t.name == "add_example")).expect("listed");
    let description = tool.description.as_deref().unwrap_or_default();
    assert!(description.contains("256 bytes"), "{description}");
    assert!(description.contains("16 KiB"), "{description}");
    let schema = serde_json::to_value(&tool.input_schema).expect("schema");
    let doc = |field: &str| schema["properties"][field]["description"].to_string();
    assert!(doc("name").contains("256 bytes at most"), "{schema}");
    assert!(doc("description").contains("16 KiB at most"), "{schema}");
    assert!(description.contains("4096 bytes"), "{description}");
    assert!(doc("path").contains("4096 bytes at most"), "{schema}");
    assert!(doc("environment").contains("256 bytes at most"), "{schema}");
    assert!(description.contains("was not changed"), "{description}");
}
