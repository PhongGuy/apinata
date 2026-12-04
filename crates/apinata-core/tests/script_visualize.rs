//! `bru.visualize` hands a send's result an HTML visualization, and handlebars renders one from
//! a template inside the sandbox.

use crate::script_support;

use apinata_core::{Outcome, RequestResult};
use script_support::*;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn run_code(code: &str) -> RequestResult {
    let s = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"rows":[{"n":1},{"n":2}]}"#))
        .mount(&s)
        .await;
    let text = scripted("R", &format!("{}/r", s.uri()), &script("tests", code), "");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &text)]);
    let result = send(dir.path(), "r.yml", on()).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", tests(&result));
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visualize_gives_the_result_its_html_and_the_last_call_wins() {
    let result = run_code(r#"bru.visualize("<p>first</p>"); bru.visualize("<p>last</p>");"#).await;
    assert_eq!(result.visualization(), Some("<p>last</p>"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visualize_with_undefined_clears_it() {
    let result = run_code(r#"bru.visualize("<p>x</p>"); bru.visualize(undefined);"#).await;
    assert_eq!(result.visualization(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_whose_script_does_not_visualize_has_none() {
    assert_eq!(run_code("const a = 1;").await.visualization(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visualize_refuses_html_over_its_size_cap() {
    let code = r#"bru.visualize("<p>kept</p>");
try { bru.visualize("x".repeat(2 * 1024 * 1024 + 1)); } catch (e) { console.log(e.message); }"#;
    let result = run_code(code).await;
    assert_eq!(
        console(&result),
        ["log:bru.visualize: the HTML is larger than 2 MiB"]
    );
    assert_eq!(result.visualization(), Some("<p>kept</p>"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handlebars_renders_a_template_into_the_visualization() {
    let code = r#"const Handlebars = require("handlebars");
const t = `<table>{{#each rows}}<tr><td>{{n}}</td><td>{{../title}}</td></tr>{{/each}}</table>{{{raw}}}`;
const data = { rows: res.getBody().rows, title: "<b>", raw: "<i>r</i>" };
bru.visualize(Handlebars.compile(t)(data));
console.log(require("handlebars") === Handlebars, Handlebars.VERSION);"#;
    let result = run_code(code).await;
    assert_eq!(
        result.visualization(),
        Some(
            "<table><tr><td>1</td><td>&lt;b&gt;</td></tr><tr><td>2</td><td>&lt;b&gt;</td></tr></table><i>r</i>"
        )
    );
    assert_eq!(console(&result), ["log:true 4.7.8"]);
}

#[test]
fn third_party_lists_handlebars_with_its_hash() {
    use sha2::Digest;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let listing = std::fs::read_to_string(root.join("THIRD-PARTY.md")).expect("THIRD-PARTY.md");
    let file = "handlebars-4.7.8.min.js";
    let bytes = std::fs::read(
        root.join("crates/apinata-core/src/script/vendor")
            .join(file),
    )
    .expect("vendored file");
    let hash: String = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let row = listing
        .lines()
        .find(|l| l.contains(&format!("vendor/{file}`")))
        .unwrap_or_default();
    assert!(
        row.contains("handlebars 4.7.8") && row.contains(&hash),
        "{hash}"
    );
    assert!(row.contains("licenses/handlebars-MIT.txt"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_keeps_each_requests_visualization() {
    let s = MockServer::start().await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    let text = scripted(
        "R",
        &format!("{}/r", s.uri()),
        &script("tests", r#"bru.visualize("<p>run</p>");"#),
        "",
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &text)]);
    let report = run_dir(dir.path(), on()).await;
    assert_eq!(report.results.len(), 1);
    assert_eq!(report.results[0].visualization(), Some("<p>run</p>"));
}
