//! `send_request` with contract checks: the switch, the sources, and the refusals that send
//! nothing. Upstreams and description links are wiremock on 127.0.0.1.

use crate::common::{ROOT, TestServer, request, text};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// `/pets` answers a page of items with integer ids; `/tagged` an object of integers.
pub const SPEC: &str = r#"{"openapi":"3.0.3","info":{"title":"p","version":"1"},"paths":{"/pets":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"object","required":["items"],"properties":{"items":{"type":"array","items":{"type":"object","required":["id"],"properties":{"id":{"type":"integer"}}}}}}}}}}}},"/tagged":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"object","additionalProperties":{"type":"integer"}}}}}}}}}}"#;
pub const GOOD: &str = r#"{"items":[{"id":1},{"id":2}]}"#;
pub const BROKEN: &str = r#"{"items":[{"id":1},{"id":"x"}]}"#;
const TYPE_AT: &str = "/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type";
/// The setting switched on, reading `openapi.json` in the collection.
pub const ON: &str =
    "extensions:\n  apinata:\n    contract:\n      enabled: true\n      source: openapi.json\n";

/// A root file whose variable `base` is `uri`, followed by `extensions` as written.
pub fn root(uri: &str, extensions: &str) -> String {
    format!("{ROOT}request:\n  variables:\n    - name: base\n      value: \"{uri}\"\n{extensions}")
}

/// A setting switched on with `source`.
pub fn on_with(source: &str) -> String {
    format!("extensions:\n  apinata:\n    contract:\n      enabled: true\n      source: {source}\n")
}

/// An upstream answering every GET with `body` as JSON.
pub async fn upstream(body: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.to_owned(), "application/json"))
        .mount(&server)
        .await;
    server
}

/// How many requests `server` received.
pub async fn hits(server: &MockServer) -> usize {
    server.received_requests().await.map_or(0, |r| r.len())
}

/// The check of `kind` in a `contract` value.
pub fn check<'a>(contract: &'a Value, kind: &str) -> &'a Value {
    contract["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("no checks in {contract}"))
        .iter()
        .find(|c| c["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} check in {contract}"))
}

/// A server on a collection with `pets.yml` (`{{base}}/pets`) under `extensions`, with the
/// description file as `spec`.
pub async fn serving(uri: &str, extensions: &str, spec: &str) -> TestServer {
    let root = root(uri, extensions);
    let pets = request("pets", 1, "GET", "{{base}}/pets");
    TestServer::start(&[
        ("opencollection.yml", root.as_str()),
        ("openapi.json", spec),
        ("pets.yml", pets.as_str()),
    ])
    .await
}

#[tokio::test]
async fn the_collection_setting_checks_a_send() {
    let up = upstream(GOOD).await;
    let server = serving(&up.uri(), ON, SPEC).await;
    let out = server.ok("send_request", json!({"path": "pets.yml"})).await;
    assert_eq!(out["contract"]["operation"], "GET /pets", "{out}");
    assert_eq!(out["contract"]["matched_by"], "key", "{out}");
    for kind in ["status", "content_type", "body"] {
        let found = check(&out["contract"], kind);
        assert_eq!(found["verdict"], "pass", "{out}");
        assert_eq!(found["reason"], Value::Null, "{out}");
    }
}

#[tokio::test]
async fn a_body_that_breaks_the_schema_is_a_failed_check_with_its_place() {
    let up = upstream(BROKEN).await;
    let server = serving(&up.uri(), ON, SPEC).await;
    let out = server.ok("send_request", json!({"path": "pets.yml"})).await;
    let body = check(&out["contract"], "body");
    assert_eq!(body["verdict"], "fail", "{out}");
    assert_eq!(
        body["failures"],
        json!([{"instance_path": "/items/1/id", "schema_path": TYPE_AT,
                "reason": "expected integer, found string"}]),
        "{out}"
    );
}

#[tokio::test]
async fn a_literal_url_is_matched_by_path_template_and_says_so() {
    let up = upstream(GOOD).await;
    let root = root(&up.uri(), ON);
    let literal = request("literal", 1, "GET", &format!("{}/pets", up.uri()));
    let server = TestServer::start(&[
        ("opencollection.yml", root.as_str()),
        ("openapi.json", SPEC),
        ("literal.yml", literal.as_str()),
    ])
    .await;
    let out = server
        .ok("send_request", json!({"path": "literal.yml"}))
        .await;
    assert_eq!(out["contract"]["operation"], "GET /pets", "{out}");
    assert_eq!(out["contract"]["matched_by"], "path_template", "{out}");
    assert_eq!(check(&out["contract"], "body")["verdict"], "pass", "{out}");
}

#[tokio::test]
async fn a_path_the_description_lacks_is_reported_as_skipped_with_no_matching_operation() {
    let up = upstream(GOOD).await;
    let root = root(&up.uri(), ON);
    let unknown = request("unknown", 1, "GET", &format!("{}/owners", up.uri()));
    let server = TestServer::start(&[
        ("opencollection.yml", root.as_str()),
        ("openapi.json", SPEC),
        ("unknown.yml", unknown.as_str()),
    ])
    .await;
    let out = server
        .ok("send_request", json!({"path": "unknown.yml"}))
        .await;
    assert_eq!(
        out["contract"],
        json!({"operation": null, "matched_by": null, "checks": [
            {"kind": "operation", "verdict": "skipped",
             "reason": "no operation in the description matches this request",
             "schema_path": null, "failures": []}]}),
        "{out}"
    );
}

#[tokio::test]
async fn the_argument_overrides_the_setting_both_ways() {
    let up = upstream(GOOD).await;
    // Off by argument, though the setting is on and its source cannot be read.
    let server = serving(&up.uri(), &on_with("missing.json"), SPEC).await;
    let out = server
        .ok(
            "send_request",
            json!({"path": "pets.yml", "contract": false}),
        )
        .await;
    assert_eq!(out["contract"], Value::Null, "{out}");
    // On by argument with no setting: the recorded import source is the description.
    let recorded =
        "extensions:\n  apinata:\n    openapi:\n      source: openapi.json\n      groupBy: tags\n";
    let server = serving(&up.uri(), recorded, SPEC).await;
    let plain = server.ok("send_request", json!({"path": "pets.yml"})).await;
    assert_eq!(plain["contract"], Value::Null, "{plain}");
    let out = server
        .ok(
            "send_request",
            json!({"path": "pets.yml", "contract": true}),
        )
        .await;
    assert_eq!(out["contract"]["operation"], "GET /pets", "{out}");
}

#[tokio::test]
async fn checking_with_no_description_anywhere_sends_nothing() {
    let up = upstream(GOOD).await;
    let server = serving(&up.uri(), "", SPEC).await;
    let message = server
        .err(
            "send_request",
            json!({"path": "pets.yml", "contract": true}),
        )
        .await;
    assert_eq!(
        message,
        "no OpenAPI description is recorded or set; nothing was sent"
    );
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_description_file_outside_the_collection_is_refused() {
    let up = upstream(GOOD).await;
    let server = serving(&up.uri(), &on_with("../openapi.json"), SPEC).await;
    let message = server
        .err("send_request", json!({"path": "pets.yml"}))
        .await;
    assert_eq!(
        message,
        "the OpenAPI description file is outside the collection; nothing was sent"
    );
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_missing_description_file_sends_nothing() {
    let up = upstream(GOOD).await;
    let server = serving(&up.uri(), &on_with("missing.json"), SPEC).await;
    let message = server
        .err("send_request", json!({"path": "pets.yml"}))
        .await;
    assert!(
        message.starts_with("the OpenAPI description could not be read: "),
        "{message}"
    );
    assert!(message.ends_with("; nothing was sent"), "{message}");
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_description_that_does_not_parse_sends_nothing() {
    let up = upstream(GOOD).await;
    let server = serving(&up.uri(), ON, "{").await;
    let message = server
        .err("send_request", json!({"path": "pets.yml"}))
        .await;
    assert!(
        message.starts_with("the OpenAPI description does not parse: "),
        "{message}"
    );
    assert!(message.ends_with("; nothing was sent"), "{message}");
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_local_link_source_is_fetched_and_checked_against() {
    let up = upstream(BROKEN).await;
    let specs = MockServer::start().await;
    Mock::given(path("/openapi.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(SPEC))
        .mount(&specs)
        .await;
    let link = format!("{}/openapi.json", specs.uri());
    let server = serving(&up.uri(), &on_with(&link), "unused").await;
    let out = server.ok("send_request", json!({"path": "pets.yml"})).await;
    assert_eq!(check(&out["contract"], "body")["verdict"], "fail", "{out}");
    assert_eq!(hits(&specs).await, 1);
}

#[tokio::test]
async fn a_link_that_cannot_be_fetched_sends_nothing() {
    let up = upstream(GOOD).await;
    let specs = MockServer::start().await;
    Mock::given(path("/openapi.json"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&specs)
        .await;
    let link = format!("{}/openapi.json", specs.uri());
    let server = serving(&up.uri(), &on_with(&link), "unused").await;
    let message = server
        .err("send_request", json!({"path": "pets.yml"}))
        .await;
    assert!(message.contains("the OpenAPI description"), "{message}");
    assert!(message.ends_with("; nothing was sent"), "{message}");
    assert!(!message.contains(&link), "{message}");
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_link_on_another_host_needs_approval_and_sends_nothing() {
    let up = upstream(GOOD).await;
    let link = "http://specs.example.invalid/openapi.json";
    let server = serving(&up.uri(), &on_with(link), "unused").await;
    let message = server
        .err("send_request", json!({"path": "pets.yml"}))
        .await;
    assert!(message.contains("Approval requested"), "{message}");
    assert!(message.contains("nothing was sent"), "{message}");
    assert_eq!(message.matches("nothing was sent").count(), 1, "{message}");
    assert!(!message.contains(".;"), "{message}");
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{message}");
    assert_eq!(pending[0].host, "specs.example.invalid");
    assert_eq!(pending[0].request, "OpenAPI description");
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_link_redirected_to_another_host_does_not_claim_nothing_was_sent() {
    let up = upstream(GOOD).await;
    let specs = MockServer::start().await;
    let elsewhere = "http://specs.example.invalid/openapi.json";
    Mock::given(path("/openapi.json"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", elsewhere))
        .mount(&specs)
        .await;
    let link = format!("{}/openapi.json", specs.uri());
    let server = serving(&up.uri(), &on_with(&link), "unused").await;
    let message = server
        .err("send_request", json!({"path": "pets.yml"}))
        .await;
    assert!(message.contains("Approval requested"), "{message}");
    // The first hop did go out, so the refusal's own account of that stands alone.
    assert!(message.contains("only hop 0 was sent"), "{message}");
    assert!(!message.contains("nothing was sent"), "{message}");
    assert!(!message.contains(".;"), "{message}");
    let pending = server.inbox().pending().expect("inbox");
    assert_eq!(pending.len(), 1, "{message}");
    assert_eq!(pending[0].host, "specs.example.invalid");
    assert_eq!(hits(&specs).await, 1);
    assert_eq!(hits(&up).await, 0);
}

#[tokio::test]
async fn a_secret_body_key_is_masked_in_the_instance_path() {
    const SECRET: &str = "Zq9kWx7/Mv3Pp5";
    let up = upstream(&format!(r#"{{"{SECRET}":"x"}}"#)).await;
    let root = root(&up.uri(), ON);
    let tagged = format!(
        "{}  headers:\n    - name: X-Token\n      value: \"{{{{tok}}}}\"\n",
        request("tagged", 1, "GET", "{{base}}/tagged")
    );
    let dev = "name: dev\nvariables:\n  - name: tok\n    secret: true\n";
    let server = TestServer::start(&[
        ("opencollection.yml", root.as_str()),
        ("openapi.json", SPEC),
        ("environments/dev.yml", dev),
        ("tagged.yml", tagged.as_str()),
    ])
    .await;
    server.set_secret("dev", "tok", SECRET);
    let out = server
        .ok(
            "send_request",
            json!({"path": "tagged.yml", "environment": "dev"}),
        )
        .await;
    let body = check(&out["contract"], "body");
    assert_eq!(body["verdict"], "fail", "{out}");
    assert_eq!(
        body["failures"][0]["reason"], "expected integer, found string",
        "{out}"
    );
    let text = out.to_string();
    assert!(!text.contains("Zq9kWx7"), "{text}");
    assert!(!text.contains("Mv3Pp5"), "{text}");
}

/// A secret holding `/`, which a JSON pointer writes as `~1`.
pub const SLASHED: &str = "Zq9kWx7/Mv3Pp5";

/// A server whose session has learned `SLASHED`, the secret of the environment `dev`, with
/// `plain/key.yml` and the environment `bare`, which hold no secret. The upstream answers
/// `SLASHED` as a key that breaks the schema.
pub async fn session_knowing_the_key() -> (MockServer, TestServer) {
    let up = upstream(&format!(r#"{{"{SLASHED}":"x"}}"#)).await;
    let root = root(&up.uri(), ON);
    let key = request("key", 1, "GET", "{{base}}/tagged");
    let dev = "name: dev\nvariables:\n  - name: tok\n    secret: true\n";
    let server = TestServer::start(&[
        ("opencollection.yml", root.as_str()),
        ("openapi.json", SPEC),
        ("environments/dev.yml", dev),
        ("environments/bare.yml", "name: bare\nvariables: []\n"),
        ("plain/key.yml", key.as_str()),
    ])
    .await;
    server.set_secret("dev", "tok", SLASHED);
    // Listing resources reads every environment's secrets into the session redactor.
    server.resources().await;
    (up, server)
}

/// Neither `SLASHED` nor its pointer-escaped form is anywhere in `result`.
pub fn assert_key_masked(result: &rmcp::model::CallToolResult) {
    let structured = result.structured_content.as_ref().expect("structured");
    for shown in [text(result), structured.to_string()] {
        assert!(!shown.contains(SLASHED), "{shown}");
        assert!(!shown.contains("Zq9kWx7~1Mv3Pp5"), "{shown}");
    }
}

#[tokio::test]
async fn a_body_key_the_session_learned_earlier_is_masked_in_the_instance_path() {
    let (_up, server) = session_knowing_the_key().await;
    let result = server
        .call(
            "send_request",
            json!({"path": "plain/key.yml", "environment": "bare"}),
        )
        .await;
    assert_ne!(result.is_error, Some(true), "{}", text(&result));
    let out = result.structured_content.clone().expect("structured");
    let body = check(&out["contract"], "body");
    assert_eq!(body["verdict"], "fail", "{out}");
    assert_eq!(
        body["failures"][0]["reason"], "expected integer, found string",
        "{out}"
    );
    assert_key_masked(&result);
}

#[tokio::test]
async fn both_tools_advertise_the_argument_and_the_result() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let tools = server.tools().await;
    for name in ["send_request", "run_folder"] {
        let tool = tools.iter().find(|t| t.name == name).expect("listed");
        let argument = &tool.input_schema["properties"]["contract"];
        assert!(argument.is_object(), "{name}: no `contract` argument");
        let described = tool.description.as_deref().unwrap_or_default();
        for phrase in [
            "`contract` checks",
            "`extensions.apinata.contract.enabled`",
            "one skipped `operation` check",
            "`matched_by` (`recorded`, `key` or `path_template`)",
            "hosts are not compared",
            "nothing is sent",
        ] {
            assert!(described.contains(phrase), "{name} lacks {phrase:?}");
        }
        let schema = tool.output_schema.as_ref().expect("an output schema");
        let text = serde_json::to_string(schema.as_ref()).expect("json");
        assert!(text.contains("ContractDoc"), "{name}: {text}");
    }
}

#[test]
fn the_guide_documents_the_servers_contract_checks() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../GUIDE.md");
    let guide = std::fs::read_to_string(path).expect("GUIDE.md");
    let section = guide
        .split("### Contract checks")
        .nth(1)
        .expect("the section");
    let section = section.split("\n### ").next().expect("its text");
    assert!(section.contains("The MCP server's"), "no MCP paragraph");
    for phrase in [
        "`send_request`",
        "`run_folder`",
        "inside the collection folder",
    ] {
        assert!(section.contains(phrase), "the section lacks {phrase:?}");
    }
}
