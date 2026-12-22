//! Shared fixtures for the contract tests.

use apinata_core::Collection;
use apinata_core::contract::{
    Contract, ContractCheckKind, ContractReport, ContractVerdict, WrittenPathFit,
};
use apinata_core::{ItemPath, Response};
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

/// A minimal root collection file.
pub const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

/// A collection in a fresh directory whose root file is `text`.
pub fn open(text: &str) -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    fs::write(dir.path().join("opencollection.yml"), text).expect("root");
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}

/// A 3.0 pet store covering each check's branches.
pub fn petstore() -> Value {
    json!({"openapi": "3.0.3", "info": {"title": "p", "version": "1"},
    "servers": [{"url": "https://api.test/v1"}],
    "paths": {
        "/pets": {"get": {"responses": {
            "200": {"description": "ok",
                "headers": {"X-Rate": {"required": true, "schema": {"type": "integer"}}, "Content-Type": {"required": true}},
                "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Page"}}}},
            "404": {"description": "missing"},
            "4XX": {"description": "client", "content": {"application/problem+json": {"schema": {"type": "object", "required": ["title"]}}}},
            "5xx": {"description": "server", "content": {"application/json": {"schema": {"type": "object"}}}},
            "default": {"description": "other", "content": {"text/plain": {}}}
        }}},
        "/pets/{id}": {
            "get": {"responses": {"200": {"$ref": "#/components/responses/Pet"}, "204": {"description": "none"}, "418": {"$ref": "#/components/responses/Nope"}}},
            "head": {"responses": {"200": {"description": "h", "content": {"application/json": {"schema": {"type": "object"}}}}}}
        },
        "/files": {"get": {"responses": {"200": {"description": "f", "content": {"image/*": {}}}}}},
        "/any": {"get": {"responses": {"200": {"description": "a", "content": {"*/*": {"schema": {"type": "object"}}}}}}},
        "/traced": {"get": {"responses": {"200": {"description": "t", "headers": {"X-Trace": {"$ref": "#/components/headers/Nope"}}}}}}
    },
    "components": {
        "responses": {"Pet": {"description": "one", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Pet"}}}}},
        "schemas": {
            "Page": {"type": "object", "required": ["items"], "properties": {"items": {"type": "array", "items": {"$ref": "#/components/schemas/Pet"}}}},
            "Pet": {"type": "object", "required": ["id", "name"], "properties": {
                "id": {"type": "integer"}, "name": {"type": "string"}, "tag": {"type": "string", "nullable": true}}}
        }
    }})
}

/// `doc` parsed as the contract of a collection whose root file is `root`.
pub fn contract_in(root: &str, doc: &Value) -> Contract {
    let (_dir, c) = open(root);
    Contract::parse(&c, &serde_json::to_vec(doc).expect("serializes")).expect("parses")
}

/// A response with `status`, a JSON content type and `body`.
pub fn json(status: u16, body: &str) -> Response {
    Response::new(status)
        .with_header("Content-Type", "application/json")
        .with_text_body(body)
}

/// `url` as it would go out when its leading `{{variable}}` holds a bare local origin.
pub fn sent(url: &str) -> String {
    match url
        .strip_prefix("{{")
        .and_then(|rest| rest.split_once("}}"))
    {
        Some((_, rest)) => format!("http://127.0.0.1{rest}"),
        None => url.to_owned(),
    }
}

/// The report for `method url` sent from the request file `path`.
pub fn check(
    contract: &Contract,
    path: &str,
    method: &str,
    url: &str,
    response: &Response,
) -> ContractReport {
    check_sent(contract, path, method, url, &sent(url), response)
}

/// The report for `method url` from the request file `path`, which went out as `sent`.
pub fn check_sent(
    contract: &Contract,
    path: &str,
    method: &str,
    url: &str,
    sent: &str,
    response: &Response,
) -> ContractReport {
    contract.check(
        &ItemPath::new(path).expect("item path"),
        url,
        sent,
        WrittenPathFit::Exact,
        method,
        response,
    )
}

/// Each check as its kind and `pass`, `fail` or `skipped`.
pub fn verdicts(report: &ContractReport) -> Vec<(ContractCheckKind, &'static str)> {
    report
        .checks
        .iter()
        .map(|c| {
            (
                c.kind,
                match c.verdict {
                    ContractVerdict::Pass => "pass",
                    ContractVerdict::Fail => "fail",
                    ContractVerdict::Skipped { .. } => "skipped",
                    _ => "other",
                },
            )
        })
        .collect()
}

/// The reason of the skipped check of `kind`.
pub fn skip_reason(report: &ContractReport, kind: ContractCheckKind) -> String {
    let found = report
        .checks
        .iter()
        .find(|c| c.kind == kind)
        .expect("a check of that kind");
    match &found.verdict {
        ContractVerdict::Skipped { reason, .. } => reason.clone(),
        other => panic!("{kind:?} is {other:?}"),
    }
}
