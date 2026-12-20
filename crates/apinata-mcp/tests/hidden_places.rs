//! `send_request` lists the hidden characters of auth inputs, form fields and bodies among
//! its warnings, on a sent request and after the error of one that was not, and never a
//! secret that holds one.

use crate::common::{ROOT, TestServer};
use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A secret variable's value, which no tool result may hold.
const PIN: &str = "PIN-5d1e-SECRET";

const ENV: &str = "name: dev\nvariables:\n  - name: pin\n    secret: true\n";

const IN_USERNAME: &str = "hidden character U+200B in the username of basic auth";
const IN_PASSWORD: &str =
    "hidden character U+200B in the password of basic auth, from variable \"pin\"";
const IN_BODY: &str = "hidden character U+202E in the body";

fn post(url: &str, under: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{url}\"\n{under}"
    )
}

const BASIC: &str = "  auth:\n    type: basic\n    username: \"ad\u{200b}min\"\n    password: \"{{pin}}\"\n  body:\n    type: json\n    data: '{\"amount\": \"1\u{202e}00\"}'\n";
const FORM: &str = "  auth:\n    type: apikey\n    key: \"api\u{200b}key\"\n    value: \"{{pin}}\"\n    placement: query\n  body:\n    type: form-urlencoded\n    data:\n      - name: \"na\u{200b}me\"\n        value: v\n      - name: token\n        value: \"{{pin}}\"\n";
const MULTIPART: &str = "  body:\n    type: multipart-form\n    data:\n      - name: note\n        type: text\n        value: \"a\u{202e}b\"\n      - name: up\n        type: file\n        value: [\"a\u{200b}.bin\"]\n";

async fn accepting() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

async fn start(url: &str, under: &str) -> TestServer {
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        ("a\u{200b}.bin", "x\u{202e}y\u{200b}z"),
        ("r.yml", &post(url, under)),
    ])
    .await;
    server.set_secret("dev", "pin", &format!("{PIN}\u{200b}"));
    server
}

fn args() -> serde_json::Value {
    json!({"path": "r.yml", "environment": "dev"})
}

#[tokio::test]
async fn send_request_lists_the_warnings_of_auth_inputs_and_the_body() {
    let s = accepting().await;
    let server = start(&format!("{}/r", s.uri()), BASIC).await;
    let r = server.ok("send_request", args()).await;
    assert_eq!(
        r["warnings"],
        json!([IN_USERNAME, IN_PASSWORD, IN_BODY]),
        "{r}"
    );
    assert!(!r.to_string().contains(PIN), "{r}");
}

#[tokio::test]
async fn send_request_lists_the_warnings_of_form_fields_and_a_query_api_key() {
    let s = accepting().await;
    let server = start(&format!("{}/r", s.uri()), FORM).await;
    let r = server.ok("send_request", args()).await;
    assert_eq!(
        r["warnings"],
        json!([
            "hidden character U+200B in the API key name",
            "hidden character U+200B in the API key value, from variable \"pin\"",
            "hidden character U+200B in the name of form field \"na\u{fffd}me\"",
            "hidden character U+200B in the value of form field \"token\", from variable \"pin\"",
        ]),
        "{r}"
    );
    assert!(!r.to_string().contains(PIN), "{r}");
}

#[tokio::test]
async fn send_request_lists_the_warnings_of_multipart_fields_and_not_of_file_bytes() {
    let s = accepting().await;
    let server = start(&format!("{}/r", s.uri()), MULTIPART).await;
    let r = server.ok("send_request", args()).await;
    assert_eq!(
        r["warnings"],
        json!([
            "hidden character U+202E in the value of form field \"note\"",
            "hidden character U+200B in the file path of form field \"up\"",
        ]),
        "{r}"
    );
}

#[tokio::test]
async fn send_request_lists_none_for_clean_and_multilingual_requests() {
    let s = accepting().await;
    // Persian with a non-joiner, Bengali and Arabic with joiners, and a family emoji.
    let text = "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645} \u{0995}\u{09cd}\u{200d}\u{09b7} \u{0647}\u{200d} \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let words = format!("  body:\n    type: text\n    data: \"{text}\"\n");
    let clean = "  auth:\n    type: basic\n    username: admin\n    password: pw\n  body:\n    type: json\n    data: '{\"a\": 1}'\n";
    for under in [words.as_str(), clean] {
        let server = start(&format!("{}/r", s.uri()), under).await;
        let r = server.ok("send_request", args()).await;
        assert!(r.get("warnings").is_none_or(|w| *w == json!([])), "{r}");
    }
}

#[tokio::test]
async fn send_request_names_them_after_the_error_of_a_request_that_could_not_connect() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let server = start(&closed, BASIC).await;
    let e = server.err("send_request", args()).await;
    let tail: String = ([IN_USERNAME, IN_PASSWORD, IN_BODY].iter())
        .map(|w| format!("; warning: {w}"))
        .collect();
    assert!(e.ends_with(&tail), "{e}");
    assert!(!e.contains(PIN), "{e}");
}
