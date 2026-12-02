//! Scripts read response bodies as exact bytes through node-fetch, axios and `bru.sendRequest`.

use crate::script_support;
use crate::session_log_support as logs;

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, ItemPath, Outcome, VarContext, send_one,
};
use script_support::*;
use std::sync::Arc;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BYTES: [u8; 4] = [0, 255, 254, 128];

fn tree(url: &str, code: &str) -> tempfile::TempDir {
    let text = scripted("R", url, &script("before-request", code), "");
    write_tree(&[("opencollection.yml", ROOT), ("r.yml", &text)])
}

/// A server answering `/r` empty, `/bin` with `BYTES`, `/missing` with a 404 of `BYTES`, `/json`
/// with UTF-8 JSON and a POST of `/echo` with 200.
async fn server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    Mock::given(path("/bin"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(BYTES.to_vec(), "Application/Octet-Stream"),
        )
        .mount(&s)
        .await;
    Mock::given(path("/missing"))
        .respond_with(
            ResponseTemplate::new(404).set_body_raw(BYTES.to_vec(), "application/octet-stream"),
        )
        .mount(&s)
        .await;
    Mock::given(path("/json"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("{\"a\":\"é\"}", "application/json"))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/echo"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

/// The bodies of every request `s` received at `/echo`, in order.
async fn echoed(s: &MockServer) -> Vec<Vec<u8>> {
    let all = s.received_requests().await.expect("recording");
    all.iter()
        .filter(|r| r.url.path() == "/echo")
        .map(|r| r.body.clone())
        .collect()
}

async fn run_with(s: &MockServer, code: &str, exec: ExecOptions) -> apinata_core::RequestResult {
    let dir = tree(&format!("{}/r", s.uri()), code);
    let (result, _) = send_full(dir.path(), "r.yml", on(), ContextOptions::new(), exec).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    result
}

async fn run(s: &MockServer, code: &str) -> apinata_core::RequestResult {
    run_with(s, code, ExecOptions::new()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetch_reads_exact_bytes_three_ways() {
    let s = server().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const ab = await (await fetch("{u}/bin")).arrayBuffer();
console.log(ab instanceof ArrayBuffer, ab.byteLength, [...new Uint8Array(ab)].join(","));
const buf = await (await fetch("{u}/bin")).buffer();
console.log(Buffer.isBuffer(buf), [...buf].join(","));
const blob = await (await fetch("{u}/bin")).blob();
console.log(blob.size, blob.type, [...new Uint8Array(await blob.arrayBuffer())].join(","));"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(
        console(&result),
        [
            "log:true 4 0,255,254,128",
            "log:true 0,255,254,128",
            "log:4 application/octet-stream 0,255,254,128",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_bodies_keep_their_exact_bytes() {
    let s = server().await;
    Mock::given(path("/bom"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("\u{feff}hi", "text/plain"))
        .mount(&s)
        .await;
    Mock::given(path("/latin"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(b"caf\xe9".to_vec(), "text/plain; charset=iso-8859-1"),
        )
        .mount(&s)
        .await;
    let code = format!(
        r#"const fetch = require("node-fetch");
for (const p of ["json", "bom", "latin"]) {{
  const ab = await (await fetch("{u}/" + p)).arrayBuffer();
  console.log(p, [...new Uint8Array(ab)].join(","));
}}"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(
        console(&result),
        [
            "log:json 123,34,97,34,58,34,195,169,34,125",
            "log:bom 239,187,191,104,105",
            "log:latin 99,97,102,233",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_body_is_read_once() {
    let s = server().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const r = await fetch("{u}/json");
console.log(r.bodyUsed);
console.log(await r.text(), r.bodyUsed);
for (const m of ["text", "json", "arrayBuffer", "blob", "buffer"]) {{
  try {{ await r[m](); console.log("read"); }} catch (e) {{ console.log(e.name, e.message); }}
}}"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    let used = format!("log:TypeError body used already for: {}/json", s.uri());
    assert_eq!(
        console(&result),
        [
            "log:false".to_owned(),
            "log:{\"a\":\"é\"} true".to_owned(),
            used.clone(),
            used.clone(),
            used.clone(),
            used.clone(),
            used,
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blob_slices_and_reads_as_text() {
    let s = server().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const b = await (await fetch("{u}/json")).blob();
console.log(b.size, b.type, Object.prototype.toString.call(b), await b.text());
const part = b.slice(-4, -1, "Text/X");
console.log(part.size, part.type, [...new Uint8Array(await part.arrayBuffer())].join(","));
console.log(b.slice(2).size, b.slice(0, 100).size, b.slice(5, 2).size, b.slice().type);
try {{ b.stream(); console.log("streamed"); }} catch (e) {{ console.log(e.message); }}
console.log(typeof globalThis.Blob);"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(
        console(&result),
        [
            "log:10 application/json [object Blob] {\"a\":\"é\"}",
            "log:3 text/x 195,169,34",
            "log:8 10 0 ",
            "log:Blob.stream() is not supported",
            "log:undefined",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blob_goes_back_out_as_a_request_body() {
    let s = server().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const b = await (await fetch("{u}/bin")).blob();
await fetch("{u}/echo", {{ method: "POST", body: b }});
await axios.post("{u}/echo", b.slice(1, 3));"#,
        u = s.uri()
    );
    run(&s, &code).await;
    assert_eq!(echoed(&s).await, [BYTES.to_vec(), vec![255, 254]]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn axios_arraybuffer_gives_a_buffer_on_success_and_failure() {
    let s = server().await;
    let code = format!(
        r#"const r = await axios.get("{u}/bin", {{ responseType: "arraybuffer" }});
console.log(r.status, Buffer.isBuffer(r.data), [...r.data].join(","));
const j = await axios({{ url: "{u}/json", responseType: "arraybuffer" }});
console.log(Buffer.isBuffer(j.data), j.data.toString("utf8"));
try {{ await axios.get("{u}/missing", {{ responseType: "arraybuffer" }}); }}
catch (e) {{ console.log(e.response.status, Buffer.isBuffer(e.response.data), [...e.response.data].join(",")); }}"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(
        console(&result),
        [
            "log:200 true 0,255,254,128",
            "log:true {\"a\":\"é\"}",
            "log:404 true 0,255,254,128",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_request_arraybuffer_gives_a_buffer() {
    let s = server().await;
    let code = format!(
        r#"const r = await bru.sendRequest({{ url: "{u}/bin", responseType: "arraybuffer" }});
console.log(Buffer.isBuffer(r.data), [...r.data].join(","));
await bru.sendRequest({{ url: "{u}/bin", responseType: "arraybuffer" }}, (err, res) => console.log(err, res.data.length));"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(console(&result), ["log:true 0,255,254,128", "log:null 4"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn axios_text_and_blob_stay_unparsed_and_stream_is_refused() {
    let s = server().await;
    let code = format!(
        r#"for (const responseType of ["json", "text", "blob"]) {{
  const r = await axios.get("{u}/json", {{ responseType }});
  console.log(responseType, typeof r.data);
}}
try {{ await axios.get("{u}/json", {{ responseType: "stream" }}); console.log("streamed"); }}
catch (e) {{ console.log(e.message); }}"#,
        u = s.uri()
    );
    let result = run(&s, &code).await;
    assert_eq!(
        console(&result),
        [
            "log:json object",
            "log:text string",
            "log:blob string",
            "log:responseType 'stream' is not supported",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_off_body_refuses_bytes_but_reads_as_text() {
    let s = server().await;
    Mock::given(path("/long"))
        .respond_with(ResponseTemplate::new(200).set_body_string("a".repeat(32)))
        .mount(&s)
        .await;
    let code = format!(
        r#"const fetch = require("node-fetch");
console.log((await (await fetch("{u}/long")).text()).length);
for (const m of ["arrayBuffer", "blob", "buffer"]) {{
  try {{ await (await fetch("{u}/long"))[m](); console.log("read"); }} catch (e) {{ console.log(m, e.message); }}
}}
try {{ await axios.get("{u}/long", {{ responseType: "arraybuffer" }}); console.log("read"); }}
catch (e) {{ console.log("axios", e.message); }}"#,
        u = s.uri()
    );
    let exec = ExecOptions::new().max_body_bytes(Some(16));
    let result = run_with(&s, &code, exec).await;
    let cut = "the response body was cut off after 16 bytes";
    assert_eq!(
        console(&result),
        [
            "log:16".to_owned(),
            format!("log:arrayBuffer {cut}"),
            format!("log:blob {cut}"),
            format!("log:buffer {cut}"),
            format!("log:axios {cut}"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_binary_script_fetch_is_logged_by_size_without_its_secret() {
    const SECRET: &str = "BinReply-55cd";
    let s = server().await;
    let mut reply = vec![0xff, 0xfe, 0x00];
    reply.extend_from_slice(SECRET.as_bytes());
    Mock::given(path("/secret"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(reply.clone(), "application/octet-stream"),
        )
        .mount(&s)
        .await;
    let code = format!(
        r#"bru.getEnvVar("k");
const fetch = require("node-fetch");
const ab = await (await fetch("{}/secret")).arrayBuffer();
console.log(ab.byteLength);"#,
        s.uri()
    );
    let dir = tree(&format!("{}/r", s.uri()), &code);
    let (exec, log) = logs::logged(ExecOptions::new());
    let exec = Arc::new(exec);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = ContextOptions::new().sensitive_env_var("k", SECRET);
    let ctx = VarContext::new(&c, ctx).expect("context");
    let request = apinata_core::RequestFile::load(dir.path().join("r.yml")).expect("loads");
    let item = ItemPath::new("r.yml").expect("item path");
    let result = send_one(item, &request, &ctx, &exec, &on(), &CancelHandle::new()).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(console(&result), [format!("log:{}", reply.len())]);
    let entry = logs::entries(&log)
        .into_iter()
        .find(|e| e.url.ends_with("/secret"))
        .expect("the script fetch is logged");
    assert_eq!(entry.response_body.size, reply.len() as u64);
    for e in logs::entries(&log) {
        assert!(!format!("{e:?}").contains(SECRET), "{e:?}");
    }
}
