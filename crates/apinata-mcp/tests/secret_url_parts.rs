//! A secret that URL parsing rewrites leaves no piece in the URLs send_request returns.

use crate::common::{ROOT, TestServer};
use serde_json::json;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn send_request_shows_no_piece_of_a_rewritten_secret() {
    let mock = MockServer::start().await;
    let reply = ResponseTemplate::new(200).set_body_string("ok");
    Mock::given(any()).respond_with(reply).mount(&mock).await;
    let request = format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/{{{{token}}}}/x\"\n",
        mock.uri()
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: token\n    secret: true\n",
        ),
        ("r.yml", &request),
    ])
    .await;
    server.set_secret("dev", "token", "Zq9kWx/../Pp5RrHh");
    let args = json!({"path": "r.yml", "environment": "dev"});
    let text = server.ok("send_request", args).await.to_string();
    assert!(text.contains("/[redacted]"), "{text}");
    assert!(!text.to_ascii_lowercase().contains("pp5r"), "{text}");
}
