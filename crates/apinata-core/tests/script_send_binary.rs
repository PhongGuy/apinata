//! Script sends carry `ArrayBuffer`, typed-array and `Buffer` bodies as their exact bytes.

use crate::script_support;
use crate::session_log_support as logs;

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, ItemPath, Outcome, SessionLog,
    VarContext, send_one,
};
use script_support::*;
use std::sync::Arc;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tree(url: &str, code: &str) -> tempfile::TempDir {
    let text = scripted("R", url, &script("before-request", code), "");
    write_tree(&[("opencollection.yml", ROOT), ("r.yml", &text)])
}

/// A server answering 200 to `/r` and to a POST of `/bin`.
async fn server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/bin"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

/// The bodies and content types of every request `s` received at `/bin`, in order.
async fn received(s: &MockServer) -> Vec<(Vec<u8>, Option<String>)> {
    let all = s.received_requests().await.expect("recording");
    all.iter()
        .filter(|r| r.url.path() == "/bin")
        .map(|r| {
            let kind = r
                .headers
                .get("content-type")
                .map(|v| v.to_str().unwrap().to_owned());
            (r.body.clone(), kind)
        })
        .collect()
}

async fn run(s: &MockServer, code: &str) -> apinata_core::RequestResult {
    let dir = tree(&format!("{}/r", s.uri()), code);
    let result = send(dir.path(), "r.yml", on()).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetch_sends_uint8array_bytes() {
    let s = server().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const bytes = new Uint8Array(256);
for (let i = 0; i < 256; i++) bytes[i] = i;
const r = await fetch("{}/bin", {{ method: "POST", body: bytes }});
console.log(r.status);"#,
        s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(console(&result), ["log:200"]);
    let all: Vec<u8> = (0..=255).collect();
    assert_eq!(received(&s).await, [(all, None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn view_with_offset_sends_only_its_window() {
    let s = server().await;
    let code = format!(
        r#"const buf = new ArrayBuffer(10);
new Uint8Array(buf).forEach((_, i, a) => {{ a[i] = i; }});
const fetch = require("node-fetch");
await fetch("{u}/bin", {{ method: "POST", body: new Uint8Array(buf, 3, 4) }});
await axios.post("{u}/bin", new DataView(buf, 6, 2));"#,
        u = s.uri()
    );
    run(&s, &code).await;
    assert_eq!(
        received(&s).await,
        [(vec![3, 4, 5, 6], None), (vec![6, 7], None)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn axios_post_buffer_sends_bytes_without_content_type() {
    let s = server().await;
    let code = format!(
        r#"await axios.post("{u}/bin", Buffer.from([0, 255, 1]));
await axios.post("{u}/bin", new Uint16Array([0x0201]), {{ headers: {{ "Content-Type": "application/x-raw" }} }});"#,
        u = s.uri()
    );
    run(&s, &code).await;
    assert_eq!(
        received(&s).await,
        [
            (vec![0, 255, 1], None),
            (vec![1, 2], Some("application/x-raw".to_owned()))
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_request_arraybuffer_sends_bytes() {
    let s = server().await;
    let code = format!(
        r#"const buf = new Uint8Array([9, 0, 8]).buffer;
const r = await bru.sendRequest({{ method: "post", url: "{}/bin", data: buf }});
console.log(r.status);"#,
        s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(console(&result), ["log:200"]);
    assert_eq!(received(&s).await, [(vec![9, 0, 8], None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mutation_after_send_does_not_change_bytes() {
    let s = server().await;
    // The send is started, then the bytes change before the host gets to run it.
    let code = format!(
        r#"const bytes = new Uint8Array([1, 2, 3]);
const fetch = require("node-fetch");
const p = fetch("{}/bin", {{ method: "POST", body: bytes }});
bytes.fill(7);
await p;"#,
        s.uri()
    );
    run(&s, &code).await;
    assert_eq!(received(&s).await, [(vec![1, 2, 3], None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_buffer_rejects() {
    let s = server().await;
    let code = format!(
        r#"const buf = new Uint8Array([1, 2, 3]).buffer;
const view = new Uint8Array(buf, 1, 2);
buf.transfer();
const fetch = require("node-fetch");
for (const body of [buf, view]) {{
  try {{ await fetch("{u}/bin", {{ method: "POST", body }}); console.log("sent"); }}
  catch (e) {{ console.log(e.name); }}
}}
try {{ await axios.post("{u}/bin", buf); console.log("sent"); }} catch (e) {{ console.log(e.name); }}"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(
        console(&result),
        ["log:TypeError", "log:TypeError", "log:TypeError"]
    );
    assert_eq!(received(&s).await, []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_cap_rejects_before_decode() {
    let s = server().await;
    // Four bytes past the cap add a base64 quad, so the encoded length alone refuses it.
    let code = format!(
        r#"const fetch = require("node-fetch");
try {{ await fetch("{}/bin", {{ method: "POST", body: new Uint8Array(10 * 1024 * 1024 + 4) }}); console.log("sent"); }}
catch (e) {{ console.log(e.message); }}"#,
        s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(
        console(&result),
        ["log:the request body is over the 10 MiB limit"]
    );
    assert_eq!(received(&s).await, []);
}

/// Sends `r.yml`, running `code` before its request, through an executor recording into a
/// fresh session log, with `ctx` as the context options.
async fn send_logged(
    url: &str,
    code: &str,
    ctx: ContextOptions,
) -> (apinata_core::RequestResult, SessionLog) {
    let dir = tree(url, code);
    let (exec, log) = logs::logged(ExecOptions::new());
    let exec = Arc::new(exec);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ctx).expect("context");
    let request = apinata_core::RequestFile::load(dir.path().join("r.yml")).expect("loads");
    let item = ItemPath::new("r.yml").expect("item path");
    let result = send_one(item, &request, &ctx, &exec, &on(), &CancelHandle::new()).await;
    (result, log)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secret_bytes_in_binary_body_not_logged_raw() {
    const SECRET: &str = "BinSecret-77ab";
    let s = server().await;
    let code = format!(
        r#"const k = bru.getEnvVar("k");
const fetch = require("node-fetch");
await fetch("{}/bin", {{ method: "POST", body: new TextEncoder().encode("pw=" + k) }});"#,
        s.uri()
    );
    let ctx = ContextOptions::new().sensitive_env_var("k", SECRET);
    let (result, log) = send_logged(&format!("{}/r", s.uri()), &code, ctx).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        received(&s).await,
        [(format!("pw={SECRET}").into_bytes(), None)]
    );
    let sent = logs::entries(&log)
        .into_iter()
        .find(|e| e.url.ends_with("/bin"))
        .expect("the script send is logged");
    assert_eq!(sent.request_body.text, "pw=[redacted]");
    for e in logs::entries(&log) {
        assert!(!format!("{e:?}").contains(SECRET), "{e:?}");
        assert!(!e.request_body.text.contains(SECRET));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn untrusted_host_binary_body_refused_like_text() {
    let s = server().await;
    // Loopback hosts pass any policy, so the script aims at a TEST-NET address, refused before I/O.
    let code = r#"for (const data of ["text", new Uint8Array([1, 2])]) {
  try { await bru.sendRequest({ method: "post", url: "http://192.0.2.1/x", data }); }
  catch (e) { console.log(e.message); }
}"#;
    let dir = tree(&format!("{}/r", s.uri()), code);
    let exec = ExecOptions::new().host_policy(Arc::new(|_: &str| false));
    let (result, _) = send_full(dir.path(), "r.yml", on(), ContextOptions::new(), exec).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    let lines = console(&result);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("is not allowed"), "{lines:?}");
    assert_eq!(lines[0], lines[1]);
    assert_eq!(result.script_refusals().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_array_buffer_sends_its_bytes() {
    let s = server().await;
    let code = format!(
        r#"const shared = new SharedArrayBuffer(3);
new Uint8Array(shared).set([5, 0, 250]);
const fetch = require("node-fetch");
await fetch("{}/bin", {{ method: "POST", body: shared }});"#,
        s.uri()
    );
    run(&s, &code).await;
    assert_eq!(received(&s).await, [(vec![5, 0, 250], None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn zero_length_view_sends_an_empty_body() {
    let s = server().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
await fetch("{}/bin", {{ method: "POST", body: new Uint8Array(new ArrayBuffer(8), 4, 0) }});"#,
        s.uri()
    );
    run(&s, &code).await;
    assert_eq!(received(&s).await, [(vec![], None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn buffer_subarray_sends_only_its_window() {
    let s = server().await;
    let code = format!(
        r#"const b = Buffer.from([10, 11, 12, 13, 14, 15]);
await axios.post("{}/bin", b.subarray(2, 5));"#,
        s.uri()
    );
    run(&s, &code).await;
    assert_eq!(received(&s).await, [(vec![12, 13, 14], None)]);
}
