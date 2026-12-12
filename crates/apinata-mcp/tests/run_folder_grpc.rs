//! `run_folder` over gRPC items: outcomes by status, an unreachable or untrusted host, a
//! fronted `host` metadata, a cancel, hooks and assertions, and `run_load` still skipping them.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, TestServer};
use crate::grpc_call::ECHO_PROTO;

use std::time::Duration;

use serde_json::{Value, json};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A unary gRPC item sending `{"text": <text>}` from `echo.proto`; `under` joins the
/// `grpc` block and `top` follows it.
pub fn rpc(name: &str, seq: u32, url: &str, text: &str, under: &str, top: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: grpc\n  seq: {seq}\ngrpc:\n  url: \"{url}\"\n  method: /echo.Echo/Unary\n  protoFilePath: echo.proto\n  message:\n    - title: m\n      message: '{{\"text\":\"{text}\"}}'\n{under}{top}"
    )
}

/// A port nothing listens on: bound, then released.
fn dead_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr").port()
}

/// A collection with `echo.proto` and `items`.
pub async fn collection(items: &[(&str, String)]) -> TestServer {
    let mut files: Vec<(&str, &str)> =
        vec![("opencollection.yml", ROOT), ("echo.proto", ECHO_PROTO)];
    files.extend(items.iter().map(|(f, y)| (*f, y.as_str())));
    TestServer::start(&files).await
}

#[tokio::test]
async fn grpc_items_pass_and_fail_by_status() {
    let s = grpc_server().await;
    let url = s.url(false);
    let server = collection(&[
        ("a.yml", rpc("a", 1, &url, "hi", "", "")),
        ("b.yml", rpc("b", 2, &url, "fail", "", "")),
    ])
    .await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(
        (&r["summary"]["passed"], &r["summary"]["failed"]),
        (&json!(1), &json!(1)),
        "{r}"
    );
    assert!(r.get("skipped_files").is_none(), "{r}");
    let a = &r["results"][0];
    assert_eq!(a["outcome"], "passed");
    assert_eq!(a["status"], Value::Null);
    assert_eq!(a["grpc"]["method"], "/echo.Echo/Unary");
    assert_eq!(
        (&a["grpc"]["status"], &a["grpc"]["status_name"]),
        (&json!(0), &json!("OK"))
    );
    assert_eq!(
        (&a["grpc"]["sent"], &a["grpc"]["received"]),
        (&json!(1), &json!(1))
    );
    assert!(a["grpc"]["duration_ms"].is_u64(), "{a}");
    let b = &r["results"][1];
    assert_eq!(b["outcome"], "failed");
    assert_eq!(b["error"], Value::Null);
    assert_eq!(
        (
            &b["grpc"]["status"],
            &b["grpc"]["status_name"],
            &b["grpc"]["message"]
        ),
        (&json!(5), &json!("NOT_FOUND"), &json!("no such thing"))
    );
}

#[tokio::test]
async fn an_unreachable_server_errors_that_item() {
    let url = format!("grpc://127.0.0.1:{}", dead_port());
    let server = collection(&[("a.yml", rpc("a", 1, &url, "hi", "", ""))]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    assert_eq!(r["results"][0]["outcome"], "errored", "{r}");
    assert!(
        r["results"][0]["error"]
            .as_str()
            .is_some_and(|e| !e.is_empty()),
        "{r}"
    );
    assert!(server.inbox().pending().expect("inbox").is_empty());
}

#[tokio::test]
async fn an_untrusted_host_is_filed_and_the_next_item_still_runs() {
    let s = grpc_server().await;
    let server = collection(&[
        (
            "a.yml",
            rpc("a", 1, "grpc://api.example.com:9", "hi", "", ""),
        ),
        ("b.yml", rpc("b", 2, &s.url(false), "hi", "", "")),
    ])
    .await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    let a = &r["results"][0];
    assert_eq!(a["outcome"], "errored", "{r}");
    let error = a["error"].as_str().expect("an error");
    assert!(error.contains("api.example.com"), "{error}");
    assert_eq!(r["results"][1]["outcome"], "passed", "{r}");
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].host, "api.example.com");
}

#[tokio::test]
async fn a_fronted_host_metadata_refuses_the_run_before_anything_is_sent() {
    let s = grpc_server().await;
    let fronted = "  metadata:\n    - name: host\n      value: other.test\n";
    let server = collection(&[
        ("a.yml", rpc("a", 1, &s.url(false), "hi", "", "")),
        ("b.yml", rpc("b", 2, &s.url(false), "hi", fronted, "")),
    ])
    .await;
    let e = server.err("run_folder", json!({"path": ""})).await;
    assert_eq!(
        e,
        "`b.yml`: the Host metadata `other.test` differs from the URL's host; nothing was sent"
    );
    assert!(s.seen.all().is_empty());
}

#[tokio::test]
async fn a_client_cancel_stops_the_call_and_skips_the_rest() {
    let s = grpc_server().await;
    let url = s.url(false);
    let server = collection(&[
        ("a.yml", rpc("a", 1, &url, "sleep", "", "")),
        ("b.yml", rpc("b", 2, &url, "hi", "", "")),
    ])
    .await;
    let handle = server.start_call("run_folder", json!({"path": ""})).await;
    // `sleep` answers after 30 s, so the first call is in flight once the server has seen it.
    for _ in 0..250 {
        if !s.seen.all().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(s.seen.all().len(), 1, "the first call never arrived");
    handle.cancel(None).await.expect("cancel sent");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        s.seen.all().len(),
        1,
        "the second item was called after the cancel"
    );
}

#[tokio::test]
async fn run_load_still_skips_grpc_items() {
    let s = grpc_server().await;
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock)
        .await;
    let http = format!(
        "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{}/h\"\n",
        mock.uri()
    );
    let server = collection(&[
        ("g.yml", rpc("g", 1, &s.url(false), "hi", "", "")),
        ("h.yml", http),
    ])
    .await;
    let report = server
        .ok(
            "run_load",
            json!({"path": "", "users": 1, "duration_secs": 1}),
        )
        .await;
    assert!(
        report
            .to_string()
            .contains("load tests do not run gRPC requests"),
        "{report}"
    );
    assert!(!mock.received_requests().await.expect("recorded").is_empty());
    assert!(s.seen.all().is_empty(), "run_load called the gRPC item");
}

const DEV: &str = "name: dev\nvariables:\n  - name: token\n    secret: true\n";

#[tokio::test]
async fn a_grpc_script_files_no_approval_and_the_item_runs() {
    let s = grpc_server().await;
    let script =
        "runtime:\n  scripts:\n    - type: before-request\n      code: \"console.log(1)\"\n";
    let server = collection(&[("g.yml", rpc("g", 1, &s.url(false), "hi", "", script))]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    let g = &r["results"][0];
    assert_eq!(g["outcome"], "passed", "{r}");
    assert!(g.get("warnings").is_none(), "{r}");
    assert!(server.inbox().pending_scripts().expect("inbox").is_empty());
}

#[tokio::test]
async fn a_secret_the_server_echoes_in_its_status_is_masked() {
    const SECRET: &str = "s3cr3t-run-grpc-value";
    let s = grpc_server().await;
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("echo.proto", ECHO_PROTO),
        (
            "g.yml",
            &rpc("g", 1, &s.url(false), "status:{{token}}", "", ""),
        ),
    ])
    .await;
    server.set_secret("dev", "token", SECRET);
    let r = server
        .ok("run_folder", json!({"path": "", "environment": "dev"}))
        .await;
    let g = &r["results"][0];
    assert_eq!(g["outcome"], "failed", "{r}");
    assert_eq!(g["grpc"]["status_name"], "INVALID_ARGUMENT");
    assert!(!g["grpc"]["message"].as_str().expect("a message").is_empty());
    let shown = format!("{r} {:?}", server.progress());
    assert!(!shown.contains(SECRET), "{shown}");
}

#[tokio::test]
async fn a_folder_script_shared_with_a_grpc_item_still_gates_the_http_item() {
    const CODE: &str = "console.log('f')";
    let s = grpc_server().await;
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&mock)
        .await;
    let folder = format!(
        "info:\n  name: f\n  type: folder\n  seq: 1\nrequest:\n  scripts:\n    - type: before-request\n      code: \"{CODE}\"\n"
    );
    let http = format!(
        "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{}/h\"\n",
        mock.uri()
    );
    // The gRPC item comes first, so a skip placed after the dedup would let it claim the
    // shared text and leave the HTTP item ungated.
    let server = collection(&[
        ("f/folder.yml", folder),
        ("f/g.yml", rpc("g", 1, &s.url(false), "hi", "", "")),
        ("f/h.yml", http),
    ])
    .await;
    let message = server.err("run_folder", json!({"path": "f"})).await;
    assert!(message.contains("scripts need approval"), "{message}");
    let pending = server.inbox().pending_scripts().expect("inbox");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].hashes, vec![apinata_core::script_hash(CODE)]);
    assert!(s.seen.all().is_empty(), "the gRPC item ran before approval");
}

const HOOK: &str = "test('hook', () => expect(bru.grpc.response.statusCode).to.equal(0))";

#[tokio::test]
async fn a_grpc_hook_needs_approval_then_reports_its_tests() {
    let s = grpc_server().await;
    let script =
        format!("runtime:\n  scripts:\n    - type: grpc:after-call-end\n      code: \"{HOOK}\"\n");
    let server = collection(&[("g.yml", rpc("g", 1, &s.url(false), "hi", "", &script))]).await;
    let message = server.err("run_folder", json!({"path": ""})).await;
    assert!(message.contains("scripts need approval"), "{message}");
    let pending = server.inbox().pending_scripts().expect("inbox");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].hashes, [apinata_core::script_hash(HOOK)]);
    assert!(s.seen.all().is_empty());
    server.approve_scripts(&[HOOK]);
    let r = server.ok("run_folder", json!({"path": ""})).await;
    let g = &r["results"][0];
    assert_eq!(g["outcome"], "passed", "{r}");
    assert_eq!(g["tests"][0]["name"], "hook");
    assert_eq!(g["tests"][0]["status"], "pass");
}

#[tokio::test]
async fn a_grpc_assertion_reports_its_verdict() {
    let s = grpc_server().await;
    let top = "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"5\"\n";
    let server = collection(&[("g.yml", rpc("g", 1, &s.url(false), "fail", "", top))]).await;
    let r = server.ok("run_folder", json!({"path": ""})).await;
    let g = &r["results"][0];
    assert_eq!(g["outcome"], "passed", "{r}");
    assert_eq!(g["assertions"][0]["verdict"], "pass");
}
