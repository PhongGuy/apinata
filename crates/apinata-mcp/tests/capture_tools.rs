//! The capture tools: approval first, then a host-limited loopback capture the agent can read,
//! stop and import. Every target is a local wiremock server.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("{\"ok\":true}")
                .insert_header("content-type", "application/json"),
        )
        .mount(&server)
        .await;
    server
}

async fn served() -> TestServer {
    TestServer::start(&[("opencollection.yml", ROOT)]).await
}

/// GETs `path` through `proxy` (`http://127.0.0.1:PORT`) with extra header lines, each ending
/// in CRLF; returns the status code.
async fn get(proxy: &str, path: &str, headers: &str) -> u16 {
    send(proxy, "GET", path, headers, "").await
}

/// Sends `method path` through `proxy` with extra header lines and `body`; returns the status.
async fn send(proxy: &str, method: &str, path: &str, headers: &str, body: &str) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let port: u16 = proxy.rsplit(':').next().unwrap().parse().unwrap();
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let length = if body.is_empty() {
        String::new()
    } else {
        format!("Content-Length: {}\r\n", body.len())
    };
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}{length}Connection: close\r\n\r\n{body}"
    );
    tcp.write_all(head.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tcp.read_to_end(&mut raw).await.unwrap();
    String::from_utf8_lossy(&raw)[9..12].parse().unwrap()
}

fn args(upstream: &MockServer) -> Value {
    json!({ "hosts": ["127.0.0.1"], "minutes": 5, "upstream": upstream.uri() })
}

/// Approves the one pending capture request as the app's "Allow once" does.
fn approve(server: &TestServer) {
    let inbox = server.inbox();
    let pending = inbox.pending_captures().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    inbox.grant_capture(&pending[0]).expect("grant");
}

/// Files, approves and starts a reverse capture in front of `upstream`; returns its proxy URL.
async fn started(server: &TestServer, upstream: &MockServer) -> String {
    server.err("capture_start", args(upstream)).await;
    approve(server);
    let started = server.ok("capture_start", args(upstream)).await;
    started["proxy"].as_str().expect("proxy").to_owned()
}

#[tokio::test]
async fn the_first_start_files_a_request_and_starts_nothing() {
    let server = served().await;
    let up = upstream().await;
    let message = server.err("capture_start", args(&up)).await;
    assert!(message.contains("Capture approval requested"), "{message}");
    let pending = server.inbox().pending_captures().expect("inbox");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].request.hosts, vec!["127.0.0.1".to_owned()]);
    assert_eq!(pending[0].request.minutes, 5);
    let again = server.err("capture_start", args(&up)).await;
    assert!(again.contains("still waiting"), "{again}");
    assert_eq!(server.inbox().pending_captures().expect("inbox").len(), 1);
}

#[tokio::test]
async fn an_approved_start_runs_a_loopback_capture() {
    let server = served().await;
    let up = upstream().await;
    let proxy = started(&server, &up).await;
    assert!(proxy.starts_with("http://127.0.0.1:"), "{proxy}");
    assert_eq!(get(&proxy, "/items", "").await, 200);
    assert_eq!(up.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_second_start_while_running_is_refused() {
    let server = served().await;
    let up = upstream().await;
    started(&server, &up).await;
    let message = server.err("capture_start", args(&up)).await;
    assert!(message.contains("already running"), "{message}");
}

#[tokio::test]
async fn without_an_inbox_nothing_is_requested() {
    let server = TestServer::start_without_inbox(&[("opencollection.yml", ROOT)]).await;
    let message = server
        .err("capture_start", json!({ "hosts": ["127.0.0.1"] }))
        .await;
    assert!(message.contains("no approval directory"), "{message}");
}

#[tokio::test]
async fn invalid_arguments_and_denied_hosts_file_nothing() {
    let server = served().await;
    for bad in [
        json!({ "hosts": [] }),
        json!({ "hosts": ["127.0.0.1"], "minutes": 61 }),
        json!({ "hosts": ["127.0.0.1"], "upstream": "http://elsewhere.test" }),
    ] {
        server.err("capture_start", bad).await;
    }
    server.deny("evil.example");
    let message = server
        .err("capture_start", json!({ "hosts": ["evil.example"] }))
        .await;
    assert!(message.contains("denied"), "{message}");
    assert!(server.inbox().pending_captures().expect("inbox").is_empty());
}

#[tokio::test]
async fn an_approved_start_consumes_its_grant() {
    let server = served().await;
    let up = upstream().await;
    server.err("capture_start", args(&up)).await;
    let entry = server.inbox().pending_captures().expect("inbox").remove(0);
    approve(&server);
    server.ok("capture_start", args(&up)).await;
    let left = server
        .inbox()
        .take_capture_grant(&entry.file, server.root(), &entry.request)
        .expect("take");
    assert!(!left, "the grant outlived the start that used it");
}

#[tokio::test]
async fn a_userinfo_upstream_is_refused_as_invalid() {
    let server = served().await;
    let message = server
        .err(
            "capture_start",
            json!({ "hosts": ["127.0.0.1"], "upstream": "http://me:pw@127.0.0.1:1/" }),
        )
        .await;
    assert!(message.contains("without a user name"), "{message}");
    assert!(server.inbox().pending_captures().expect("inbox").is_empty());
}

#[tokio::test]
async fn a_deny_after_approval_wins_over_the_grant() {
    let server = served().await;
    let up = upstream().await;
    server.err("capture_start", args(&up)).await;
    approve(&server);
    server.deny("127.0.0.1");
    let message = server.err("capture_start", args(&up)).await;
    assert!(message.contains("denied"), "{message}");
}

#[tokio::test]
async fn a_failed_start_after_the_grant_asks_for_a_new_approval() {
    let server = served().await;
    let up = upstream().await;
    // The port is not part of the approval, so a taken one fails only after the grant is used.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let mut busy = args(&up);
    busy["port"] = json!(port);
    server.err("capture_start", busy.clone()).await;
    approve(&server);
    let message = server.err("capture_start", busy).await;
    assert!(message.contains("new approval"), "{message}");
}

#[tokio::test]
async fn read_returns_redacted_exchanges_while_running_and_after_stop() {
    let server = served().await;
    let up = upstream().await;
    let proxy = started(&server, &up).await;
    get(
        &proxy,
        "/items?token=abc",
        "Authorization: Bearer hunter2\r\n",
    )
    .await;
    let mut read = Value::Null;
    for _ in 0..100 {
        read = server.ok("capture_read", json!({})).await;
        if read["total"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(read["running"], true);
    assert_eq!(read["total"], 1);
    let text = read.to_string();
    assert!(!text.contains("abc") && !text.contains("hunter2"), "{text}");
    assert_eq!(read["exchanges"][0]["status"], 200);
    let stopped = server.ok("capture_stop", json!({})).await;
    assert_eq!(stopped["exchanges"], 1);
    assert_eq!(stopped["stopped_by"], "tool");
    let after = server.ok("capture_read", json!({})).await;
    assert_eq!(
        (after["running"].clone(), after["total"].clone()),
        (json!(false), json!(1))
    );
}

#[tokio::test]
async fn changed_arguments_file_a_new_request_and_a_grant_is_used_once() {
    let server = served().await;
    let up = upstream().await;
    server.err("capture_start", args(&up)).await;
    approve(&server);
    let changed = json!({ "hosts": ["127.0.0.1"], "minutes": 6, "upstream": up.uri() });
    let message = server.err("capture_start", changed).await;
    assert!(message.contains("Capture approval requested"), "{message}");
    server.ok("capture_start", args(&up)).await;
    server.ok("capture_stop", json!({})).await;
    let again = server.err("capture_start", args(&up)).await;
    assert!(again.contains("Capture approval requested"), "{again}");
}

#[tokio::test]
async fn read_past_the_end_is_empty_and_a_limit_over_50_is_refused() {
    let server = served().await;
    let up = upstream().await;
    started(&server, &up).await;
    let read = server.ok("capture_read", json!({ "offset": 5 })).await;
    assert_eq!(read["exchanges"], json!([]));
    server.err("capture_read", json!({ "limit": 51 })).await;
}

#[tokio::test]
async fn read_and_stop_without_a_capture_say_so() {
    let server = served().await;
    assert!(
        server
            .err("capture_read", json!({}))
            .await
            .contains("no capture")
    );
    assert!(
        server
            .err("capture_stop", json!({}))
            .await
            .contains("no capture")
    );
}

#[tokio::test]
async fn import_writes_the_stopped_recording_as_requests() {
    let server = served().await;
    let up = upstream().await;
    let proxy = started(&server, &up).await;
    let early = server.err("capture_import", json!({})).await;
    assert!(early.contains("stop the capture first"), "{early}");
    get(&proxy, "/items", "").await;
    for _ in 0..100 {
        if server.ok("capture_read", json!({})).await["total"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    server.ok("capture_stop", json!({})).await;
    let imported = server
        .ok(
            "capture_import",
            json!({ "into": "recorded", "name": "session" }),
        )
        .await;
    let folder = imported["collections"][0]["path"]
        .as_str()
        .expect("path")
        .to_owned();
    assert!(folder.starts_with("recorded/"), "{imported}");
    assert_eq!(imported["collections"][0]["requests"], 1, "{imported}");
    assert!(server.root().join(&folder).is_dir());
}

/// Every file under `dir` that holds `needle`, relative to `dir`.
fn files_holding(dir: &std::path::Path, needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for entry in std::fs::read_dir(&at).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if std::fs::read_to_string(&path).is_ok_and(|t| t.contains(needle)) {
                found.push(path.strip_prefix(dir).unwrap().display().to_string());
            }
        }
    }
    found
}

// A known secret sent under ordinary names (a query parameter, a plain header, a JSON body
// field) passes core's name-based redaction, so the import must mask it by value.
#[tokio::test]
async fn import_masks_the_collections_secret_values_sent_under_ordinary_names() {
    const SECRET: &str = "Zebra-Quartz-7741";
    let root = "opencollection: \"1.0.0\"\ninfo:\n  name: shop\nextensions:\n  bruno:\n    presets:\n      defaultEnvironment: dev\n";
    let env = "name: dev\nvariables:\n  - name: apiKey\n    secret: true\n";
    let server =
        TestServer::start(&[("opencollection.yml", root), ("environments/dev.yml", env)]).await;
    server.set_secret("dev", "apiKey", SECRET);
    let up = upstream().await;
    let proxy = started(&server, &up).await;
    send(
        &proxy,
        "POST",
        &format!("/items?q={SECRET}"),
        &format!("X-Note: {SECRET}\r\nContent-Type: application/json\r\n"),
        &format!("{{\"note\":\"{SECRET}\"}}"),
    )
    .await;
    for _ in 0..100 {
        if server.ok("capture_read", json!({})).await["total"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    server.ok("capture_stop", json!({})).await;
    let imported = server
        .ok("capture_import", json!({ "into": "recorded" }))
        .await;
    assert_eq!(imported["collections"][0]["requests"], 1, "{imported}");
    let leaked = files_holding(server.root(), SECRET);
    assert!(leaked.is_empty(), "the secret reached {leaked:?}");
    // Each field is still there, carrying the placeholder rather than having gone missing.
    let written = files_holding(&server.root().join("recorded"), "[redacted]");
    assert_eq!(written.len(), 1, "{written:?}");
    let text = std::fs::read_to_string(server.root().join("recorded").join(&written[0]))
        .expect("request file");
    for field in [
        "url: http://127.0.0.1",
        "?q=[redacted]\n",
        "- name: x-note\n      value: \"[redacted]\"",
        "- name: q\n      value: \"[redacted]\"",
        "data: '{\"note\":\"[redacted]\"}'",
    ] {
        assert!(text.contains(field), "{field:?} missing from {text}");
    }
}

#[tokio::test]
async fn a_send_to_the_listener_is_refused_and_files_nothing() {
    let up = upstream().await;
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let proxy = started(&server, &up).await;
    server.write(
        "r.yml",
        &format!("info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"{proxy}/x\"\n"),
    );
    let message = server.err("send_request", json!({ "path": "r.yml" })).await;
    assert!(message.contains("capture listener"), "{message}");
    assert!(server.inbox().pending().expect("inbox").is_empty());
    assert!(up.received_requests().await.unwrap().is_empty());
}
