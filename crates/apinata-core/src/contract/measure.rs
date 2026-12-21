//! Timing and stack probes behind the contract bounds. Run one in release with
//! `-- --ignored --nocapture`.

use super::index::OperationIndex;
use crate::import::load::load;
use crate::import::openapi::version::Version;
use serde_json::{Map, Value, json};
use std::time::Instant;

/// A 3.0 description of `n` resources, each with a schema and two operations.
pub(super) fn large_description(n: usize) -> Value {
    let mut schemas = Map::new();
    let mut paths = Map::new();
    for i in 0..n {
        let prev = i.saturating_sub(1);
        schemas.insert(
            format!("Resource{i}"),
            json!({
                "type": "object",
                "required": ["id", "name"],
                "description": "A resource with a reasonably long description so the document carries realistic prose.",
                "properties": {
                    "id": {"type": "integer", "format": "int64", "minimum": 0},
                    "name": {"type": "string", "maxLength": 200},
                    "status": {"type": "string", "enum": ["active", "inactive", "pending"]},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "parent": {"$ref": format!("#/components/schemas/Resource{prev}")},
                    "created": {"type": "string", "format": "date-time"},
                    "score": {"type": "number", "nullable": true},
                    "meta": {"type": "object", "additionalProperties": {"type": "string"}}
                }
            }),
        );
        let one = json!({"$ref": format!("#/components/schemas/Resource{i}")});
        paths.insert(
            format!("/resources{i}/{{id}}"),
            json!({
                "get": {
                    "operationId": format!("get{i}"),
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}],
                    "responses": {
                        "200": {"description": "ok", "content": {"application/json": {"schema": one}}},
                        "404": {"description": "missing"}
                    }
                },
                "put": {
                    "operationId": format!("put{i}"),
                    "requestBody": {"content": {"application/json": {"schema": one}}},
                    "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": one}}}}
                }
            }),
        );
    }
    json!({
        "openapi": "3.0.3",
        "info": {"title": "large", "version": "1"},
        "servers": [{"url": "https://api.test/v1"}],
        "paths": paths,
        "components": {"schemas": schemas}
    })
}

#[test]
#[ignore = "timing probe; run in release with --nocapture"]
fn parse_and_index_a_6_mb_description() {
    let mut n = 1000;
    let json_bytes = loop {
        let bytes = serde_json::to_vec(&large_description(n)).expect("serializes");
        if bytes.len() >= 6 << 20 {
            break bytes;
        }
        n += n / 2;
    };
    let yaml_bytes = yaml_serde::to_string(&large_description(n))
        .expect("serializes")
        .into_bytes();
    for (name, bytes) in [("json", &json_bytes), ("yaml", &yaml_bytes)] {
        let start = Instant::now();
        let loaded = load(bytes).expect("loads");
        let parsed = start.elapsed();
        let version = Version::of(&loaded.value).expect("a version");
        let index = OperationIndex::build(&loaded.value, version);
        println!(
            "{name}: {} bytes, {} operations, load {parsed:?}, load and index {:?}",
            bytes.len(),
            index.len(),
            start.elapsed()
        );
    }
}
