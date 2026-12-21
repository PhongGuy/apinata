//! Every tool's `structuredContent` validates against the `outputSchema` it lists, so a client
//! that checks results against the schema never rejects a real answer.

use crate::common;
use crate::common::grpc_server::grpc_server;
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::raw_server::raw_server;
use crate::common::ws_peer::{Frame, Script, Then, peer};
use crate::git_support;
use crate::grpc_call::{ECHO_PROTO, MESSAGES, grpc_item};
use crate::read_request::WS_ITEM;
use crate::run_folder_mcp::mcp_item;
use crate::ws_exchange::ws_item;

use std::collections::{BTreeMap, BTreeSet};

use common::{MOCK_ITEMS, TestServer, http_get, port_of, request};
use git_support::Sandbox;
use rmcp::model::Tool;
use serde_json::{Map, Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Keywords that only annotate a schema and constrain nothing the checker needs to see.
const ANNOTATIONS: &[&str] = &[
    "$schema",
    "$defs",
    "title",
    "description",
    "format",
    "default",
    "examples",
    "readOnly",
    "writeOnly",
    "deprecated",
];

/// A strict checker for the JSON Schema subset schemars emits: an unknown keyword fails the
/// test, so a construct the checker cannot judge is never silently passed.
struct Schema<'a> {
    root: &'a Map<String, Value>,
}

impl Schema<'_> {
    fn check(&self, schema: &Value, value: &Value, at: &str) -> Result<(), String> {
        let schema = match schema {
            Value::Bool(true) => return Ok(()),
            Value::Bool(false) => return Err(format!("{at}: schema `false` admits nothing")),
            Value::Object(map) => map,
            other => return Err(format!("{at}: not a schema: {other}")),
        };
        for (key, rule) in schema {
            match key.as_str() {
                "$ref" => self.check(self.resolve(rule, at)?, value, at)?,
                "type" => check_type(rule, value, at)?,
                "enum" => {
                    let options = rule.as_array().expect("enum array");
                    if !options.contains(value) {
                        return Err(format!("{at}: {value} not in enum {rule}"));
                    }
                }
                "const" if rule != value => {
                    return Err(format!("{at}: {value} is not the const {rule}"));
                }
                "const" => {}
                "required" => {
                    if let Some(object) = value.as_object() {
                        for name in rule.as_array().expect("required array") {
                            let name = name.as_str().expect("required name");
                            if !object.contains_key(name) {
                                return Err(format!("{at}: required `{name}` missing in {value}"));
                            }
                        }
                    }
                }
                "properties" => {
                    if let Some(object) = value.as_object() {
                        for (name, sub) in rule.as_object().expect("properties map") {
                            if let Some(field) = object.get(name) {
                                self.check(sub, field, &format!("{at}.{name}"))?;
                            }
                        }
                    }
                }
                "additionalProperties" => {
                    if let Some(object) = value.as_object() {
                        let known = schema.get("properties").and_then(Value::as_object);
                        for (name, field) in object {
                            if known.is_none_or(|k| !k.contains_key(name)) {
                                self.check(rule, field, &format!("{at}.{name}"))?;
                            }
                        }
                    }
                }
                "items" => {
                    if let Some(items) = value.as_array() {
                        for (i, item) in items.iter().enumerate() {
                            self.check(rule, item, &format!("{at}[{i}]"))?;
                        }
                    }
                }
                "minimum" => {
                    if let (Some(n), Some(min)) = (value.as_f64(), rule.as_f64())
                        && n < min
                    {
                        return Err(format!("{at}: {n} below minimum {min}"));
                    }
                }
                "maximum" => {
                    if let (Some(n), Some(max)) = (value.as_f64(), rule.as_f64())
                        && n > max
                    {
                        return Err(format!("{at}: {n} above maximum {max}"));
                    }
                }
                "allOf" => {
                    for sub in rule.as_array().expect("allOf array") {
                        self.check(sub, value, at)?;
                    }
                }
                "anyOf" => {
                    let subs = rule.as_array().expect("anyOf array");
                    if !subs.iter().any(|s| self.check(s, value, at).is_ok()) {
                        return Err(format!("{at}: {value} matches no anyOf branch"));
                    }
                }
                "oneOf" => {
                    let subs = rule.as_array().expect("oneOf array");
                    let hits = subs
                        .iter()
                        .filter(|s| self.check(s, value, at).is_ok())
                        .count();
                    if hits != 1 {
                        return Err(format!("{at}: {value} matches {hits} oneOf branches"));
                    }
                }
                other if ANNOTATIONS.contains(&other) => {}
                other => panic!("{at}: the checker does not know `{other}`"),
            }
        }
        Ok(())
    }

    /// Follow a local `#/$defs/<name>` reference; schemars emits no other kind.
    fn resolve(&self, reference: &Value, at: &str) -> Result<&Value, String> {
        let reference = reference.as_str().expect("$ref string");
        let name = reference
            .strip_prefix("#/$defs/")
            .ok_or_else(|| format!("{at}: unsupported $ref {reference}"))?;
        self.root
            .get("$defs")
            .and_then(|defs| defs.get(name))
            .ok_or_else(|| format!("{at}: dangling $ref {reference}"))
    }
}

fn check_type(rule: &Value, value: &Value, at: &str) -> Result<(), String> {
    let is = |name: &str| match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        other => panic!("{at}: unknown type `{other}`"),
    };
    let ok = match rule {
        Value::String(name) => is(name),
        Value::Array(names) => names.iter().any(|n| is(n.as_str().expect("type name"))),
        other => panic!("{at}: bad type {other}"),
    };
    if ok {
        Ok(())
    } else {
        Err(format!("{at}: {value} is not of type {rule}"))
    }
}

/// Calls tools, validates each result against its listed schema, and records which tools ran.
struct Exercise {
    schemas: BTreeMap<String, Map<String, Value>>,
    seen: BTreeSet<String>,
    failures: Vec<String>,
}

impl Exercise {
    fn new(tools: &[Tool]) -> Exercise {
        let schemas = tools
            .iter()
            .filter_map(|t| {
                let schema = t.output_schema.as_ref()?;
                Some((t.name.to_string(), (**schema).clone()))
            })
            .collect();
        Exercise {
            schemas,
            seen: BTreeSet::new(),
            failures: Vec::new(),
        }
    }

    /// Call `tool` on `server`, require success, and validate its structured content.
    async fn run(&mut self, server: &TestServer, tool: &str, args: Value) -> Value {
        let got = server.ok(tool, args.clone()).await;
        let schema = self
            .schemas
            .get(tool)
            .unwrap_or_else(|| panic!("{tool} lists no outputSchema"));
        let checker = Schema { root: schema };
        if let Err(why) = checker.check(&Value::Object(schema.clone()), &got, tool) {
            self.failures.push(format!("{tool} {args}: {why}"));
        }
        self.seen.insert(tool.to_owned());
        got
    }
}

/// The shared root plus one fault scenario that always injects an error with some latency.
const SCENARIO_ROOT: &str = concat!(
    "opencollection: \"1.0.0\"\ninfo:\n  name: shop\nextensions:\n  apinata:\n    mockScenarios:\n",
    "      - name: flaky\n        errors: {status: 503, percent: 100}\n        latency: {min: 1, max: 2}\n",
);

const DEV: &str = "name: dev\nvariables:\n  - name: base\n    value: http://api.test/v1\n  - name: token\n    secret: true\n";

const SPEC: &str = r#"{"openapi":"3.0.0","info":{"title":"Petstore","version":"1"},
"paths":{"/pets":{"get":{"summary":"List pets","tags":["pets"]}}}}"#;

/// SPEC with one more operation, for an update.
const SPEC_V2: &str = r#"{"openapi":"3.0.0","info":{"title":"Petstore","version":"2"},
"paths":{"/pets":{"get":{"summary":"List pets","tags":["pets"]}},
"/pets/{id}":{"get":{"summary":"Get pet","tags":["pets"]}}}}"#;

/// SPEC with its one operation replaced, so an update with prune removes `List pets`.
const SPEC_V3: &str = r#"{"openapi":"3.0.0","info":{"title":"Petstore","version":"3"},
"paths":{"/owners":{"get":{"summary":"List owners","tags":["owners"]}}}}"#;

/// A request with an assertion, a `set-cookie` answer and an example, aimed at `uri`.
fn send_target(uri: &str) -> String {
    format!(
        concat!(
            "info:\n  name: r\n  type: http\n  seq: 3\nhttp:\n  method: GET\n  url: \"{uri}/r?a=1\"\n",
            "  params:\n    - name: b\n      value: \"2\"\n      type: query\n",
            "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n",
            "examples:\n  - name: saved\n    description: first\n    response:\n      status: 200\n"
        ),
        uri = uri
    )
}

/// A request whose client-credentials OAuth 2.0 token comes from `uri`.
fn oauth_target(uri: &str) -> String {
    format!(
        concat!(
            "info:\n  name: o\n  type: http\n  seq: 4\nhttp:\n  method: GET\n  url: \"{uri}/r\"\n",
            "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{uri}/token\"\n",
            "    credentials:\n      clientId: app\n      clientSecret: cs\n    scope: read\n",
            "    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n"
        ),
        uri = uri
    )
}

/// An introspection answer with every root, so each optional field of the result is filled.
const GRAPHQL_SCHEMA: &str = r#"{"data":{"__schema":{"queryType":{"name":"Q"},"mutationType":{"name":"M"},"subscriptionType":{"name":"S"},"types":[{"kind":"OBJECT","name":"Q","fields":[{"name":"a","args":[],"type":{"kind":"SCALAR","name":"Int"}}]},{"kind":"OBJECT","name":"M","fields":[{"name":"b","args":[],"type":{"kind":"SCALAR","name":"Int"}}]},{"kind":"OBJECT","name":"S","fields":[{"name":"c","args":[],"type":{"kind":"SCALAR","name":"Int"}}]},{"kind":"SCALAR","name":"Int"}]}}}"#;

async fn upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "tok",
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": "rt",
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(200).set_body_string(GRAPHQL_SCHEMA))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/plain"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("plain words", "text/plain"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", "sid=abc; Path=/")
                .set_body_raw("{\"ok\":true}", "application/json"),
        )
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn every_tool_result_matches_its_output_schema() {
    let up = upstream().await;
    let sb = Sandbox::new();
    let target = send_target(&up.uri());
    let oauth = oauth_target(&up.uri());
    let mut files: Vec<(&str, &str)> = MOCK_ITEMS
        .iter()
        .copied()
        .filter(|(rel, _)| !matches!(*rel, "environments/dev.yml" | "opencollection.yml"))
        .collect();
    let a = request("a", 1, "GET", "http://127.0.0.1:9/a");
    let plain = request("p", 6, "GET", &format!("{}/plain", up.uri()));
    let graphql = format!(
        "info:\n  name: q\n  type: graphql\n  seq: 7\ngraphql:\n  url: \"{}/graphql\"\n",
        up.uri()
    );
    // A server that refuses the subscription's handshake, so a send returns `error` beside its response.
    let refuser = raw_server(
        "HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: 17\r\n\r\n<h1>Not here</h1>",
    )
    .await;
    let subscription = format!(
        "info:\n  name: s\n  type: graphql\n  seq: 8\ngraphql:\n  method: POST\n  url: \"http://127.0.0.1:{refuser}/graphql\"\n  body:\n    query: \"subscription {{ tick }}\"\n"
    );
    files.extend([
        ("opencollection.yml", SCENARIO_ROOT),
        ("environments/dev.yml", DEV),
        ("r.yml", target.as_str()),
        ("o.yml", oauth.as_str()),
        ("p.yml", plain.as_str()),
        ("q.yml", graphql.as_str()),
        ("s.yml", subscription.as_str()),
        (
            "f/folder.yml",
            "info:\n  name: f\n  type: folder\n  seq: 5\n",
        ),
        ("f/a.yml", a.as_str()),
    ]);
    let server = TestServer::start_with(&files, |options| {
        let git = sb
            .options()
            .env("GIT_CEILING_DIRECTORIES", options.root().parent().unwrap());
        options.git(git)
    })
    .await;
    let mut ex = Exercise::new(&server.tools().await);

    // Reads, first with the optional parts empty, then filled where a second call can fill them.
    ex.run(&server, "get_collection", json!({})).await;
    ex.run(&server, "list_items", json!({})).await;
    ex.run(&server, "search", json!({"query": "r"})).await;
    ex.run(&server, "search", json!({"query": "r", "limit": 1}))
        .await;
    ex.run(&server, "check_collection", json!({})).await;
    ex.run(
        &server,
        "replace",
        json!({"pattern": "nothing-matches", "replacement": "x", "dry_run": true}),
    )
    .await;
    ex.run(
        &server,
        "replace",
        json!({"pattern": "127.0.0.1:9", "replacement": "127.0.0.1:8", "dry_run": true}),
    )
    .await;
    ex.run(&server, "list_trusted_hosts", json!({})).await;
    ex.run(&server, "read_request", json!({"path": "r.yml"}))
        .await;
    ex.run(&server, "read_request", json!({"path": "f/a.yml"}))
        .await;
    ex.run(&server, "read_folder", json!({"path": ""})).await;
    ex.run(&server, "read_folder", json!({"path": "f"})).await;
    ex.run(&server, "read_environment", json!({"name": "dev"}))
        .await;
    ex.run(
        &server,
        "generate_code",
        json!({"path": "r.yml", "target": "curl"}),
    )
    .await;

    // Git, outside a repository and then inside one with an edit.
    ex.run(&server, "git_status", json!({})).await;
    sb.git(server.root(), &["init", "-q", "-b", "main"]);
    sb.commit_all(server.root(), "base");
    server.write("f/a.yml", &a.replace("/a", "/b"));
    ex.run(&server, "git_status", json!({})).await;
    ex.run(&server, "git_diff", json!({"path": "f/a.yml"}))
        .await;
    ex.run(
        &server,
        "git_commit",
        json!({"message": "edit", "paths": ["f/a.yml"]}),
    )
    .await;
    ex.run(&server, "list_secret_renames", json!({"since": "HEAD~1"}))
        .await;
    // Branches and a local bare remote, which needs no approval.
    sb.git(
        sb.path(),
        &["init", "-q", "--bare", "-b", "main", "out.git"],
    );
    let bare = sb.path().join("out.git");
    let root = server.root();
    sb.git(root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    sb.git(root, &["push", "-q", "-u", "origin", "main"]);
    sb.git(root, &["branch", "side"]);
    ex.run(&server, "git_branches", json!({})).await;
    ex.run(&server, "git_push", json!({})).await;
    ex.run(&server, "git_pull", json!({})).await;
    ex.run(&server, "git_switch_branch", json!({"branch": "side"}))
        .await;
    ex.run(&server, "git_switch_branch", json!({"branch": "main"}))
        .await;

    // The mock, idle and then with a hit.
    let started = ex
        .run(&server, "mock_start", json!({"env": "dev", "port": 0}))
        .await;
    ex.run(&server, "mock_hits", json!({})).await;
    http_get(port_of(started["url"].as_str().expect("url")), "/ping").await;
    ex.run(&server, "mock_hits", json!({})).await;
    ex.run(&server, "mock_stop", json!({})).await;
    // Again under a scenario, so a hit carries its scenario and fault.
    let started = ex
        .run(
            &server,
            "mock_start",
            json!({"env": "dev", "scenario": "flaky", "seed": 1}),
        )
        .await;
    http_get(port_of(started["url"].as_str().expect("url")), "/ping").await;
    let log = ex.run(&server, "mock_hits", json!({})).await;
    assert_eq!(log["hits"][0]["fault"]["kind"], "error", "{log}");
    ex.run(&server, "mock_stop", json!({})).await;

    // A forward capture: filed, approved as the app does, then started.
    let capture = json!({"hosts": ["127.0.0.1"], "minutes": 1});
    server.err("capture_start", capture.clone()).await;
    let inbox = server.inbox();
    let pending = inbox.pending_captures().expect("inbox");
    inbox.grant_capture(&pending[0]).expect("grant");
    ex.run(&server, "capture_start", capture).await;
    ex.run(&server, "capture_read", json!({})).await;
    ex.run(&server, "capture_stop", json!({})).await;
    ex.run(&server, "capture_read", json!({"offset": 0, "limit": 50}))
        .await;

    // Runtime state: empty, then set, then cleared.
    ex.run(&server, "list_runtime_variables", json!({})).await;
    ex.run(
        &server,
        "set_runtime_variable",
        json!({"name": "n", "value": "v"}),
    )
    .await;
    ex.run(&server, "list_runtime_variables", json!({})).await;
    ex.run(&server, "clear_runtime_variables", json!({})).await;
    ex.run(&server, "list_cookies", json!({})).await;

    // Network, all against the local upstream.
    ex.run(&server, "send_request", json!({"path": "r.yml"}))
        .await;
    ex.run(
        &server,
        "send_request",
        json!({"path": "p.yml", "body_filter": "$.a"}),
    )
    .await;
    let refused = ex
        .run(&server, "send_request", json!({"path": "s.yml"}))
        .await;
    assert!(refused["error"].is_string(), "{refused}");
    ex.run(&server, "list_cookies", json!({})).await;
    ex.run(&server, "clear_cookies", json!({})).await;
    ex.run(
        &server,
        "set_cookie",
        json!({"url": "http://127.0.0.1:9/", "name": "n", "value": "v"}),
    )
    .await;
    ex.run(
        &server,
        "delete_cookie",
        json!({"domain": "127.0.0.1", "path": "/", "name": "n"}),
    )
    .await;
    ex.run(&server, "graphql_schema", json!({"path": "q.yml"}))
        .await;
    ex.run(
        &server,
        "graphql_schema",
        json!({"path": "q.yml", "format": "json", "max_bytes": 20}),
    )
    .await;
    ex.run(&server, "graphql_format", json!({"query": "{ a }"}))
        .await;
    ex.run(&server, "graphql_format", json!({"path": "q.yml"}))
        .await;
    ex.run(
        &server,
        "graphql_validate",
        json!({"query": "{ a { b }", "schema": "type Query { a: Int }"}),
    )
    .await;
    ex.run(
        &server,
        "save_example",
        json!({"path": "r.yml", "name": "one"}),
    )
    .await;
    ex.run(
        &server,
        "rename_example",
        json!({"path": "r.yml", "example": "one", "name": "two"}),
    )
    .await;
    ex.run(
        &server,
        "delete_example",
        json!({"path": "r.yml", "example": "two"}),
    )
    .await;
    ex.run(
        &server,
        "add_example",
        json!({"path": "r.yml", "name": "by hand", "status": 200,
               "headers": [{"name": "Content-Type", "value": "application/json"}],
               "body": "{"}),
    )
    .await;
    ex.run(
        &server,
        "add_example",
        json!({"path": "r.yml", "name": "bare", "status": 204}),
    )
    .await;
    for example in ["by hand", "bare"] {
        ex.run(
            &server,
            "delete_example",
            json!({"path": "r.yml", "example": example}),
        )
        .await;
    }
    ex.run(&server, "export_har", json!({"path": "r.yml"}))
        .await;
    ex.run(&server, "export_openapi", json!({})).await;
    ex.run(
        &server,
        "export_openapi",
        json!({"format": "yaml", "max_bytes": 20}),
    )
    .await;
    ex.run(&server, "export_postman", json!({})).await;
    ex.run(&server, "run_folder", json!({"path": ""})).await;
    ex.run(&server, "run_folder", json!({"path": "f"})).await;
    for action in ["status", "fetch", "status", "refresh", "clear"] {
        ex.run(
            &server,
            "oauth2_token",
            json!({"path": "o.yml", "action": action}),
        )
        .await;
    }

    // Writes to the tree.
    ex.run(
        &server,
        "update_request",
        json!({"path": "f/a.yml", "name": "a2"}),
    )
    .await;
    ex.run(
        &server,
        "update_folder",
        json!({"path": "", "docs": "# Shop"}),
    )
    .await;
    ex.run(
        &server,
        "create_request",
        json!({"parent": "", "name": "Fresh"}),
    )
    .await;
    ex.run(
        &server,
        "import_request",
        json!({"text": "curl http://127.0.0.1:9/ping", "format": "curl", "parent": "f", "name": "ping"}),
    )
    .await;
    let imported = ex
        .run(&server, "import_collection", json!({"text": SPEC}))
        .await;
    // An update dry run fills the flattened update report.
    let folder = imported["collections"][0]["path"]
        .as_str()
        .expect("imported folder");
    let update = ex
        .run(
            &server,
            "import_collection",
            json!({"text": SPEC_V2, "update": true, "into": folder, "dry_run": true}),
        )
        .await;
    assert_eq!(update["dry_run"], true, "{update}");
    // An update of a collection without a baseline fills `notes`, so its item schema is checked.
    let noted = ex
        .run(
            &server,
            "import_collection",
            json!({"text": SPEC_V2, "update": true}),
        )
        .await;
    assert!(
        noted["notes"].as_array().is_some_and(|n| !n.is_empty()),
        "{noted}"
    );
    // A real update of the imported folder prunes its one request, so a whole prune restores.
    let pruned = ex
        .run(
            &server,
            "import_collection",
            json!({"text": SPEC_V3, "update": true, "into": folder, "prune": true}),
        )
        .await;
    assert_eq!(
        pruned["pruned"].as_array().map(Vec::len),
        Some(1),
        "{pruned}"
    );
    ex.run(&server, "restore_pruned", json!({})).await;
    ex.run(&server, "scrub_example_userinfo", json!({})).await;
    ex.run(&server, "create_folder", json!({"parent": "", "name": "g"}))
        .await;
    ex.run(
        &server,
        "clone_request",
        json!({"path": "Fresh.yml", "name": "Copy"}),
    )
    .await;
    ex.run(
        &server,
        "clone_folder",
        json!({"path": "f", "name": "f copy"}),
    )
    .await;
    ex.run(
        &server,
        "rename_item",
        json!({"path": "Copy.yml", "name": "Moved"}),
    )
    .await;
    ex.run(
        &server,
        "move_item",
        json!({"path": "Moved.yml", "inside": "g"}),
    )
    .await;
    ex.run(&server, "delete_item", json!({"path": "g/Moved.yml"}))
        .await;
    ex.run(&server, "restore_item", json!({})).await;
    ex.run(&server, "delete_item", json!({"path": "g/Moved.yml"}))
        .await;
    // A locked later sibling makes the delete report a warning; root ignores the lock.
    #[cfg(unix)]
    {
        let locked = server.root().join("g");
        let guard = common::ModeGuard::set(&locked, 0o555);
        let enforced = std::fs::write(locked.join("probe"), "").is_err();
        let out = ex
            .run(&server, "delete_item", json!({"path": "Fresh.yml"}))
            .await;
        guard.restore();
        if enforced {
            assert!(
                out["warnings"].as_array().is_some_and(|w| !w.is_empty()),
                "{out}"
            );
        }
    }

    // Environments.
    ex.run(&server, "create_environment", json!({"name": "tmp"}))
        .await;
    ex.run(&server, "duplicate_environment", json!({"name": "tmp"}))
        .await;
    ex.run(
        &server,
        "rename_environment",
        json!({"from": "tmp copy", "to": "tmp2"}),
    )
    .await;
    ex.run(
        &server,
        "update_environment",
        json!({"name": "tmp2", "set": [{"name": "a", "value": "b"}]}),
    )
    .await;
    ex.run(&server, "delete_environment", json!({"name": "tmp2"}))
        .await;
    ex.run(&server, "create_global_environment", json!({"name": "g"}))
        .await;
    ex.run(
        &server,
        "duplicate_global_environment",
        json!({"name": "g"}),
    )
    .await;
    ex.run(
        &server,
        "rename_global_environment",
        json!({"from": "g copy", "to": "g2"}),
    )
    .await;
    ex.run(
        &server,
        "update_global_environment",
        json!({"name": "g2", "set": [{"name": "a", "value": "b"}]}),
    )
    .await;
    ex.run(&server, "list_global_environments", json!({})).await;
    ex.run(&server, "read_global_environment", json!({"name": "g2"}))
        .await;
    // A refused connection is an errored tally, so the load call still succeeds.
    server.write(
        "load-target.yml",
        &request("load-target", 99, "GET", "http://127.0.0.1:9/ok"),
    );
    ex.run(
        &server,
        "run_load",
        json!({"path": "load-target.yml", "users": 1, "duration_secs": 5, "iterations": 1}),
    )
    .await;

    server.write("ws-read.yml", WS_ITEM);
    ex.run(&server, "read_request", json!({"path": "ws-read.yml"}))
        .await;
    // The session kinds' own sections, read and written back, validate too.
    server.write(
        "sio-read.yml",
        "info:\n  name: Chat\n  type: socketio\n  seq: 30\n\nsocketio:\n  url: http://127.0.0.1:9/sio\n  connectAuth: '{}'\n  message:\n    - title: hello\n      selected: true\n      event: greet\n      args: '[]'\n      ack: false\n  auth: inherit\n",
    );
    server.write(
        "grpc-read.yml",
        "info:\n  name: Greeter\n  type: grpc\n  seq: 31\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /pkg.Greeter/Hello\n  methodType: unary\n  protoFilePath: protos/a.proto\n  message:\n    - title: first\n      message: '{}'\n  auth: inherit\n",
    );
    server.write(
        "mcp-read.yml",
        "info:\n  name: Local\n  type: mcp\n  seq: 32\n\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - server.js\n  env:\n    - name: A\n      value: \"1\"\n  calls:\n    - title: first\n      selected: true\n      tool: add\n      arguments: '{}'\n",
    );
    for rel in [
        "ws-read.yml",
        "sio-read.yml",
        "grpc-read.yml",
        "mcp-read.yml",
    ] {
        let mut doc = ex.run(&server, "read_request", json!({"path": rel})).await;
        doc["path"] = json!(rel);
        doc["docs"] = json!("checked");
        ex.run(&server, "update_request", doc).await;
    }
    // A changed command line adds `notes`, which the output schema must allow.
    let mut doc = ex
        .run(&server, "read_request", json!({"path": "mcp-read.yml"}))
        .await;
    doc["path"] = json!("mcp-read.yml");
    doc["mcp"]["command"] = json!("deno");
    let noted = ex.run(&server, "update_request", doc).await;
    assert!(noted.get("notes").is_some(), "{noted}");
    for kind in ["websocket", "socketio", "grpc", "mcp"] {
        ex.run(
            &server,
            "create_request",
            json!({"parent": "", "name": format!("new {kind}"), "kind": kind}),
        )
        .await;
    }
    let p = peer(Script::open(Then::Say(vec![
        Frame::Text("hi".into()),
        Frame::Binary(vec![1]),
        Frame::Close(1000, "done"),
    ])))
    .await;
    server.write("w.yml", &ws_item(&p.ws("/ws"), "", ""));
    ex.run(
        &server,
        "ws_exchange",
        json!({"path": "w.yml", "messages": [], "until": {"idle_ms": 500}}),
    )
    .await;

    let g = grpc_server().await;
    server.write("echo.proto", ECHO_PROTO);
    server.write(
        "g.yml",
        &grpc_item(&g.url(false), "/echo.Echo/Unary", true, MESSAGES, ""),
    );
    ex.run(&server, "grpc_call", json!({"path": "g.yml"})).await;
    ex.run(&server, "grpc_methods", json!({"path": "g.yml"}))
        .await;
    ex.run(&server, "run_folder", json!({"path": "g.yml"}))
        .await;

    let mcp = mcp_server(McpScript::default()).await;
    let sum = [("sum", "add", r#"{"a": 1, "b": 2}"#)];
    server.write("mc.yml", &mcp_item("mc", 30, &mcp.url, "", &sum, ""));
    ex.run(
        &server,
        "mcp_call",
        json!({"path": "mc.yml", "call": "sum"}),
    )
    .await;
    ex.run(
        &server,
        "mcp_call",
        json!({"path": "mc.yml", "tool": "add", "arguments": {"a": 2}}),
    )
    .await;
    ex.run(
        &server,
        "mcp_call",
        json!({"path": "mc.yml", "tool": "add", "arguments": {"a": 2}, "max_answer_bytes": 1}),
    )
    .await;
    ex.run(
        &server,
        "mcp_call",
        json!({"path": "mc.yml", "tool": "nope"}),
    )
    .await;

    // A capture: filed, approved as the app's "Allow once" does, started, read, stopped, imported.
    let capture_args = json!({"hosts": ["127.0.0.1"], "minutes": 5, "upstream": up.uri()});
    server.err("capture_start", capture_args.clone()).await;
    let inbox = server.inbox();
    let pending = inbox.pending_captures().expect("inbox");
    inbox.grant_capture(&pending[0]).expect("grant");
    let started = ex.run(&server, "capture_start", capture_args).await;
    http_get(port_of(started["proxy"].as_str().expect("proxy")), "/plain").await;
    for _ in 0..100 {
        if ex.run(&server, "capture_read", json!({})).await["total"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    ex.run(&server, "capture_stop", json!({})).await;
    ex.run(&server, "capture_import", json!({"into": "recorded"}))
        .await;

    let listed: BTreeSet<String> = ex.schemas.keys().cloned().collect();
    let missed: Vec<&String> = listed.difference(&ex.seen).collect();
    assert!(
        missed.is_empty(),
        "tools with an outputSchema this test never called: {missed:?}"
    );
    assert!(
        ex.failures.is_empty(),
        "results that break their schema:\n{}",
        ex.failures.join("\n")
    );
}
