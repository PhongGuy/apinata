//! `send_request` and `run_folder` list the hidden characters of the requests a script sends
//! or runs among the warnings of the request whose script did, and never a secret.

use crate::common::{ROOT, TestServer};
use serde_json::json;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A secret variable's value, which no tool result may hold.
const PIN: &str = "PIN-9b3f-SECRET";

const ENV: &str = "name: dev\nvariables:\n  - name: pin\n    secret: true\n  - name: pw\n    secret: true\n  - name: k8\n    secret: true\n";

const OF_SEND: [&str; 4] = [
    "hidden character U+200B in the URL of a request a script sent",
    "hidden character U+202E in the body of a request a script sent",
    "hidden character U+200B in the value of header \"X-T\" of a request a script sent",
    "hidden character U+200B in the value of a header whose name holds a secret of a request a script sent",
];
const OF_RAN: [&str; 2] = [
    "hidden character U+200B in the username of basic auth of request \"nested/n.yml\" that a script ran",
    "hidden character U+200B in the value of form field \"note\" of request \"nested/n.yml\" that a script ran",
];

/// A second secret, whose encoded forms a script builds; none may show in any output.
const PW: &str = "p@ss w0rd";
const PW_FORMS: [&str; 4] = [PW, "p%40ss%20w0rd", "cEBzcyB3MHJk", "704073732077307264"];

const OF_ENCODED: [&str; 3] = [
    "hidden character U+200B in the value of a header whose name holds a secret of a request a script sent",
    "hidden character U+200B and 1 more in the value of a header whose name holds a secret of a request a script sent",
    "hidden character U+200B and 2 more in the value of a header whose name holds a secret of a request a script sent",
];

/// A script that names three headers after the percent, base64 and hex forms of `pw`.
fn encoded(url: &str) -> String {
    format!(
        r#"const pw = bru.getEnvVar("pw");
const names = ["X-" + encodeURIComponent(pw), "X-" + Buffer.from(pw).toString("base64"), "X-" + Buffer.from(pw).toString("hex")];
const values = ["v\u200b", "v\u200b\u200b", "v\u200b\u200b\u200b"];
for (let i = 0; i < 3; i++) {{
  try {{ await bru.sendRequest({{ url: "{url}/s", headers: {{ [names[i]]: values[i] }} }}); }} catch (e) {{}}
}}"#
    )
}

fn scripted(name: &str, seq: u32, url: &str, code: &str) -> String {
    let code: String = code.lines().map(|l| format!("        {l}\n")).collect();
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}\"\nruntime:\n  scripts:\n    - type: before-request\n      code: |-\n{code}"
    )
}

/// The script of `a`: one send with four places, then a run of `nested/n`.
fn sends(url: &str) -> String {
    format!(
        r#"const pin = bru.getEnvVar("pin");
try {{ await bru.sendRequest({{ method: "post", url: "{url}/s\u200b", headers: {{ "X-T": "v\u200b", ["X-" + pin]: "w\u200b" }}, data: "1\u202e0" }}); }} catch (e) {{}}
const r = await bru.runRequest("nested/n");
if (JSON.stringify(r).includes("hidden")) throw new Error("the script saw a warning");"#
    )
}

fn clean(url: &str) -> String {
    format!(r#"await bru.sendRequest({{ url: "{url}/s", headers: {{ "X-T": "v" }} }});"#)
}

/// `a` sends and runs on `url` and is itself sent to `main`; `c` sends a clean request.
async fn start(url: &str, main: &str) -> TestServer {
    let nested = format!(
        "info:\n  name: n\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{url}/n\"\n  auth:\n    type: basic\n    username: \"ad\u{200b}min\"\n    password: pw\n  body:\n    type: form-urlencoded\n    data:\n      - name: note\n        value: \"a\u{200b}b\"\n"
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        (
            "a.yml",
            &scripted("a", 1, &format!("{main}/r"), &sends(url)),
        ),
        ("c.yml", &scripted("c", 2, &format!("{url}/r"), &clean(url))),
        ("nested/n.yml", &nested),
    ])
    .await;
    server.set_secret("dev", "pin", PIN);
    server.approve_scripts(&[&sends(url), &clean(url)]);
    server
}

async fn accepting() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

fn sent_and_ran() -> serde_json::Value {
    json!(OF_SEND.iter().chain(&OF_RAN).collect::<Vec<_>>())
}

#[tokio::test]
async fn send_request_lists_the_warnings_of_what_its_scripts_sent_and_ran() {
    let s = accepting().await;
    let server = start(&s.uri(), &s.uri()).await;
    let r = server
        .ok(
            "send_request",
            json!({"path": "a.yml", "environment": "dev"}),
        )
        .await;
    assert_eq!(r["warnings"], sent_and_ran(), "{r}");
    assert!(!r.to_string().contains(PIN), "{r}");
    let r = server
        .ok(
            "send_request",
            json!({"path": "c.yml", "environment": "dev"}),
        )
        .await;
    assert!(r.get("warnings").is_none_or(|w| *w == json!([])), "{r}");
}

#[tokio::test]
async fn run_folder_lists_them_on_the_row_whose_script_sent() {
    let s = accepting().await;
    let server = start(&s.uri(), &s.uri()).await;
    let r = server
        .ok("run_folder", json!({"path": "", "environment": "dev"}))
        .await;
    let rows = r["results"].as_array().expect("results");
    assert_eq!(rows.len(), 3, "{r}");
    let of = |path: &str| {
        let row = (rows.iter().find(|row| row["path"] == path)).expect("row");
        row.get("warnings").cloned().unwrap_or_else(|| json!([]))
    };
    assert_eq!(of("a.yml"), sent_and_ran(), "{r}");
    assert_eq!(of("c.yml"), json!([]), "{r}");
    assert_eq!(
        of("nested/n.yml"),
        json!([
            "hidden character U+200B in the username of basic auth",
            "hidden character U+200B in the value of form field \"note\"",
        ]),
        "{r}"
    );
    assert!(!r.to_string().contains(PIN), "{r}");
}

#[tokio::test]
async fn send_request_names_them_after_the_error_of_a_request_that_could_not_connect() {
    let s = accepting().await;
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let server = start(&s.uri(), &closed).await;
    let e = server
        .err(
            "send_request",
            json!({"path": "a.yml", "environment": "dev"}),
        )
        .await;
    let tail: String = (OF_SEND.iter().chain(&OF_RAN))
        .map(|w| format!("; warning: {w}"))
        .collect();
    assert!(e.ends_with(&tail), "{e}");
    assert!(!e.contains(PIN), "{e}");
}

#[tokio::test]
async fn send_request_never_names_a_header_after_an_encoded_secret() {
    let s = accepting().await;
    let code = encoded(&s.uri());
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        (
            "enc.yml",
            &scripted("enc", 1, &format!("{}/r", s.uri()), &code),
        ),
    ])
    .await;
    server.set_secret("dev", "pw", PW);
    server.approve_scripts(&[&code]);
    let r = server
        .ok(
            "send_request",
            json!({"path": "enc.yml", "environment": "dev"}),
        )
        .await;
    assert_eq!(r["warnings"], json!(OF_ENCODED), "{r}");
    let text = r.to_string();
    for form in PW_FORMS {
        assert!(!text.contains(form), "{form}: {text}");
    }
}

/// A secret of eight characters, which a cut can fall inside; `k8` holds it.
const K8: &str = "k@y w0rd";

/// A script that puts each form of [`K8`] at characters 63 and on of a header name, sends,
/// and only then reads the secret, so the row learns of it after the names were cut.
fn cut_inside(url: &str) -> String {
    format!(
        r#"const pad = "n".repeat(62);
const k = "k@y w0rd";
const forms = [k, encodeURIComponent(k), Buffer.from(k).toString("base64"), Buffer.from(k).toString("hex")];
for (let i = 0; i < 4; i++) {{
  try {{ await bru.sendRequest({{ url: "{url}/s", headers: {{ [pad + forms[i]]: "v" + "\u200b".repeat(i + 1) }} }}); }} catch (e) {{}}
}}
try {{ await bru.sendRequest({{ url: "{url}/s", headers: {{ ["m".repeat(70)]: "v\u200b" }} }}); }} catch (e) {{}}
bru.getEnvVar("k8");"#
    )
}

/// What [`cut_inside`] must leave: four unnamed headers and the one that spells no secret.
fn cut_inside_lines() -> Vec<String> {
    let unnamed = |n: &str| {
        format!(
            "hidden character U+200B{n} in the value of a header whose name holds a secret of a request a script sent"
        )
    };
    vec![
        unnamed(""),
        unnamed(" and 1 more"),
        unnamed(" and 2 more"),
        unnamed(" and 3 more"),
        format!(
            "hidden character U+200B in the value of header \"{}\u{2026}\" of a request a script sent",
            "m".repeat(63)
        ),
    ]
}

#[tokio::test]
async fn send_request_shows_no_start_of_a_secret_a_name_was_cut_inside() {
    let s = accepting().await;
    let code = cut_inside(&s.uri());
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        (
            "cut.yml",
            &scripted("cut", 1, &format!("{}/r", s.uri()), &code),
        ),
    ])
    .await;
    server.set_secret("dev", "k8", K8);
    server.approve_scripts(&[&code]);
    let r = server
        .ok(
            "send_request",
            json!({"path": "cut.yml", "environment": "dev"}),
        )
        .await;
    assert_eq!(r["warnings"], json!(cut_inside_lines()), "{r}");
    let text = r["warnings"].to_string();
    for form in ["k@y", "K@Y", "k%40", "a0B5", "6b40", "6B40"] {
        assert!(!text.contains(form), "{form}: {text}");
    }
}

// The other warnings of a request a script ran follow the caller's own, once each.
#[tokio::test]
async fn send_request_lists_a_ran_requests_other_warnings_once() {
    let s = accepting().await;
    let code = "for (let i = 0; i < 200; i++) await bru.runRequest('t');";
    let url = s.uri().replacen("http://", "http://acct:pw-55@", 1);
    let target = format!(
        "info:\n  name: t\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{url}/users/:id\"\n  params:\n    - name: id\n      value: \"7\"\n      type: path\nsettings:\n  encodeUrl: false\n"
    );
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &scripted("r", 1, &format!("{}/r", s.uri()), code)),
        ("t.yml", &target),
    ])
    .await;
    server.approve_scripts(&[code]);
    let r = server.ok("send_request", json!({"path": "r.yml"})).await;
    assert_eq!(
        r["warnings"],
        json!([
            "from request \"t.yml\": encodeUrl: false is not supported; the URL is normalized",
            "from request \"t.yml\": credentials in the URL were not sent because the request has path params",
        ]),
        "{r}"
    );
}
