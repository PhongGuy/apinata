//! `require("node-fetch")` sends through the run's executor, guard and host policy.

use crate::script_support;

use apinata_core::{ContextOptions, ExecError, ExecOptions, Outcome, RunOptions, ScriptOptions};
use script_support::*;
use std::sync::Arc;
use wiremock::matchers::{body_string, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tree(url: &str, code: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let text = scripted("R", url, &script("before-request", code), "");
    let mut all = vec![("opencollection.yml", ROOT), ("r.yml", text.as_str())];
    all.extend_from_slice(files);
    write_tree(&all)
}

async fn server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fetch_sends_through_the_host_and_reads_the_response() {
    let s = server().await;
    Mock::given(method("POST"))
        .and(path("/items"))
        .and(header("x-k", "v"))
        .and(header("content-type", "application/json"))
        .and(body_string(r#"{"a":1}"#))
        .respond_with(
            ResponseTemplate::new(201)
                .insert_header("x-reply", "yes")
                .set_body_string(r#"{ "id": 7 }"#),
        )
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(path("/missing"))
        .respond_with(ResponseTemplate::new(404).set_body_string("nope"))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/form"))
        .and(header(
            "content-type",
            "application/x-www-form-urlencoded;charset=UTF-8",
        ))
        .and(body_string("a=1&b=x+y"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s)
        .await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const r = await fetch("{u}/items", {{ method: "post", headers: {{ "X-K": "v", "Content-Type": "application/json" }}, body: JSON.stringify({{ a: 1 }}) }});
console.log(r.status, r.ok, r.statusText, r.headers.get("X-Reply"), r.headers.has("x-reply"), (await r.text()).length, (await r.json()).id);
const m = await fetch("{u}/missing");
console.log(m.status, m.ok, await m.text());
const f = await fetch(new URL("{u}/form"), {{ method: "POST", body: new URLSearchParams({{ a: "1", b: "x y" }}) }});
console.log(f.status, fetch.default === fetch, typeof globalThis.fetch);"#,
        u = s.uri()
    );
    let dir = tree(&format!("{}/r", s.uri()), &code, &[]);
    let result = send(dir.path(), "r.yml", on()).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [
            "log:201 true Created yes true 11 7",
            "log:404 false nope",
            "log:204 true undefined"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headers_body_types_and_timeout() {
    let s = server().await;
    Mock::given(path("/h"))
        .and(header("x-a", "1"))
        .and(header("x-b", "2"))
        .and(header("content-type", "text/plain;charset=UTF-8"))
        .and(body_string("plain"))
        .respond_with(
            ResponseTemplate::new(200)
                .append_header("set-cookie", "a=1")
                .append_header("set-cookie", "b=2")
                .insert_header("x-one", "1"),
        )
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(path("/h2"))
        .and(header("x-c", "3"))
        .and(header("content-type", "text/custom"))
        .and(body_string("q=1"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(5)))
        .mount(&s)
        .await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const r = await fetch("{u}/h", {{ method: "POST", headers: [["x-a", "1"], ["x-b", "2"]], body: "plain" }});
const seen = [];
r.headers.forEach((value, name) => {{ if (name.startsWith("x-") || name === "set-cookie") seen.push(name + "=" + value); }});
console.log(seen.join("|"), r.headers.get("set-cookie"), JSON.stringify(r.headers.raw()["set-cookie"]));
console.log([...r.headers.keys()].includes("x-one"), [...r.headers.entries()].some(([k, v]) => k === "x-one" && v === "1"), [...r.headers].length === [...r.headers.values()].length, r.url === "{u}/h");
const h = new fetch.Headers({{ "X-C": "3" }});
h.set("Content-Type", "text/custom");
await fetch("{u}/h2", {{ method: "POST", headers: h, body: new URLSearchParams({{ q: "1" }}) }});
try {{ await fetch("{u}/slow", {{ timeout: 100 }}); console.log("no timeout"); }} catch (e) {{ console.log(e.name); }}"#,
        u = s.uri()
    );
    let dir = tree(&format!("{}/r", s.uri()), &code, &[]);
    let result = send(dir.path(), "r.yml", on()).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [
            r#"log:set-cookie=a=1, b=2|x-one=1 a=1, b=2 ["a=1","b=2"]"#,
            "log:true true true true",
            "log:FetchError",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_headers_keep_their_lists_and_json_skips_a_bom() {
    let s = server().await;
    // The body decode drops one BOM, so a second one is what reaches `json()`, as it reaches the
    // host's own body parse.
    Mock::given(path("/bom"))
        .respond_with(ResponseTemplate::new(200).set_body_string("\u{feff}\u{feff}{\"id\":7}"))
        .expect(1)
        .mount(&s)
        .await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const a = new fetch.Headers();
a.append("Set-Cookie", "a=1");
a.append("set-cookie", "b=2");
const b = new fetch.Headers(a);
b.append("set-cookie", "c=3");
console.log(JSON.stringify(b.raw()["set-cookie"]), JSON.stringify(a.raw()["set-cookie"]));
const r = await fetch("{u}/bom");
console.log((await r.json()).id);"#,
        u = s.uri()
    );
    let dir = tree(&format!("{}/r", s.uri()), &code, &[]);
    let result = send(dir.path(), "r.yml", on()).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [r#"log:["a=1","b=2","c=3"] ["a=1","b=2"]"#, "log:7"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_bodies_are_refused() {
    let s = server().await;
    Mock::given(path("/bin"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&s)
        .await;
    let code = format!(
        r#"const fetch = require("node-fetch");
try {{ await fetch("{u}/bin", {{ method: "POST", body: new Uint8Array([1, 2]) }}); }} catch (e) {{ console.log(e.message); }}
const r = await fetch("{u}/r");
for (const m of ["arrayBuffer", "blob"]) {{ try {{ await r[m](); }} catch (e) {{ console.log(m, e.message); }} }}"#,
        u = s.uri()
    );
    let dir = tree(&format!("{}/r", s.uri()), &code, &[]);
    let result = send(dir.path(), "r.yml", on()).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [
            "log:binary bodies are not supported",
            "log:arrayBuffer binary bodies are not supported",
            "log:blob binary bodies are not supported",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_host_policy_refuses_a_fetch() {
    let s = server().await;
    // Loopback hosts pass any policy, so the script aims at a TEST-NET address, refused before I/O.
    let code = r#"const fetch = require("node-fetch");
try { await fetch("http://192.0.2.1/x"); } catch (e) { console.log(e.name, e.type, e.message); }"#;
    let dir = tree(&format!("{}/r", s.uri()), code, &[]);
    let exec = ExecOptions::new().host_policy(Arc::new(|_: &str| false));
    let (result, _) = send_full(dir.path(), "r.yml", on(), ContextOptions::new(), exec).await;
    let lines = console(&result);
    assert!(
        lines[0].starts_with("log:FetchError system host `") && lines[0].contains("is not allowed"),
        "{lines:?}"
    );
    let refusals = result.script_refusals();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert!(
        matches!(&refusals[0], ExecError::HostNotAllowed { host, .. } if host == "192.0.2.1"),
        "{refusals:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_a_fetch_host_is_refused() {
    let s = server().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
try {{ await fetch("http://" + bru.getEnvVar("h") + ":{}/x"); }} catch (e) {{ console.log(e.message); }}"#,
        s.address().port()
    );
    let dir = tree(&format!("{}/r", s.uri()), &code, &[]);
    let ctx = ContextOptions::new().sensitive_env_var("h", "127.0.0.1");
    let exec = ExecOptions::new().host_policy(Arc::new(|_: &str| true));
    let (result, _) = send_full(dir.path(), "r.yml", on(), ctx, exec).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    let lines = console(&result);
    assert!(
        lines[0].contains("a secret cannot be used in a host"),
        "{lines:?}"
    );
    assert!(!lines[0].contains("127.0.0.1"), "{lines:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bundled_fetch_wins_over_node_modules() {
    let s = server().await;
    let code = r#"const fetch = require("node-fetch");
console.log(String(globalThis.shadowed), fetch.default === fetch);"#;
    let shadow = "globalThis.shadowed = true; module.exports = {};";
    let dir = tree(
        &format!("{}/r", s.uri()),
        code,
        &[("node_modules/node-fetch/index.js", shadow)],
    );
    let opts = RunOptions::new().scripts(ScriptOptions::new().enabled(true).packages(true));
    let result = send(dir.path(), "r.yml", opts).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(console(&result), ["log:undefined true"]);
}
