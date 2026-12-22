//! The four reports of a run with a failed contract check, as the binary writes them.

use crate::common;

use common::{ROOT, apinata, write_tree};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BROKEN: &str = r#"{"items":[{"id":1},{"id":2},{"id":"x"}]}"#;

/// A server whose `/pets` breaks the schema, and a collection that checks it.
async fn broken() -> (MockServer, tempfile::TempDir) {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/pets"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(BROKEN, "application/json"))
        .mount(&s)
        .await;
    let spec = json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"}, "paths": {
        "/pets": {"get": {"responses": {"200": {"description": "ok",
            "content": {"application/json": {"schema": {"type": "object", "required": ["items"],
                "properties": {"items": {"type": "array", "items": {"type": "object",
                    "required": ["id"], "properties": {"id": {"type": "integer"}}}}}}}}}}}}
    }})
    .to_string();
    let root = format!(
        "{ROOT}request:\n  variables:\n    - name: base\n      value: \"{}\"\nextensions:\n  apinata:\n    contract:\n      enabled: true\n      source: spec.json\n",
        s.uri()
    );
    let dir = write_tree(&[
        ("opencollection.yml", &root),
        ("spec.json", &spec),
        (
            "pets.yml",
            "info:\n  name: pets\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{{base}}/pets\"\n",
        ),
    ]);
    (s, dir)
}

/// The lines of `text` that `keep` accepts, trimmed, each ending before ` classname=` when it
/// holds one (a JUnit testcase's time follows it and differs between runs).
fn lines(text: &str, keep: impl Fn(&str) -> bool) -> String {
    text.lines()
        .filter(|l| keep(l))
        .map(|l| l.split(" classname=").next().unwrap_or(l).trim())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_json_report_pins_the_contract_and_the_counts() {
    let (_s, dir) = broken().await;
    let out = apinata()
        .arg("run")
        .arg(dir.path())
        .args(["--format", "json"])
        .output()
        .expect("runs");
    assert_eq!(out.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&out.stdout).expect("json");
    insta::assert_json_snapshot!(report["results"][0]["contract"], @r#"
    {
      "operation": "GET /pets",
      "matched_by": "key",
      "checks": [
        {
          "kind": "status",
          "verdict": "pass",
          "reason": null,
          "schema_path": null,
          "failures": []
        },
        {
          "kind": "content_type",
          "verdict": "pass",
          "reason": null,
          "schema_path": null,
          "failures": []
        },
        {
          "kind": "body",
          "verdict": "fail",
          "reason": null,
          "schema_path": null,
          "failures": [
            {
              "instance_path": "/items/2/id",
              "schema_path": "/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type",
              "reason": "expected integer, found string"
            }
          ]
        }
      ]
    }
    "#);
    insta::assert_json_snapshot!(report["summary"], @r#"
    {
      "requests": 1,
      "passed": 0,
      "unverified": 0,
      "no_tests": 0,
      "failed": 1,
      "errored": 0,
      "skipped": 0,
      "skipped_assertions": 0,
      "passed_tests": 0,
      "failed_tests": 0,
      "skipped_tests": 0,
      "contract_passed": 2,
      "contract_failed": 1,
      "contract_skipped": 0
    }
    "#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_text_junit_and_html_reports_pin_the_checks() {
    let (_s, dir) = broken().await;
    let out_dir = tempfile::TempDir::new().expect("tempdir");
    let junit = out_dir.path().join("report.xml");
    let html = out_dir.path().join("report.html");
    let out = apinata()
        .arg("run")
        .arg(dir.path())
        .arg("--reporter-junit")
        .arg(&junit)
        .arg("--reporter-html")
        .arg(&html)
        .output()
        .expect("runs");
    assert_eq!(out.status.code(), Some(1));

    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let checks = lines(&text, |l| {
        l.contains("contract") || l.starts_with("Contract:")
    });
    insta::assert_snapshot!(checks, @r"
    ✓ contract status
    ✓ contract content type
    ✕ contract body: /items/2/id: expected integer, found string (/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type)
    Contract: 2 passed, 1 failed, 0 skipped
    ");

    let xml = std::fs::read_to_string(&junit).expect("junit file");
    let cases = lines(&xml, |l| {
        l.contains("name=\"contract ") || l.contains("<failure ")
    });
    insta::assert_snapshot!(cases, @r#"
    <testcase name="contract status" status="pass"
    <testcase name="contract content type" status="pass"
    <testcase name="contract body" status="fail"
    <failure type="failure" message="/items/2/id: expected integer, found string (/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type)"/>
    "#);

    let page = std::fs::read_to_string(&html).expect("html file");
    let start = page.find("<h3>Contract</h3>").expect("a contract section");
    let end = start + page[start..].find("</table>").expect("its table") + "</table>".len();
    insta::assert_snapshot!(&page[start..end], @r#"
    <h3>Contract</h3>
    <p class="muted">GET /pets</p>
    <table>
    <tr><th>Check</th><th>Verdict</th><th>Detail</th></tr>
    <tr><td>status</td><td class="pass">pass</td><td></td></tr>
    <tr><td>content type</td><td class="pass">pass</td><td></td></tr>
    <tr><td>body</td><td class="fail">fail</td><td>/items/2/id: expected integer, found string (/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type)</td></tr>
    </table>
    "#);
    assert!(
        page.contains("<span>Contract: 2 passed, 1 failed, 0 skipped</span>"),
        "{page}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_match_by_path_template_is_named_in_all_four_reports() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/pets/42"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    let spec = json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"}, "paths": {
        "/pets/{id}": {"get": {"responses": {"200": {"description": "ok"}}}}
    }})
    .to_string();
    let root = format!(
        "{ROOT}request:\n  variables:\n    - name: base\n      value: \"{}\"\nextensions:\n  apinata:\n    contract:\n      enabled: true\n      source: spec.json\n",
        s.uri()
    );
    let dir = write_tree(&[
        ("opencollection.yml", &root),
        ("spec.json", &spec),
        (
            "one.yml",
            "info:\n  name: one\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{{base}}/pets/42\"\n",
        ),
    ]);
    let out_dir = tempfile::TempDir::new().expect("tempdir");
    let junit = out_dir.path().join("report.xml");
    let html = out_dir.path().join("report.html");
    let json_file = out_dir.path().join("report.json");
    let out = apinata()
        .arg("run")
        .arg(dir.path())
        .arg("--reporter-junit")
        .arg(&junit)
        .arg("--reporter-html")
        .arg(&html)
        .arg("--reporter-json")
        .arg(&json_file)
        .output()
        .expect("runs");
    assert_eq!(out.status.code(), Some(0), "{out:?}");

    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    insta::assert_snapshot!(lines(&text, |l| l.contains("contract")), @r"
    contract operation: GET /pets/{} (matched by path template)
    ✓ contract status
    - contract content type (skipped: the description declares no body for this response)
    ");
    let report: Value =
        serde_json::from_slice(&std::fs::read(&json_file).expect("json file")).expect("json");
    let contract = &report["results"][0]["contract"];
    assert_eq!(contract["operation"], "GET /pets/{}", "{report}");
    assert_eq!(contract["matched_by"], "path_template", "{report}");
    let xml = std::fs::read_to_string(&junit).expect("junit file");
    insta::assert_snapshot!(lines(&xml, |l| l.contains("system-out")), @"<system-out>contract operation: GET /pets/{} (matched by path template)</system-out>");
    let page = std::fs::read_to_string(&html).expect("html file");
    assert!(
        page.contains("<p class=\"muted\">GET /pets/{} (matched by path template)</p>"),
        "{page}"
    );
}
