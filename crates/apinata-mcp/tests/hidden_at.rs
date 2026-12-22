//! `send_request` and `run_folder` name the hidden character that keeps a URL from parsing.

use crate::common;

use common::{ROOT, TestServer, request};
use serde_json::json;

#[tokio::test]
async fn an_invalid_url_names_the_hidden_character_before_its_path() {
    let url = "http://127.0.0.1:1\u{200b}/a";
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &request("r", 1, "GET", url)),
    ])
    .await;
    let said = "is not a valid URL (hidden character U+200B before its path); nothing was sent";
    let message = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(message.ends_with(said), "{message}");
    let result = server.ok("run_folder", json!({"path": ""})).await;
    let error = result["results"][0]["error"].as_str().expect("error");
    assert!(error.ends_with(said), "{error}");
}
