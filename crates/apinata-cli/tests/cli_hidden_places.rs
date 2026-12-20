//! `apinata run` prints the hidden characters of auth inputs, form fields and bodies, as text
//! and as JSON, and never a secret that holds one.

use crate::common::{ROOT, apinata, write_tree};
use std::path::Path;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A secret variable's value, which no output may hold.
const PIN: &str = "PIN-5d1e-SECRET";

const ENV: &str = "name: dev\nvariables:\n  - name: pin\n    secret: true\n";

const IN_USERNAME: &str = "hidden character U+200B in the username of basic auth";
const IN_PASSWORD: &str =
    "hidden character U+200B in the password of basic auth, from variable \"pin\"";
const IN_BODY: &str = "hidden character U+202E in the body";
const IN_KEY_NAME: &str = "hidden character U+200B in the API key name";
const IN_KEY_VALUE: &str = "hidden character U+200B in the API key value, from variable \"pin\"";
const IN_FIELD_NAME: &str = "hidden character U+200B in the name of form field \"na\u{fffd}me\"";
const IN_FIELD_VALUE: &str =
    "hidden character U+200B in the value of form field \"token\", from variable \"pin\"";
const IN_PART_VALUE: &str = "hidden character U+202E in the value of form field \"note\"";
const IN_PART_FILE: &str = "hidden character U+200B in the file path of form field \"up\"";

fn post(name: &str, seq: u32, url: &str, under: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: POST\n  url: \"{url}\"\n{under}"
    )
}

/// One request per kind of place, then a clean one and one with ordinary multilingual text.
fn collection(url: &str) -> tempfile::TempDir {
    let basic = "  auth:\n    type: basic\n    username: \"ad\u{200b}min\"\n    password: \"{{pin}}\"\n  body:\n    type: json\n    data: '{\"amount\": \"1\u{202e}00\"}'\n";
    let form = "  auth:\n    type: apikey\n    key: \"api\u{200b}key\"\n    value: \"{{pin}}\"\n    placement: query\n  body:\n    type: form-urlencoded\n    data:\n      - name: \"na\u{200b}me\"\n        value: v\n      - name: token\n        value: \"{{pin}}\"\n";
    let multipart = "  body:\n    type: multipart-form\n    data:\n      - name: note\n        type: text\n        value: \"a\u{202e}b\"\n      - name: up\n        type: file\n        value: [\"a\u{200b}.bin\"]\n";
    let clean = "  auth:\n    type: basic\n    username: admin\n    password: pw\n  body:\n    type: json\n    data: '{\"a\": 1}'\n";
    // Persian with a non-joiner, Bengali and Arabic with joiners, and a family emoji.
    let text = "\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645} \u{0995}\u{09cd}\u{200d}\u{09b7} \u{0647}\u{200d} \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let words = format!("  body:\n    type: text\n    data: \"{text}\"\n");
    // The bytes of a file are never checked.
    let file = "  body:\n    type: file\n    data:\n      - filePath: \"a\u{200b}.bin\"\n        contentType: text/plain\n        selected: true\n";
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", ENV),
        ("a\u{200b}.bin", "x\u{202e}y\u{200b}z"),
        ("a.yml", &post("a", 1, url, basic)),
        ("b.yml", &post("b", 2, url, form)),
        ("c.yml", &post("c", 3, url, multipart)),
        ("d.yml", &post("d", 4, url, clean)),
        ("e.yml", &post("e", 5, url, &words)),
        ("f.yml", &post("f", 6, url, file)),
    ])
}

fn run(dir: &Path, extra: &[&str]) -> std::process::Output {
    apinata()
        .arg("run")
        .arg(dir)
        .args(["--env", "dev", "--env-var"])
        .arg(format!("pin={PIN}\u{200b}"))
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_prints_the_warnings_of_auth_inputs_fields_and_bodies() {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    let dir = collection(&format!("{}/r", s.uri()));

    let text = run(dir.path(), &[]);
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(0), "{all}");
    assert_eq!(
        marked(&all),
        [
            IN_USERNAME,
            IN_PASSWORD,
            IN_BODY,
            IN_KEY_NAME,
            IN_KEY_VALUE,
            IN_FIELD_NAME,
            IN_FIELD_VALUE,
            IN_PART_VALUE,
            IN_PART_FILE,
        ],
        "{all}"
    );
    assert!(!all.contains(PIN), "{all}");

    let json = run(dir.path(), &["--format", "json"]);
    let all = shown(&json);
    assert!(!all.contains(PIN), "{all}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    let rows = report["results"].as_array().expect("results");
    assert_eq!(rows.len(), 6, "{report}");
    let wanted = [
        serde_json::json!([IN_USERNAME, IN_PASSWORD, IN_BODY]),
        serde_json::json!([IN_KEY_NAME, IN_KEY_VALUE, IN_FIELD_NAME, IN_FIELD_VALUE]),
        serde_json::json!([IN_PART_VALUE, IN_PART_FILE]),
        serde_json::json!([]),
        serde_json::json!([]),
        serde_json::json!([]),
    ];
    for (row, wanted) in rows.iter().zip(wanted) {
        assert_eq!(row["outcome"], "passed", "{row}");
        assert_eq!(row["warnings"], wanted, "{row}");
    }
}

#[test]
fn run_prints_them_for_a_row_that_could_not_connect() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let dir = collection(&closed);
    for name in ["b", "c", "d", "e", "f"] {
        std::fs::remove_file(dir.path().join(format!("{name}.yml"))).expect("removes");
    }
    let text = run(dir.path(), &[]);
    let all = shown(&text);
    assert_eq!(text.status.code(), Some(2), "{all}");
    assert_eq!(marked(&all), [IN_USERNAME, IN_PASSWORD, IN_BODY], "{all}");
    assert!(!all.contains(PIN), "{all}");

    let json = run(dir.path(), &["--format", "json"]);
    let all = shown(&json);
    assert!(!all.contains(PIN), "{all}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    let row = &report["results"][0];
    assert_eq!(row["outcome"], "errored", "{row}");
    assert_eq!(
        row["warnings"],
        serde_json::json!([IN_USERNAME, IN_PASSWORD, IN_BODY]),
        "{row}"
    );
}
