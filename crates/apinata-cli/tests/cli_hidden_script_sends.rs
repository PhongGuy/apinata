//! `apinata run` prints the hidden characters of the requests a script sends or runs on the
//! row of the request whose script did, as text and as JSON, and never a secret.

use crate::common::{ROOT, apinata, write_tree};
use std::path::Path;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A secret variable's value, which no output may hold.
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
const OWN: [&str; 2] = [
    "hidden character U+200B in the username of basic auth",
    "hidden character U+200B in the value of form field \"note\"",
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

/// `a` sends a request and runs `nested/n`, `c` sends a clean one, and `loop` sends twenty.
fn collection(url: &str) -> tempfile::TempDir {
    let sends = format!(
        r#"const pin = bru.getEnvVar("pin");
try {{ await bru.sendRequest({{ method: "post", url: "{url}/s\u200b", headers: {{ "X-T": "v\u200b", ["X-" + pin]: "w\u200b" }}, data: "1\u202e0" }}); }} catch (e) {{}}
const r = await bru.runRequest("nested/n");
if (JSON.stringify(r).includes("hidden")) throw new Error("the script saw a warning");"#
    );
    let clean =
        format!(r#"await bru.sendRequest({{ url: "{url}/s", headers: {{ "X-T": "v" }} }});"#);
    let many = format!(
        r#"for (let i = 0; i < 20; i++) await bru.sendRequest({{ url: "{url}/s", headers: {{ ["X-" + i]: "v\u200b" }} }});"#
    );
    let nested = format!(
        "info:\n  name: n\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"{url}/n\"\n  auth:\n    type: basic\n    username: \"ad\u{200b}min\"\n    password: pw\n  body:\n    type: form-urlencoded\n    data:\n      - name: note\n        value: \"a\u{200b}b\"\n"
    );
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        ("a.yml", &scripted("a", 1, &format!("{url}/r"), &sends)),
        ("c.yml", &scripted("c", 2, &format!("{url}/r"), &clean)),
        ("loop.yml", &scripted("loop", 3, &format!("{url}/r"), &many)),
        ("nested/n.yml", &nested),
    ])
}

fn run(dir: &Path, extra: &[&str]) -> std::process::Output {
    apinata()
        .arg("run")
        .arg(dir)
        .args(["--env", "dev", "--env-var"])
        .arg(format!("pin={PIN}"))
        .arg("--env-var")
        .arg(format!("pw={PW}"))
        .arg("--env-var")
        .arg(format!("k8={K8}"))
        .args(extra)
        .output()
        .expect("runs")
}

/// The lines that start with `! `, without the mark and any indent before it.
fn marked(text: &str) -> Vec<&str> {
    (text.lines())
        .filter_map(|line| line.trim_start().strip_prefix("! "))
        .collect()
}

fn shown(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

async fn accepting() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_prints_the_warnings_of_script_sends_on_the_senders_row() {
    let s = accepting().await;
    let dir = collection(&s.uri());
    let text = run(dir.path(), &[]);
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(0), "{all}");
    let loop_listed: Vec<String> = (0..8)
        .map(|i| {
            format!(
                "hidden character U+200B in the value of header \"X-{i}\" of a request a script sent"
            )
        })
        .collect();
    // The folder's request runs first and lists its own places; `a` names it when it runs it.
    let mut wanted: Vec<&str> = OWN.to_vec();
    wanted.extend(OF_SEND.iter().chain(&OF_RAN));
    wanted.extend(loop_listed.iter().map(String::as_str));
    wanted.push("hidden characters in 12 more places are not listed");
    assert_eq!(marked(&all), wanted, "{all}");
    assert!(!all.contains(PIN), "{all}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_json_report_lists_them_on_the_senders_row() {
    let s = accepting().await;
    let dir = collection(&s.uri());
    let json = run(dir.path(), &["--format", "json"]);
    let all = shown(&json);
    assert_eq!(json.status.code(), Some(0), "{all}");
    assert!(!all.contains(PIN), "{all}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    let rows = report["results"].as_array().expect("results");
    assert_eq!(rows.len(), 4, "{report}");
    let of = |name: &str| -> Vec<String> {
        let row = (rows.iter().find(|row| row["name"] == name)).expect("row");
        assert_eq!(row["outcome"], "passed", "{row}");
        let warnings = row["warnings"].as_array().expect("warnings");
        (warnings.iter())
            .map(|w| w.as_str().expect("text").to_owned())
            .collect()
    };
    let sent_and_ran: Vec<&str> = OF_SEND.iter().chain(&OF_RAN).copied().collect();
    assert_eq!(of("a"), sent_and_ran);
    assert_eq!(of("c"), [] as [&str; 0]);
    assert_eq!(of("n"), OWN);
    let looped = of("loop");
    assert_eq!(looped.len(), 9, "{looped:?}");
    assert_eq!(
        looped[8],
        "hidden characters in 12 more places are not listed"
    );
}

#[test]
fn a_row_that_could_not_connect_keeps_what_its_script_sent() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let dir = collection(&closed);
    for name in ["c.yml", "loop.yml", "nested/n.yml"] {
        std::fs::remove_file(dir.path().join(name)).expect("removes");
    }
    let text = run(dir.path(), &[]);
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(2), "{all}");
    assert_eq!(marked(&all), OF_SEND, "{all}");
    assert!(!all.contains(PIN), "{all}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_json_report_never_names_a_header_after_an_encoded_secret() {
    let s = accepting().await;
    let dir = collection(&s.uri());
    for name in ["a.yml", "c.yml", "loop.yml", "nested/n.yml"] {
        std::fs::remove_file(dir.path().join(name)).expect("removes");
    }
    let request = scripted("enc", 1, &format!("{}/r", s.uri()), &encoded(&s.uri()));
    std::fs::write(dir.path().join("enc.yml"), request).expect("writes");
    let json = run(dir.path(), &["--format", "json"]);
    let all = shown(&json);
    assert_eq!(json.status.code(), Some(0), "{all}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(
        report["results"][0]["warnings"],
        serde_json::json!(OF_ENCODED),
        "{report}"
    );
    let text = shown(&run(dir.path(), &[]));
    for form in PW_FORMS {
        assert!(
            !all.contains(form) && !text.contains(form),
            "{form}: {all} {text}"
        );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_json_report_shows_no_start_of_a_secret_a_name_was_cut_inside() {
    let s = accepting().await;
    let dir = collection(&s.uri());
    for name in ["a.yml", "c.yml", "loop.yml", "nested/n.yml"] {
        std::fs::remove_file(dir.path().join(name)).expect("removes");
    }
    let request = scripted("cut", 1, &format!("{}/r", s.uri()), &cut_inside(&s.uri()));
    std::fs::write(dir.path().join("cut.yml"), request).expect("writes");
    let json = run(dir.path(), &["--format", "json"]);
    let all = shown(&json);
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(
        report["results"][0]["warnings"],
        serde_json::json!(cut_inside_lines()),
        "{report}"
    );
    let text = shown(&run(dir.path(), &[]));
    for form in ["k@y", "K@Y", "k%40", "a0B5", "6b40", "6B40"] {
        assert!(
            !all.contains(form) && !text.contains(form),
            "{form}: {all} {text}"
        );
    }
}
