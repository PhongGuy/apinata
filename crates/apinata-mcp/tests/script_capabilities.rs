//! Over MCP a script gets neither packages nor file access, whatever the trust file grants.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::{Value, json};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const FILES: &str = "file access is not available to scripts over MCP; run the request from the Apinata app or the apinata CLI";
const PACKAGES: &str = "packages are not available to scripts over MCP; run the request from the Apinata app or the apinata CLI";

fn request(url: &str, code: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"{url}/ok\"\nruntime:\n  scripts:\n    - type: before-request\n      code: |-\n        {code}\n"
    )
}

async fn start(s: &MockServer, code: &str) -> TestServer {
    let r = request(&s.uri(), code);
    let files = [
        ("opencollection.yml", ROOT),
        ("r.yml", r.as_str()),
        ("data.txt", "d"),
        (
            "node_modules/left-pad/index.js",
            "module.exports = (s) => s;",
        ),
    ];
    let server = TestServer::start(&files).await;
    server.approve_scripts(&[code]);
    apinata_core::ScriptTrust::update(server.script_trust_file(), |t| {
        t.set_packages(server.root(), true);
        t.set_script_fs(server.root(), apinata_core::ScriptFs::Read)
    })
    .unwrap()
    .unwrap();
    server
}

async fn ok_server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

fn has(list: &Value, text: &str) -> bool {
    list.as_array().is_some_and(|w| w.iter().any(|x| x == text))
}

#[tokio::test]
async fn a_caught_file_refusal_is_sent_with_the_fixed_sentence() {
    let s = ok_server().await;
    let server = start(
        &s,
        "try { require('fs').readFileSync('data.txt', 'utf8') } catch (e) {}",
    )
    .await;
    let result = server.ok("send_request", json!({"path": "r.yml"})).await;
    assert_eq!(result["status"], 200);
    assert!(has(&result["warnings"], FILES), "{result}");
}

#[tokio::test]
async fn an_uncaught_package_refusal_errors_with_the_fixed_sentence() {
    let s = ok_server().await;
    let server = start(&s, "require('left-pad')").await;
    let message = server.err("send_request", json!({"path": "r.yml"})).await;
    assert!(message.contains(PACKAGES), "{message}");
    assert!(s.received_requests().await.unwrap_or_default().is_empty());
}

#[tokio::test]
async fn a_folder_run_row_carries_the_sentence() {
    let s = ok_server().await;
    let server = start(
        &s,
        "try { require('fs').readFileSync('data.txt', 'utf8') } catch (e) {}",
    )
    .await;
    let result = server.ok("run_folder", json!({"path": ""})).await;
    assert!(has(&result["results"][0]["warnings"], FILES), "{result}");
}
