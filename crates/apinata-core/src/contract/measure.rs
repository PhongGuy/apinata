//! Timing and stack probes behind the contract bounds. Run one in release with
//! `-- --ignored --nocapture`.

use super::WrittenPathFit;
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

#[test]
#[ignore = "timing probe; run in release with --nocapture"]
fn parse_the_largest_description_the_loader_accepts() {
    // Grow until the loader refuses, then time the last size it took, in both forms.
    let mut n = 1000;
    let mut accepted = None;
    loop {
        let bytes = serde_json::to_vec(&large_description(n)).expect("serializes");
        if load(&bytes).is_err() {
            break;
        }
        accepted = Some(n);
        n += n / 2;
    }
    let n = accepted.expect("the smallest description loads");
    let json_bytes = serde_json::to_vec(&large_description(n)).expect("serializes");
    let yaml_bytes = yaml_serde::to_string(&large_description(n))
        .expect("serializes")
        .into_bytes();
    for (name, bytes) in [("json", &json_bytes), ("yaml", &yaml_bytes)] {
        let start = Instant::now();
        match load(bytes) {
            Ok(loaded) => {
                let version = Version::of(&loaded.value).expect("a version");
                let index = OperationIndex::build(&loaded.value, version);
                println!(
                    "{name}: n {n}, {} bytes, {} operations, load and index {:?}",
                    bytes.len(),
                    index.len(),
                    start.elapsed()
                );
            }
            Err(e) => println!(
                "{name}: n {n}, {} bytes, refused after {:?}: {e:?}",
                bytes.len(),
                start.elapsed()
            ),
        }
    }
    // The byte cap alone: 64 MiB of one long string is a single value.
    let pad = "x".repeat((64 << 20) - 200);
    let padded =
        format!(r#"{{"openapi":"3.0.3","info":{{"title":"{pad}","version":"1"}},"paths":{{}}}}"#);
    let start = Instant::now();
    let loaded = load(padded.as_bytes()).is_ok();
    println!(
        "64 MiB of one string: {} bytes, loaded {loaded}, {:?}",
        padded.len(),
        start.elapsed()
    );
}

/// A 3.0 document whose `Page` schema has the shape of a typical list endpoint.
pub(super) fn realistic() -> Value {
    json!({"components": {"schemas": {
        "Page": {"type": "object", "required": ["items", "total"], "properties": {
            "items": {"type": "array", "items": {"$ref": "#/components/schemas/Pet"}},
            "total": {"type": "integer", "minimum": 0},
            "next": {"type": "string", "nullable": true}
        }},
        "Base": {"type": "object", "required": ["id"], "properties": {
            "id": {"type": "integer"},
            "created": {"type": "string", "format": "date-time"}
        }},
        "Pet": {"allOf": [
            {"$ref": "#/components/schemas/Base"},
            {"type": "object", "required": ["name", "status"], "properties": {
                "name": {"type": "string", "minLength": 1, "maxLength": 100},
                "status": {"type": "string", "enum": ["available", "pending", "sold"]},
                "tags": {"type": "array", "maxItems": 50, "items": {"$ref": "#/components/schemas/Tag"}},
                "owner": {"oneOf": [{"$ref": "#/components/schemas/Person"}, {"type": "string"}]},
                "weight": {"type": "number", "multipleOf": 0.5}
            }}
        ]},
        "Tag": {"type": "object", "required": ["id", "label"], "additionalProperties": false, "properties": {
            "id": {"type": "integer"},
            "label": {"type": "string"}
        }},
        "Person": {"type": "object", "required": ["name"], "properties": {
            "name": {"type": "string"},
            "email": {"type": "string", "format": "email"}
        }}
    }}})
}

/// A 3.1 document whose `C0` reaches `C<n>` through `n` one-branch `allOf` refs.
pub(super) fn chain(n: usize) -> Value {
    let mut schemas = Map::new();
    for i in 0..n {
        schemas.insert(
            format!("C{i}"),
            json!({"allOf": [{"$ref": format!("#/components/schemas/C{}", i + 1)}]}),
        );
    }
    schemas.insert(format!("C{n}"), json!({"type": "object"}));
    json!({"components": {"schemas": schemas}})
}

#[test]
#[ignore = "timing probe; run in release with --nocapture"]
fn validate_a_10_mb_body() {
    use super::validate::{EvalBounds, validate};
    let root = realistic();
    let pet = |i: u64| {
        json!({"id": i, "created": "2026-01-01T00:00:00Z", "name": format!("pet {i}"),
        "status": "available", "tags": [{"id": 1, "label": "a"}, {"id": 2, "label": "b"}],
        "owner": {"name": "o", "email": "o@x.test"}, "weight": 1.5})
    };
    let each = serde_json::to_vec(&pet(100_000)).expect("serializes").len() + 1;
    let count = (10 << 20) / each + 1;
    let body = json!({"items": (0..count as u64).map(pet).collect::<Vec<_>>(), "total": count, "next": null});
    let text = serde_json::to_string(&body).expect("serializes");
    let start = Instant::now();
    let parsed: Value = serde_json::from_str(&text).expect("parses");
    let parse = start.elapsed();
    let unbounded = EvalBounds {
        visits: u64::MAX,
        depth: EvalBounds::DEFAULT.depth,
    };
    let start = Instant::now();
    let result = validate(
        &root,
        Version::V30,
        &root["components"]["schemas"]["Page"],
        "/components/schemas/Page",
        &parsed,
        unbounded,
    );
    let took = start.elapsed();
    assert_eq!(
        result.verdict(),
        crate::contract::ContractVerdict::Pass,
        "{result:?}"
    );
    println!(
        "body {} bytes: parse {parse:?}, validate {took:?}, {} visits",
        text.len(),
        result.visits
    );

    let n = 4_000u64;
    let unique = Value::Array((0..n).map(Value::from).collect());
    let doc = json!({"components": {"schemas": {"U": {"type": "array", "uniqueItems": true}}}});
    let start = Instant::now();
    let result = validate(
        &doc,
        Version::V31,
        &doc["components"]["schemas"]["U"],
        "/components/schemas/U",
        &unique,
        unbounded,
    );
    println!(
        "uniqueItems over {n} items: {:?}, {} visits",
        start.elapsed(),
        result.visits
    );
}

#[test]
#[ignore = "stack probe; CONTRACT_STACK_KIB and CONTRACT_DEPTH choose the run"]
fn depth_cap_stack_probe() {
    use super::validate::{EvalBounds, validate};
    let number = |name: &str, default: usize| {
        std::env::var(name).map_or(default, |v| v.parse().expect("a number"))
    };
    let kib = number("CONTRACT_STACK_KIB", 512);
    let depth = number("CONTRACT_DEPTH", EvalBounds::DEFAULT.depth);
    let verdict = std::thread::Builder::new()
        .stack_size(kib << 10)
        .spawn(move || {
            let root = chain(2 * depth);
            let bounds = EvalBounds {
                visits: u64::MAX,
                depth,
            };
            validate(
                &root,
                Version::V31,
                &root["components"]["schemas"]["C0"],
                "/components/schemas/C0",
                &json!({}),
                bounds,
            )
            .verdict()
        })
        .expect("spawns")
        .join()
        .expect("no panic");
    println!("depth {depth} on {kib} KiB: {verdict:?}");
}

#[test]
#[ignore = "timing probe; run in release with --nocapture"]
fn comparison_heavy_shapes() {
    use super::validate::{EvalBounds, validate};
    let unbounded = EvalBounds {
        visits: u64::MAX,
        depth: EvalBounds::DEFAULT.depth,
    };
    // Each shape runs unbounded, then under the default bounds.
    let run = |schema: Value, body: &Value| {
        let doc = json!({"components": {"schemas": {"S": schema}}});
        let mut runs = Vec::new();
        for bounds in [unbounded, EvalBounds::DEFAULT] {
            let start = Instant::now();
            let result = validate(
                &doc,
                Version::V31,
                &doc["components"]["schemas"]["S"],
                "/components/schemas/S",
                body,
                bounds,
            );
            runs.push(format!(
                "{:?}, {} visits, {}",
                start.elapsed(),
                result.visits,
                word(&result.verdict())
            ));
        }
        runs.join(" | default: ")
    };

    // 1000 arrays of 2000 numbers that differ only in their last element: every pair is compared in full.
    let (n, width) = (1_000u64, 2_000u64);
    let body = Value::Array(
        (0..n)
            .map(|i| {
                Value::Array(
                    (0..width)
                        .map(|j| Value::from(if j + 1 == width { i } else { j }))
                        .collect(),
                )
            })
            .collect(),
    );
    let bytes = serde_json::to_vec(&body).expect("serializes").len();
    println!(
        "uniqueItems over {n} near-equal arrays of {width} ({bytes} bytes): {}",
        run(json!({"uniqueItems": true}), &body)
    );

    // 1000 strings of 10 KiB that differ only in their last bytes.
    let long = |i: u64| Value::from(format!("{}{i:04}", "a".repeat(10 * 1024)));
    let body = Value::Array((0..n).map(long).collect());
    println!(
        "uniqueItems over {n} near-equal 10 KiB strings: {}",
        run(json!({"uniqueItems": true}), &body)
    );
    let allowed: Vec<Value> = (n..2 * n).map(long).collect();
    println!(
        "enum of {n} 10 KiB strings over {n} non-members: {}",
        run(json!({"items": {"enum": allowed}}), &body)
    );

    // Each of `m` body strings scanned against an enum of `k` values it is not in.
    let (k, m) = (10_000u64, 10_000u64);
    let allowed: Vec<Value> = (0..k).map(|i| Value::from(format!("value {i}"))).collect();
    let body = Value::Array((0..m).map(|i| Value::from(format!("other {i}"))).collect());
    println!(
        "enum of {k} over {m} items: {}",
        run(json!({"items": {"enum": allowed}}), &body)
    );

    // Elements past a spent default budget still each cost a refused visit.
    let body = Value::Array(vec![Value::from(0); 5_000_000]);
    let doc = json!({"components": {"schemas": {"S": {"items": {"type": "integer"}}}}});
    let start = Instant::now();
    let result = validate(
        &doc,
        Version::V31,
        &doc["components"]["schemas"]["S"],
        "/components/schemas/S",
        &body,
        EvalBounds::DEFAULT,
    );
    println!(
        "5M-element array under the default budget: {:?}, {} visits",
        start.elapsed(),
        result.visits
    );
}

fn word(v: &crate::contract::ContractVerdict) -> &'static str {
    match v {
        crate::contract::ContractVerdict::Pass => "pass",
        crate::contract::ContractVerdict::Fail => "fail",
        _ => "skipped",
    }
}

#[test]
#[ignore = "timing probe; run in release with --nocapture"]
fn match_in_a_bucket_of_15_000_operations() {
    use super::matcher::{Sent, match_operation};
    use crate::item_path::ItemPath;
    let mut paths = Map::new();
    for i in 0..15_000 {
        paths.insert(
            format!("/resources/{{kind}}/items{i}/{{id}}/parts"),
            json!({"get": {}}),
        );
    }
    let start = Instant::now();
    let index = OperationIndex::build(&json!({"openapi": "3.0.3", "paths": paths}), Version::V30);
    println!("index {} operations: {:?}", index.len(), start.elapsed());
    let path = ItemPath::new("r.yml").expect("item path");
    let cases = [
        ("first", "items0"),
        ("last", "items14999"),
        ("none", "items15000"),
    ];
    for (name, item) in cases {
        let raw = format!("{{{{base}}}}/resources/{{{{kind}}}}/{item}/42/parts");
        let sent = format!("https://api.test/v1/resources/pets/{item}/42/parts");
        let rounds = 1000;
        let start = Instant::now();
        for _ in 0..rounds {
            std::hint::black_box(match_operation(
                &index,
                None,
                &[],
                &path,
                &raw,
                Sent {
                    url: &sent,
                    fit: WrittenPathFit::Exact,
                },
                "GET",
            ));
        }
        println!("{name}: {:?} per request", start.elapsed() / rounds);
    }
}

#[test]
#[ignore = "probe; run with --nocapture"]
fn what_url_normalisation_does_to_a_path_segment() {
    let written = [
        "plain", "a b", "a%20b", "a%2Fb", "a%2fb", "%2e", "%2E%2e", ".", "..", "a\\b", "a\tb",
        " lead", "trail ", "é", "%C3%A9", "%c3%a9", "a;b", "a|b", "a^b", "a{b}", "{id}", ":id",
        "a%", "%zz", "a+b", "a@b", "a:b", "a~b", "a'b", "a\"b", "a<b>", "a`b", "%00", "a%0Ab",
    ];
    for segment in written {
        let parsed = url::Url::parse(&format!("http://h.test/x/{segment}/y?q#f"));
        match parsed {
            Ok(url) => println!("{segment:?} -> {:?}", url.path()),
            Err(e) => println!("{segment:?} -> error {e}"),
        }
    }
}
