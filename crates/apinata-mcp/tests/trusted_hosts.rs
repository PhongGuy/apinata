//! `list_trusted_hosts` and the scrubbing every tool result passes through.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::json;

fn get(url: &str) -> String {
    format!("info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"{url}\"\n")
}

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &get("http://127.0.0.1:9/")),
    ])
    .await
}

#[tokio::test]
async fn list_trusted_hosts_reads_the_file_fresh_on_every_call() {
    let server = start().await;
    let empty = server.ok("list_trusted_hosts", json!({})).await;
    assert_eq!(empty, json!({"trusted": [], "denied": []}));
    server.trust("api.example.com");
    server.deny("evil.example");
    let lists = server.ok("list_trusted_hosts", json!({})).await;
    assert_eq!(
        lists,
        json!({"trusted": ["api.example.com"], "denied": ["evil.example"]})
    );
}

#[tokio::test]
async fn a_malformed_trust_file_lists_nothing() {
    let server = start().await;
    std::fs::write(server.trust_file(), "{ not json").expect("write");
    let lists = server.ok("list_trusted_hosts", json!({})).await;
    assert_eq!(lists, json!({"trusted": [], "denied": []}));
}

#[tokio::test]
async fn every_result_is_scrubbed_of_values_seen_this_session() {
    // A value the human supplied with --env-var is scrubbed even from a plain read.
    let server = TestServer::start_with(
        &[
            ("opencollection.yml", ROOT),
            ("r.yml", &get("http://127.0.0.1:9/cli-Secret-5")),
        ],
        |o| o.env_var("key", "cli-Secret-5"),
    )
    .await;
    let result = server.call("read_request", json!({"path": "r.yml"})).await;
    let shown = serde_json::to_string(&result).expect("serialises");
    assert!(!shown.contains("cli-Secret-5"), "{shown}");
    assert!(shown.contains("/<secret>"), "{shown}");
}

#[tokio::test]
async fn errors_quoting_an_argument_are_scrubbed() {
    let server = TestServer::start_with(
        &[
            ("opencollection.yml", ROOT),
            ("r.yml", &get("http://127.0.0.1:9/")),
        ],
        |o| o.env_var("key", "cli-Secret-5"),
    )
    .await;
    // serde names an unknown field; rmcp 3.5.1 returns it as an isError tool result.
    let message = server
        .err(
            "update_request",
            json!({"path": "r.yml", "cli-Secret-5": 1}),
        )
        .await;
    assert!(message.contains("unknown field `<secret>`"), "{message}");
}

/// Writes the trust file by hand for the served collection.
fn by_hand(server: &TestServer, trusted: &[&str], denied: &[&str]) {
    let root = std::fs::canonicalize(server.root()).expect("canonical");
    let mut file = json!({"version": 1, "collections": {}});
    file["collections"][root.to_string_lossy().as_ref()] =
        json!({"trusted": trusted, "denied": denied});
    std::fs::write(server.trust_file(), file.to_string()).expect("write");
}

#[tokio::test]
async fn a_hand_written_refusal_stops_a_send_to_a_trusted_host() {
    let mock = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(200))
        .mount(&mock)
        .await;
    let port = common::port_of(&mock.uri());
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &get(&format!("http://0.0.0.0:{port}/"))),
    ])
    .await;
    let received = async || mock.received_requests().await.expect("recorded").len();

    by_hand(&server, &["0.0.0.0"], &["http://0.0.0.0:80/"]);
    let message = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(message.contains("denied"), "{message}");
    assert_eq!(received().await, 0);
    assert!(server.inbox().pending().expect("inbox").is_empty());

    by_hand(&server, &["0.0.0.0"], &["*.example.com"]);
    let message = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(
        message.contains("retry after the user approves"),
        "{message}"
    );
    assert_eq!(received().await, 0);
    assert_eq!(server.inbox().pending().expect("inbox").len(), 1);
    let lists = server.ok("list_trusted_hosts", json!({})).await;
    assert_eq!(lists, json!({"trusted": [], "denied": []}));

    // The same list without the unreadable entry sends.
    by_hand(&server, &["0.0.0.0"], &[]);
    server.ok("send_request", json!({"path": "r.yml"})).await;
    assert_eq!(received().await, 1);
}
