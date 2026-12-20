//! A row that was never sent still prints the hidden characters its request holds, as text
//! and as JSON, and an MCP item prints its session's warning once.

use crate::cli_grpc::{collection as grpc_collection, grpc_with, messages};
use crate::common::mcp_peer::{
    collection as mcp_collection, http_block, http_peer, item, mcp_call,
};
use crate::common::{ROOT, apinata, run_json, write_tree};
use std::path::Path;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CLIENT_SECRET: &str = "cs-77aa-SECRET";
/// 32 zero bytes as base64: the key debug builds read instead of the keychain.
const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

const IN_URL: &str = "hidden character U+202E in the URL";
/// What `send` says of every URL: it sends the URL as typed.
const ENCODE_OFF: &str = "encodeUrl: false is not supported; the URL is normalized";
const IN_VALUE: &str = "hidden character U+200B in the value of header \"X-Token\"";

/// A local address nothing listens on.
fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    format!("http://{}", listener.local_addr().expect("addr"))
}

/// A GET with a hidden character in its URL and in a header, authorised by client
/// credentials against `provider`.
fn marked_request(url: &str, provider: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}/a\u{202e}b\"\n  headers:\n    - name: X-Token\n      value: \"a\u{200b}b\"\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{provider}/token\"\n    credentials:\n      clientId: app\n      clientSecret: {CLIENT_SECRET}\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    )
}

/// `apinata run <dir> <extra>` with its token cache in a file under `dir`'s parent key.
fn run(dir: &Path, cache: &Path, extra: &[&str]) -> std::process::Output {
    apinata()
        .arg("run")
        .arg(dir)
        .args(extra)
        .env("APINATA_TEST_TOKEN_CACHE", cache)
        .env("APINATA_TEST_TOKEN_KEY", KEY)
        .output()
        .expect("runs")
}

/// The lines that start with `! `, without the mark and any indent before it.
fn marked(text: &str) -> Vec<&str> {
    (text.lines())
        .filter_map(|line| line.trim_start().strip_prefix("! "))
        .collect()
}

fn shown(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_prints_the_warnings_of_a_row_whose_token_fetch_failed() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{\"error\":\"invalid_client\"}"))
        .mount(&s)
        .await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &marked_request(&s.uri(), &s.uri())),
    ]);
    let cache = tempfile::TempDir::new().expect("tempdir");
    let cache = cache.path().join("tokens");

    let text = run(dir.path(), &cache, &[]);
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(2), "{all}");
    assert_eq!(marked(&all), [IN_URL, IN_VALUE], "{all}");
    assert!(!all.contains(CLIENT_SECRET), "{all}");

    let json = run(dir.path(), &cache, &["--format", "json"]);
    let all = shown(&json);
    assert!(!all.contains(CLIENT_SECRET), "{all}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    let row = &report["results"][0];
    assert_eq!(row["outcome"], "errored", "{row}");
    assert_eq!(
        row["warnings"],
        serde_json::json!([IN_URL, IN_VALUE]),
        "{row}"
    );
    // Only the token request went out.
    let seen = s.received_requests().await.expect("recorded");
    assert!(seen.iter().all(|r| r.url.path() == "/token"), "{seen:?}");
}

#[test]
fn run_prints_the_warnings_of_a_row_whose_token_endpoint_is_unreachable() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "r.yml",
            &marked_request("http://127.0.0.1:9", &closed_port()),
        ),
    ]);
    let cache = tempfile::TempDir::new().expect("tempdir");
    let out = run(dir.path(), &cache.path().join("tokens"), &[]);
    let all = shown(&out);
    assert_eq!(out.status.code(), Some(2), "{all}");
    assert_eq!(marked(&all), [IN_URL, IN_VALUE], "{all}");
    assert!(!all.contains(CLIENT_SECRET), "{all}");
}

#[test]
fn send_prints_the_warnings_of_a_request_that_could_not_connect() {
    let url = format!("{}/a\u{202e}b", closed_port());
    let header = "X-Token: a\u{200b}b";
    let send = |extra: &[&str]| {
        apinata()
            .args(["send", "--no-keychain", &url, "-H", header])
            .args(extra)
            .output()
            .expect("runs")
    };
    let text = send(&[]);
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(2), "{all}");
    assert_eq!(marked(&all), [ENCODE_OFF, IN_URL, IN_VALUE], "{all}");

    let json = send(&["--format", "json"]);
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    let row = &report["results"][0];
    assert_eq!(row["outcome"], "errored", "{row}");
    assert_eq!(
        row["warnings"],
        serde_json::json!([ENCODE_OFF, IN_URL, IN_VALUE]),
        "{row}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_names_an_mcp_items_session_warning_once() {
    let url = http_peer().await;
    let block = http_block(&url) + "  headers:\n    - name: X-Key\n      value: \"a\u{200b}b\"\n";
    let calls = [
        ("one", "add", r#"{"a": 1, "b": 2}"#),
        ("two", "add", r#"{"a": 2, "b": 2}"#),
        ("three", "add", r#"{"a": 3, "b": 2}"#),
    ];
    let dir = mcp_collection(&item(&block, &calls, ""));
    let warning = "hidden character U+200B in the value of header \"X-Key\"";

    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 0, "{report}");
    let rows = report["results"].as_array().expect("results");
    assert_eq!(rows.len(), 3, "{report}");
    assert_eq!(
        rows[0]["warnings"],
        serde_json::json!([warning]),
        "{report}"
    );
    assert_eq!(rows[1]["warnings"], serde_json::json!([]), "{report}");
    assert_eq!(rows[2]["warnings"], serde_json::json!([]), "{report}");

    let text = apinata().arg("run").arg(dir.path()).output().expect("runs");
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(0), "{all}");
    assert_eq!(marked(&all), [warning], "{all}");
}

/// Client-credentials auth lines against `provider`, indented under a kind's block.
fn auth(provider: &str) -> String {
    format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{provider}/token\"\n    credentials:\n      clientId: app\n      clientSecret: {CLIENT_SECRET}\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
    )
}

const IN_KEY: &str = "hidden character U+200B in the value of header \"X-Key\"";
const KEY_ROW: &str = "    - name: X-Key\n      value: \"a\u{200b}b\"\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grpc_prints_the_warning_of_a_call_whose_token_fetch_failed() {
    let under = format!("  metadata:\n{KEY_ROW}")
        + &messages(&[("m", "{\"text\":\"hi\"}")])
        + &auth(&closed_port());
    let dir = grpc_collection("http://127.0.0.1:9", "/echo.Echo/Unary", &under, "");
    let cache = tempfile::TempDir::new().expect("tempdir");
    let cache = cache.path().join("tokens").to_string_lossy().into_owned();
    let envs = [
        ("APINATA_TEST_TOKEN_CACHE", cache.as_str()),
        ("APINATA_TEST_TOKEN_KEY", KEY),
    ];
    for list in [&[][..], &["--list"][..]] {
        let text = grpc_with(&dir, list, &envs).await;
        let all = format!("{}{}", text.stdout, text.stderr);
        assert_eq!(text.code, 2, "{all}");
        assert_eq!(marked(&text.stderr), [IN_KEY], "{all}");
        assert!(text.stderr.contains("error: "), "{all}");
        assert!(!all.contains(CLIENT_SECRET), "{all}");
    }

    let json = grpc_with(&dir, &["--json"], &envs).await;
    let all = format!("{}{}", json.stdout, json.stderr);
    assert_eq!(json.code, 2, "{all}");
    assert_eq!(
        json.stdout.lines().next(),
        Some(
            serde_json::json!({ "warnings": [IN_KEY] })
                .to_string()
                .as_str()
        ),
        "{all}"
    );
    assert!(!all.contains(CLIENT_SECRET), "{all}");
}

/// `apinata <command> <dir>/<file> ARGS` with an empty token cache of its own.
fn session(command: &str, dir: &Path, file: &str, args: &[&str]) -> std::process::Output {
    let cache = tempfile::TempDir::new().expect("tempdir");
    apinata()
        .arg(command)
        .arg(dir.join(file))
        .args(args)
        .env("APINATA_TEST_TOKEN_CACHE", cache.path().join("tokens"))
        .env("APINATA_TEST_TOKEN_KEY", KEY)
        .output()
        .expect("runs")
}

/// A session command that finds no cached token still prints the request's hidden
/// characters, as text and as JSON.
fn names_the_warning_without_a_token(command: &str, dir: &Path, file: &str) {
    let text = session(command, dir, file, &["--no-messages"]);
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(2), "{all}");
    let stderr = String::from_utf8_lossy(&text.stderr);
    assert_eq!(marked(&stderr), [IN_KEY], "{all}");
    assert!(stderr.contains("error: "), "{all}");
    assert!(!all.contains(CLIENT_SECRET), "{all}");

    let json = session(command, dir, file, &["--no-messages", "--json"]);
    let all = shown(&json);
    assert_eq!(json.status.code(), Some(2), "{all}");
    assert_eq!(
        String::from_utf8_lossy(&json.stdout).lines().next(),
        Some(
            serde_json::json!({ "warnings": [IN_KEY] })
                .to_string()
                .as_str()
        ),
        "{all}"
    );
    assert!(!all.contains(CLIENT_SECRET), "{all}");
}

#[test]
fn ws_prints_the_warning_when_no_token_is_cached() {
    let under = format!("  headers:\n{KEY_ROW}") + &auth(&closed_port());
    let dir = crate::cli_ws::collection("ws://127.0.0.1:9/ws", &under, "");
    names_the_warning_without_a_token("ws", dir.path(), "w.yml");
}

#[test]
fn socketio_prints_the_warning_when_no_token_is_cached() {
    let under = format!("  headers:\n{KEY_ROW}") + &auth(&closed_port());
    let dir = crate::cli_socketio::sio_collection("http://127.0.0.1:9", &under);
    names_the_warning_without_a_token("socketio", dir.path(), "s.yml");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_call_prints_the_warning_of_a_session_whose_token_fetch_failed() {
    let block =
        format!("mcp:\n  transport: http\n  url: http://127.0.0.1:9/mcp\n  headers:\n{KEY_ROW}")
            + &auth(&closed_port());
    let dir = mcp_collection(&item(&block, &[("sum", "add", r#"{"a": 1, "b": 2}"#)], ""));
    let cache = tempfile::TempDir::new().expect("tempdir");
    let cache = cache.path().join("tokens").to_string_lossy().into_owned();
    let envs = [
        ("APINATA_TEST_TOKEN_CACHE", cache.as_str()),
        ("APINATA_TEST_TOKEN_KEY", KEY),
    ];
    let text = mcp_call(dir.path(), &["peer.yml", "--call", "sum"], &envs).await;
    let all = format!("{}{}", text.stdout, text.stderr);
    assert_eq!(text.code, Some(2), "{all}");
    assert_eq!(marked(&all), [IN_KEY], "{all}");
    assert!(!all.contains(CLIENT_SECRET), "{all}");

    let json = mcp_call(dir.path(), &["peer.yml", "--call", "sum", "--json"], &envs).await;
    let all = format!("{}{}", json.stdout, json.stderr);
    assert_eq!(json.code, Some(2), "{all}");
    assert!(all.contains(IN_KEY.replace('"', "\\\"").as_str()), "{all}");
    assert!(!all.contains(CLIENT_SECRET), "{all}");
}
