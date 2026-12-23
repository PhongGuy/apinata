//! Three-valued validation of a JSON body against an OpenAPI schema.
//!
//! Each keyword passes, fails or is unknown; anything not checked in full is unknown, never a
//! pass. `$ref`s are followed one hop at a time so a 3.1 ref's siblings apply at their own place.

use super::pattern::{PatternOutcome, Patterns};
use super::{ContractVerdict, SchemaFailure, push_segment};
use crate::import::openapi::refs::{Cut, Resolver};
use crate::import::openapi::version::Version;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::HashSet;

/// How much one body's validation may do.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EvalBounds {
    pub(crate) visits: u64,
    pub(crate) depth: usize,
    /// The match work one `pattern` check may do, in weight x (subject bytes + 1).
    pub(crate) pattern_work_each: u64,
    /// The longest `pattern` text that is parsed at all.
    pub(crate) pattern_bytes_max: usize,
    /// The deepest group nesting a `pattern` may have.
    pub(crate) pattern_depth_max: usize,
}

impl EvalBounds {
    // Visits: twice what a 10 MB list body needs, under 2 s in release. Depth: the deepest
    // that fits a 512 KiB stack in a debug build.
    pub(crate) const DEFAULT: EvalBounds = EvalBounds {
        visits: 3_000_000,
        depth: 256,
        pattern_work_each: 27_000_000,
        pattern_bytes_max: 8192,
        pattern_depth_max: 64,
    };
}

/// What validating one body found.
#[derive(Debug)]
pub(crate) struct BodyResult {
    pub(crate) failures: Vec<SchemaFailure>,
    /// The root's Unknown: its reason and schema pointer; `None` unless the root was Unknown.
    pub(crate) unknown: Option<(String, String)>,
    /// The visits spent, read by the bound tests and probes.
    #[cfg(test)]
    pub(crate) visits: u64,
}

impl BodyResult {
    /// `Fail` with any failure, else `Skipped` with `unknown`, else `Pass`.
    pub(crate) fn verdict(&self) -> ContractVerdict {
        if !self.failures.is_empty() {
            return ContractVerdict::Fail;
        }
        match &self.unknown {
            Some((reason, path)) => ContractVerdict::Skipped {
                reason: reason.clone(),
                schema_path: Some(path.clone()),
            },
            None => ContractVerdict::Pass,
        }
    }
}

/// Validate `body` against `schema`, a value inside `root` found at the pointer `schema_path`.
pub(crate) fn validate(
    root: &Value,
    version: Version,
    schema: &Value,
    schema_path: &str,
    body: &Value,
    bounds: EvalBounds,
) -> BodyResult {
    let mut eval = Eval {
        version,
        resolver: Resolver::new(root, version),
        bounds,
        visits: 0,
        nodes: 0,
        on_path: HashSet::new(),
        patterns: Patterns::default(),
    };
    let mut failures = Vec::new();
    let at = Place {
        schema_path: schema_path.to_owned(),
        instance_path: String::new(),
        depth: 0,
        chain: 0,
    };
    let unknown = match eval.visit(schema, body, &at, &mut failures) {
        Tri::Unknown {
            reason,
            schema_path,
        } => Some((reason, schema_path)),
        Tri::Pass | Tri::Fail => None,
    };
    BodyResult {
        failures,
        unknown,
        #[cfg(test)]
        visits: eval.visits,
    }
}

/// Nodes JSON equality compares in about the time one visit takes, in release.
const NODES_PER_VISIT: u64 = 64;

pub(super) const BUDGET: &str = "the body is too large to check in full";
const DEEP: &str = "the body or schema nests too deeply to check";
const CYCLE: &str = "the schema refers back to itself at the same place in the body";
const UNSUPPORTED: &str = "a keyword this check does not support";

/// Keywords that only describe a value and never constrain it.
const ANNOTATIONS: &[&str] = &[
    "format",
    "discriminator",
    "readOnly",
    "writeOnly",
    "title",
    "description",
    "default",
    "example",
    "examples",
    "deprecated",
    "xml",
    "externalDocs",
    "$comment",
    "$schema",
    "$id",
    "$defs",
    "contentEncoding",
    "contentMediaType",
    "contentSchema",
];

/// Keywords that constrain a value but are not checked, so they make the result unknown.
const NOT_CHECKED: &[&str] = &[
    "unevaluatedProperties",
    "unevaluatedItems",
    "$dynamicRef",
    "$dynamicAnchor",
    "$recursiveRef",
    "if",
    "then",
    "else",
    "dependentRequired",
    "dependentSchemas",
    "dependencies",
    "contains",
    "minContains",
    "maxContains",
    "propertyNames",
    "patternProperties",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tri {
    Pass,
    Fail,
    Unknown { reason: String, schema_path: String },
}

impl Tri {
    fn unknown(reason: impl Into<String>, schema_path: &str) -> Tri {
        Tri::Unknown {
            reason: reason.into(),
            schema_path: schema_path.to_owned(),
        }
    }
}

/// Conjunction: Fail if any result failed, else the first Unknown, else Pass. Callers collect
/// every result first, so each failure is recorded and each visit charged.
fn all(results: impl IntoIterator<Item = Tri>) -> Tri {
    let mut unknown = None;
    for r in results {
        match r {
            Tri::Fail => return Tri::Fail,
            Tri::Unknown { .. } if unknown.is_none() => unknown = Some(r),
            _ => {}
        }
    }
    unknown.unwrap_or(Tri::Pass)
}

/// Where one visit stands: its schema and body pointers, its nesting and its `$ref` chain length.
struct Place {
    schema_path: String,
    instance_path: String,
    depth: usize,
    chain: usize,
}

impl Place {
    /// A child schema at `schema_path`/`keys` over the same body value.
    fn schema(&self, keys: &[&str]) -> Place {
        let mut schema_path = self.schema_path.clone();
        for key in keys {
            push_segment(&mut schema_path, key);
        }
        Place {
            schema_path,
            instance_path: self.instance_path.clone(),
            depth: self.depth + 1,
            chain: 0,
        }
    }

    /// A child schema over the body's member or element `segment`.
    fn member(&self, keys: &[&str], segment: &str) -> Place {
        let mut place = self.schema(keys);
        push_segment(&mut place.instance_path, segment);
        place
    }

    fn keyword(&self, key: &str) -> String {
        let mut path = self.schema_path.clone();
        push_segment(&mut path, key);
        path
    }

    fn failure(&self, schema_path: String, reason: impl Into<String>) -> SchemaFailure {
        SchemaFailure {
            instance_path: self.instance_path.clone(),
            schema_path,
            reason: reason.into(),
        }
    }
}

struct Eval<'a> {
    version: Version,
    resolver: Resolver<'a>,
    bounds: EvalBounds,
    visits: u64,
    /// Nodes compared by JSON equality and not yet charged as a visit.
    nodes: u64,
    /// The `(schema, body)` pointer pairs being visited on the current path.
    on_path: HashSet<(String, String)>,
    /// This body's compiled `pattern`s.
    patterns: Patterns,
}

impl<'a> Eval<'a> {
    /// One `(schema, body)` visit: charged against the budget, nested one level, and Unknown
    /// when it repeats a pair already on the path.
    fn visit(
        &mut self,
        schema: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        self.visits += 1;
        if self.visits > self.bounds.visits {
            return Tri::unknown(BUDGET, &at.schema_path);
        }
        if at.depth >= self.bounds.depth {
            return Tri::unknown(DEEP, &at.schema_path);
        }
        let pair = (at.schema_path.clone(), at.instance_path.clone());
        if !self.on_path.insert(pair.clone()) {
            return Tri::unknown(CYCLE, &at.schema_path);
        }
        let result = match schema {
            Value::Bool(true) => Tri::Pass,
            Value::Bool(false) => {
                sink.push(at.failure(at.schema_path.clone(), "no value is allowed here"));
                Tri::Fail
            }
            Value::Object(map) => self.object(map, schema, body, at, sink),
            _ => Tri::unknown("the schema is not an object", &at.schema_path),
        };
        self.on_path.remove(&pair);
        result
    }

    /// Every keyword of one schema object, combined as a conjunction. In 3.0 a `$ref` replaces
    /// its siblings; in 3.1 and 3.2 they apply alongside its target.
    fn object(
        &mut self,
        map: &'a Map<String, Value>,
        schema: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let has_ref = map.get("$ref").is_some_and(Value::is_string);
        if has_ref && self.version == Version::V30 {
            return self.reference(schema, body, at, sink);
        }
        let mut results = Vec::with_capacity(map.len());
        for (key, value) in map {
            let result = match key.as_str() {
                "$ref" if has_ref => self.reference(schema, body, at, sink),
                "type" => self.types(map, value, body, at, sink),
                "nullable" if self.version == Version::V30 => Tri::Pass,
                "required" => self.required(map, value, body, at, sink),
                "properties" => self.properties(value, body, at, sink),
                "additionalProperties" => self.additional(map, value, body, at, sink),
                "prefixItems" => self.prefix_items(value, body, at, sink),
                "items" => self.items(map, value, body, at, sink),
                "enum" => self.enumeration(value, body, at, sink),
                "const" => match self.equal(value, body) {
                    Some(true) => Tri::Pass,
                    Some(false) => fail(sink, at, "const", "value is not the required constant"),
                    None => Tri::unknown(BUDGET, &at.keyword("const")),
                },
                "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                    self.bound(map, key, value, body, at, sink)
                }
                "multipleOf" => multiple_of(value, body, at, sink),
                "minLength" | "maxLength" => {
                    let size = body.as_str().map(|s| s.chars().count());
                    count(key, value, size, at, sink)
                }
                "minItems" | "maxItems" => {
                    count(key, value, body.as_array().map(Vec::len), at, sink)
                }
                "minProperties" | "maxProperties" => {
                    count(key, value, body.as_object().map(Map::len), at, sink)
                }
                "pattern" => self.pattern(value, body, at, sink),
                "uniqueItems" => self.unique_items(value, body, at, sink),
                "allOf" => self.all_of(value, body, at, sink),
                "anyOf" => self.any_of(value, body, at, sink),
                "oneOf" => self.one_of(value, body, at, sink),
                "not" => self.not(value, body, at, sink),
                k if ANNOTATIONS.contains(&k) || k.starts_with("x-") => Tri::Pass,
                k if NOT_CHECKED.contains(&k) => {
                    Tri::unknown(format!("`{k}` is not checked"), &at.keyword(k))
                }
                k => Tri::unknown(UNSUPPORTED, &at.keyword(k)),
            };
            results.push(result);
        }
        all(results)
    }

    /// `pattern`: a string body is searched for the expression anywhere; other values pass.
    fn pattern(
        &mut self,
        value: &Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(pattern) = value.as_str() else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("pattern"));
        };
        let Some(subject) = body.as_str() else {
            return Tri::Pass;
        };
        match self
            .patterns
            .test(pattern, subject, &self.bounds, &mut self.visits)
        {
            PatternOutcome::Match => Tri::Pass,
            PatternOutcome::NoMatch => {
                fail(sink, at, "pattern", "string does not match the pattern")
            }
            PatternOutcome::Skipped(reason) => Tri::unknown(reason, &at.keyword("pattern")),
        }
    }

    /// Follow this schema's own `$ref` one hop and visit the target at its own pointer.
    fn reference(
        &mut self,
        schema: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        if at.chain >= Resolver::MAX_CHAIN {
            return Tri::unknown("a `$ref` chain is too long to follow", &at.schema_path);
        }
        let hop = self.resolver.hop(schema, "");
        if let Some(cut) = hop.cut {
            return Tri::unknown(cut_reason(cut), &at.schema_path);
        }
        let (Cow::Borrowed(target), Some(pointer)) = (hop.value, hop.followed.first()) else {
            return Tri::unknown("a `$ref` points at nothing", &at.schema_path);
        };
        let next = Place {
            schema_path: pointer.trim_start_matches('#').to_owned(),
            instance_path: at.instance_path.clone(),
            depth: at.depth + 1,
            chain: at.chain + 1,
        };
        self.visit(target, body, &next, sink)
    }

    /// `type`: one name or a 3.1 list; an integer is any number without a fraction, and a 3.0
    /// `nullable: true` also admits null.
    fn types(
        &mut self,
        map: &Map<String, Value>,
        value: &Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let names: Vec<&str> = match value {
            Value::String(name) => vec![name.as_str()],
            Value::Array(list) => match list.iter().map(Value::as_str).collect() {
                Some(names) => names,
                None => return Tri::unknown(UNSUPPORTED, &at.keyword("type")),
            },
            _ => return Tri::unknown(UNSUPPORTED, &at.keyword("type")),
        };
        const KNOWN: &[&str] = &[
            "null", "boolean", "object", "array", "string", "integer", "number",
        ];
        if names.iter().any(|n| !KNOWN.contains(n)) {
            return Tri::unknown(UNSUPPORTED, &at.keyword("type"));
        }
        let found = kind_of(body);
        let nullable = self.version == Version::V30
            && map.get("nullable") == Some(&Value::Bool(true))
            && found == "null";
        let matches = names
            .iter()
            .any(|&n| n == found || (n == "number" && found == "integer"));
        if matches || nullable {
            return Tri::Pass;
        }
        let reason = format!("expected {}, found {found}", names.join(" or "));
        sink.push(at.failure(at.keyword("type"), reason));
        Tri::Fail
    }

    /// `required`: each missing name fails at its own entry, so no reason names a property.
    /// In 3.0 a property whose schema is `writeOnly: true` is not required in a response.
    fn required(
        &mut self,
        map: &'a Map<String, Value>,
        value: &Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(names) = value.as_array() else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("required"));
        };
        let Some(object) = body.as_object() else {
            return Tri::Pass;
        };
        let mut result = Tri::Pass;
        for (i, name) in names.iter().enumerate() {
            let Some(name) = name.as_str() else {
                return Tri::unknown(UNSUPPORTED, &at.keyword("required"));
            };
            if !object.contains_key(name) && !self.write_only(map, name) {
                let path = at.schema(&["required", &i.to_string()]).schema_path;
                sink.push(at.failure(path, "required property is missing"));
                result = Tri::Fail;
            }
        }
        result
    }

    fn properties(
        &mut self,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(properties) = value.as_object() else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("properties"));
        };
        let Some(object) = body.as_object() else {
            return Tri::Pass;
        };
        let mut results = Vec::new();
        for (name, schema) in properties {
            if let Some(member) = object.get(name) {
                let next = at.member(&["properties", name], name);
                results.push(self.visit(schema, member, &next, sink));
            }
        }
        all(results)
    }

    /// Whether 3.0 exempts the property `name` of `map` from `required` as write-only.
    fn write_only(&mut self, map: &'a Map<String, Value>, name: &str) -> bool {
        if self.version != Version::V30 {
            return false;
        }
        let Some(schema) = map.get("properties").and_then(|p| p.get(name)) else {
            return false;
        };
        let target = self.resolver.target(schema, "");
        target.value.get("writeOnly") == Some(&Value::Bool(true))
    }

    /// `additionalProperties`: a boolean or schema for members not named in this object's own
    /// `properties`; beside `patternProperties` it is not checked.
    fn additional(
        &mut self,
        map: &Map<String, Value>,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        if map.contains_key("patternProperties") {
            let reason = "`additionalProperties` is not checked beside `patternProperties`";
            return Tri::unknown(reason, &at.keyword("additionalProperties"));
        }
        if !value.is_object() && !value.is_boolean() {
            return Tri::unknown(UNSUPPORTED, &at.keyword("additionalProperties"));
        }
        let Some(object) = body.as_object() else {
            return Tri::Pass;
        };
        let named = map.get("properties").and_then(Value::as_object);
        let mut results = Vec::new();
        for (name, member) in object {
            if named.is_some_and(|n| n.contains_key(name)) {
                continue;
            }
            let next = at.member(&["additionalProperties"], name);
            let result = if *value == Value::Bool(false) {
                // Each rejected member costs a visit, so a huge body stops at the budget.
                self.visits += 1;
                if self.visits > self.bounds.visits {
                    results.push(Tri::unknown(BUDGET, &next.schema_path));
                    break;
                }
                let path = next.schema_path.clone();
                sink.push(next.failure(path, "property is not allowed here"));
                Tri::Fail
            } else {
                self.visit(value, member, &next, sink)
            };
            results.push(result);
        }
        all(results)
    }

    /// `prefixItems`: one schema per leading element.
    fn prefix_items(
        &mut self,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(schemas) = value.as_array() else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("prefixItems"));
        };
        let Some(elements) = body.as_array() else {
            return Tri::Pass;
        };
        let mut results = Vec::with_capacity(schemas.len());
        for (i, (schema, element)) in schemas.iter().zip(elements).enumerate() {
            let i = i.to_string();
            let next = at.member(&["prefixItems", &i], &i);
            results.push(self.visit(schema, element, &next, sink));
        }
        all(results)
    }

    /// `items` as one schema for every element after any `prefixItems`; the array form is not
    /// checked.
    fn items(
        &mut self,
        map: &Map<String, Value>,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        if value.is_array() {
            return Tri::unknown("`items` in array form is not checked", &at.keyword("items"));
        }
        if !value.is_object() && !value.is_boolean() {
            return Tri::unknown(UNSUPPORTED, &at.keyword("items"));
        }
        let Some(elements) = body.as_array() else {
            return Tri::Pass;
        };
        let skip = map
            .get("prefixItems")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let mut results = Vec::with_capacity(elements.len());
        for (i, element) in elements.iter().enumerate().skip(skip) {
            let next = at.member(&["items"], &i.to_string());
            results.push(self.visit(value, element, &next, sink));
        }
        all(results)
    }

    /// One numeric bound. 3.0 writes exclusivity as a boolean beside `minimum`/`maximum`, 3.1
    /// and 3.2 as a number of its own; the other form is Unknown.
    fn bound(
        &mut self,
        map: &Map<String, Value>,
        key: &str,
        value: &Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let v30 = self.version == Version::V30;
        let exclusive_key = key.starts_with("exclusive");
        if exclusive_key && value.is_boolean() != v30 {
            let reason = format!("`{key}` is written in a form this version does not use");
            return Tri::unknown(reason, &at.keyword(key));
        }
        if exclusive_key && v30 {
            // The boolean only modifies its sibling, which carries the check.
            return Tri::Pass;
        }
        let Value::Number(limit) = value else {
            return Tri::unknown(UNSUPPORTED, &at.keyword(key));
        };
        let Value::Number(n) = body else {
            return Tri::Pass;
        };
        let lower = matches!(key, "minimum" | "exclusiveMinimum");
        let exclusive = exclusive_key
            || (v30 && {
                let flag = if lower {
                    "exclusiveMinimum"
                } else {
                    "exclusiveMaximum"
                };
                map.get(flag) == Some(&Value::Bool(true))
            });
        let ok = match (number_cmp(n, limit), lower, exclusive) {
            (None, ..) => return Tri::unknown(UNSUPPORTED, &at.keyword(key)),
            (Some(o), true, false) => o.is_ge(),
            (Some(o), true, true) => o.is_gt(),
            (Some(o), false, false) => o.is_le(),
            (Some(o), false, true) => o.is_lt(),
        };
        if ok {
            return Tri::Pass;
        }
        let reason = if lower {
            "number is below the minimum"
        } else {
            "number is above the maximum"
        };
        fail(sink, at, key, reason)
    }

    /// `uniqueItems`: every pair compared as JSON, each comparison charged as one visit plus its
    /// nodes, and one failure for the whole array.
    fn unique_items(
        &mut self,
        value: &Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Value::Bool(unique) = value else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("uniqueItems"));
        };
        let Some(elements) = body.as_array().filter(|_| *unique) else {
            return Tri::Pass;
        };
        for (i, a) in elements.iter().enumerate() {
            for b in &elements[i + 1..] {
                self.visits += 1;
                match self.equal(a, b) {
                    None => return Tri::unknown(BUDGET, &at.keyword("uniqueItems")),
                    Some(true) => {
                        return fail(sink, at, "uniqueItems", "array items are not unique");
                    }
                    Some(false) => {}
                }
            }
        }
        Tri::Pass
    }

    /// `enum`: the allowed values compared in turn, each charged by its nodes.
    fn enumeration(
        &mut self,
        value: &Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(allowed) = value.as_array() else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("enum"));
        };
        for v in allowed {
            match self.equal(v, body) {
                None => return Tri::unknown(BUDGET, &at.keyword("enum")),
                Some(true) => return Tri::Pass,
                Some(false) => {}
            }
        }
        fail(sink, at, "enum", "value is not one of the allowed values")
    }

    /// JSON equality charged at one visit per `NODES_PER_VISIT` nodes compared, about what a
    /// visit costs; `None` once the budget is spent.
    fn equal(&mut self, a: &Value, b: &Value) -> Option<bool> {
        let mut nodes = 0;
        let same = json_equal(a, b, &mut nodes);
        self.nodes += nodes;
        self.visits += self.nodes / NODES_PER_VISIT;
        self.nodes %= NODES_PER_VISIT;
        (self.visits <= self.bounds.visits).then_some(same)
    }

    fn all_of(
        &mut self,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(branches) = value.as_array() else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("allOf"));
        };
        let mut results = Vec::with_capacity(branches.len());
        for (i, branch) in branches.iter().enumerate() {
            let next = at.schema(&["allOf", &i.to_string()]);
            results.push(self.visit(branch, body, &next, sink));
        }
        all(results)
    }

    /// Branch results of `anyOf` or `oneOf`, with the branches' own failures thrown away;
    /// `None` when the keyword is not a list.
    fn branches(
        &mut self,
        key: &str,
        value: &'a Value,
        body: &Value,
        at: &Place,
    ) -> Option<Vec<Tri>> {
        let branches = value.as_array()?;
        let mut results = Vec::with_capacity(branches.len());
        for (i, branch) in branches.iter().enumerate() {
            let next = at.schema(&[key, &i.to_string()]);
            results.push(self.visit(branch, body, &next, &mut Vec::new()));
        }
        Some(results)
    }

    /// `anyOf`: Pass if any branch passes, else the first Unknown, else one failure here.
    fn any_of(
        &mut self,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(results) = self.branches("anyOf", value, body, at) else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("anyOf"));
        };
        if results.contains(&Tri::Pass) {
            return Tri::Pass;
        }
        if let Some(unknown) = results.iter().find(|r| matches!(r, Tri::Unknown { .. })) {
            return unknown.clone();
        }
        let reason = format!("matched none of the {} schemas", results.len());
        sink.push(at.failure(at.keyword("anyOf"), reason));
        Tri::Fail
    }

    /// `oneOf`: two passes fail even beside unknowns; one pass with no unknown passes; no pass
    /// and no unknown fails; anything else is the first Unknown.
    fn one_of(
        &mut self,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let Some(results) = self.branches("oneOf", value, body, at) else {
            return Tri::unknown(UNSUPPORTED, &at.keyword("oneOf"));
        };
        let n = results.len();
        let passed = results.iter().filter(|r| **r == Tri::Pass).count();
        let unknown = results
            .into_iter()
            .find(|r| matches!(r, Tri::Unknown { .. }));
        let reason = match (passed, unknown) {
            (2.., _) => format!("matched {passed} of the {n} schemas, expected exactly one"),
            (1, None) => return Tri::Pass,
            (0, None) => format!("matched none of the {n} schemas"),
            (_, Some(unknown)) => return unknown,
        };
        sink.push(at.failure(at.keyword("oneOf"), reason));
        Tri::Fail
    }

    /// `not`: Pass and Fail swap, Unknown stays.
    fn not(
        &mut self,
        value: &'a Value,
        body: &Value,
        at: &Place,
        sink: &mut Vec<SchemaFailure>,
    ) -> Tri {
        let next = at.schema(&["not"]);
        match self.visit(value, body, &next, &mut Vec::new()) {
            Tri::Pass => {
                sink.push(at.failure(at.keyword("not"), "matched a schema it must not match"));
                Tri::Fail
            }
            Tri::Fail => Tri::Pass,
            unknown => unknown,
        }
    }
}

/// Why a `$ref` that was cut could not be checked, in plain words.
pub(crate) fn cut_reason(cut: Cut) -> &'static str {
    match cut {
        Cut::External => "an external `$ref` is not followed",
        Cut::Anchor => "an anchor `$ref` is not followed",
        Cut::Missing => "a `$ref` points at nothing",
        Cut::Cycle => CYCLE,
        Cut::TooLong => "a `$ref` chain is too long to follow",
    }
}

/// The JSON type name of `value`, where a number without a fraction is an `integer`.
fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Object(_) => "object",
        Value::Array(_) => "array",
        Value::String(_) => "string",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(n) if n.as_f64().is_some_and(|f| f.fract() == 0.0) => "integer",
        Value::Number(_) => "number",
    }
}

/// Record one failure at the keyword `key` of this place.
fn fail(sink: &mut Vec<SchemaFailure>, at: &Place, key: &str, reason: &str) -> Tri {
    sink.push(at.failure(at.keyword(key), reason));
    Tri::Fail
}

/// A `min*`/`max*` keyword over `size`, the string length, array length or member count of
/// the body, or `None` when the body is not of that kind.
fn count(
    key: &str,
    value: &Value,
    size: Option<usize>,
    at: &Place,
    sink: &mut Vec<SchemaFailure>,
) -> Tri {
    let Some(limit) = value.as_u64() else {
        return Tri::unknown(UNSUPPORTED, &at.keyword(key));
    };
    let Some(size) = size else {
        return Tri::Pass;
    };
    let size = size as u64;
    let lower = key.starts_with("min");
    if (lower && size >= limit) || (!lower && size <= limit) {
        return Tri::Pass;
    }
    let reason = match (key, lower) {
        ("minLength", _) => "string is shorter than allowed",
        ("maxLength", _) => "string is longer than allowed",
        ("minItems", _) => "array has fewer items than allowed",
        ("maxItems", _) => "array has more items than allowed",
        (_, true) => "object has fewer properties than allowed",
        (_, false) => "object has more properties than allowed",
    };
    fail(sink, at, key, reason)
}

/// `multipleOf`: an exact remainder for two integers, else a quotient within 1e-9 of whole.
fn multiple_of(value: &Value, body: &Value, at: &Place, sink: &mut Vec<SchemaFailure>) -> Tri {
    let step = match value {
        Value::Number(step) if step.as_f64().is_some_and(|f| f > 0.0) => step,
        _ => return Tri::unknown(UNSUPPORTED, &at.keyword("multipleOf")),
    };
    let Value::Number(n) = body else {
        return Tri::Pass;
    };
    let whole = match (exact(n), exact(step)) {
        (Some(x), Some(m)) => x % m == 0,
        _ => match (n.as_f64(), step.as_f64()) {
            (Some(x), Some(m)) => {
                let q = x / m;
                if !q.is_finite() {
                    return Tri::unknown(UNSUPPORTED, &at.keyword("multipleOf"));
                }
                (q - q.round()).abs() < 1e-9
            }
            _ => return Tri::unknown(UNSUPPORTED, &at.keyword("multipleOf")),
        },
    };
    if whole {
        return Tri::Pass;
    }
    fail(
        sink,
        at,
        "multipleOf",
        "number is not a multiple of the required step",
    )
}

/// A number written as an integer, widened so every `i64` and `u64` fits.
fn exact(n: &serde_json::Number) -> Option<i128> {
    n.as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
}

/// Exact for two integers, by `f64` otherwise.
fn number_cmp(a: &serde_json::Number, b: &serde_json::Number) -> Option<std::cmp::Ordering> {
    match (exact(a), exact(b)) {
        (Some(x), Some(y)) => Some(x.cmp(&y)),
        _ => a.as_f64()?.partial_cmp(&b.as_f64()?),
    }
}

/// JSON equality: numbers by value, so `1` equals `1.0`, and objects regardless of key order.
/// `nodes` counts the value pairs compared, a string pair also one per 64 bytes compared.
fn json_equal(a: &Value, b: &Value, nodes: &mut u64) -> bool {
    *nodes += 1;
    match (a, b) {
        (Value::String(x), Value::String(y)) => {
            *nodes += (x.len().min(y.len()) / 64) as u64;
            x == y
        }
        (Value::Number(x), Value::Number(y)) => number_cmp(x, y).is_some_and(|o| o.is_eq()),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| json_equal(a, b, nodes))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_equal(v, w, nodes)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{ContractVerdict, SchemaFailure};
    use crate::import::openapi::version::Version;
    use serde_json::{Value, json};

    const ROOMY: EvalBounds = EvalBounds {
        visits: 1_000_000,
        depth: 400,
        ..EvalBounds::DEFAULT
    };

    /// Validate `body` against `components.schemas[name]` of a document holding `schemas`.
    fn run_with(
        version: Version,
        schemas: Value,
        name: &str,
        body: Value,
        bounds: EvalBounds,
    ) -> BodyResult {
        let root = json!({"components": {"schemas": schemas}});
        let schema = &root["components"]["schemas"][name];
        validate(
            &root,
            version,
            schema,
            &format!("/components/schemas/{name}"),
            &body,
            bounds,
        )
    }

    fn run(version: Version, schemas: Value, name: &str, body: Value) -> BodyResult {
        run_with(version, schemas, name, body, ROOMY)
    }

    /// The verdict for `body` against the one 3.1 schema `S`.
    fn verdict(schema: Value, body: Value) -> ContractVerdict {
        run(Version::V31, json!({"S": schema}), "S", body).verdict()
    }

    fn failure(instance: &str, schema: &str, reason: &str) -> SchemaFailure {
        SchemaFailure {
            instance_path: instance.into(),
            schema_path: schema.into(),
            reason: reason.into(),
        }
    }

    fn skipped_reason(v: &ContractVerdict) -> Option<&str> {
        match v {
            ContractVerdict::Skipped { reason, .. } => Some(reason),
            _ => None,
        }
    }

    fn word(v: &ContractVerdict) -> &'static str {
        match v {
            ContractVerdict::Pass => "pass",
            ContractVerdict::Fail => "fail",
            ContractVerdict::Skipped { .. } => "unknown",
        }
    }

    #[test]
    fn types_name_what_was_expected_and_found() {
        assert_eq!(
            verdict(json!({"type": "integer"}), json!(2.0)),
            ContractVerdict::Pass
        );
        assert_eq!(
            verdict(json!({"type": "number"}), json!(2)),
            ContractVerdict::Pass
        );
        let r = run(
            Version::V31,
            json!({"S": {"type": "integer"}}),
            "S",
            json!(2.5),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/type",
                "expected integer, found number"
            )]
        );
        let r = run(
            Version::V31,
            json!({"S": {"type": ["string", "null"]}}),
            "S",
            json!(1),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/type",
                "expected string or null, found integer"
            )]
        );
        assert_eq!(
            verdict(json!({"type": ["string", "null"]}), json!(null)),
            ContractVerdict::Pass
        );
    }

    #[test]
    fn nullable_is_read_in_3_0_only() {
        let nullable = json!({"S": {"type": "string", "nullable": true}});
        assert_eq!(
            run(Version::V30, nullable.clone(), "S", json!(null)).verdict(),
            ContractVerdict::Pass
        );
        let r = run(
            Version::V30,
            json!({"S": {"type": "string"}}),
            "S",
            json!(null),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/type",
                "expected string, found null"
            )]
        );
        let in_31 = run(Version::V31, nullable, "S", json!("x")).verdict();
        assert_eq!(
            skipped_reason(&in_31),
            Some("a keyword this check does not support")
        );
    }

    #[test]
    fn a_failure_names_the_body_place_and_the_keyword_after_the_ref() {
        let schemas = json!({
            "Page": {"type": "object", "properties": {"items": {"type": "array", "items": {"$ref": "#/components/schemas/Item"}}}},
            "Item": {"type": "object", "required": ["id"], "properties": {"id": {"type": "integer"}}}
        });
        let body = json!({"items": [{"id": 1}, {"id": 2}, {"id": "x"}]});
        let r = run(Version::V30, schemas, "Page", body);
        assert_eq!(
            r.failures,
            [failure(
                "/items/2/id",
                "/components/schemas/Item/properties/id/type",
                "expected integer, found string"
            )]
        );
        assert_eq!(r.verdict(), ContractVerdict::Fail);
    }

    #[test]
    fn a_missing_required_property_points_at_its_entry_not_its_name() {
        let schemas = json!({"S": {"type": "object", "required": ["id", "name"]}});
        let r = run(Version::V30, schemas, "S", json!({"wrap": {}, "id": 1}));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/required/1",
                "required property is missing"
            )]
        );
    }

    #[test]
    fn body_keys_are_escaped_in_instance_pointers() {
        let schemas = json!({"S": {"properties": {"a/b~c": {"type": "string"}}}});
        let r = run(Version::V31, schemas, "S", json!({"a/b~c": 1}));
        assert_eq!(
            r.failures,
            [failure(
                "/a~1b~0c",
                "/components/schemas/S/properties/a~1b~0c/type",
                "expected string, found integer"
            )]
        );
    }

    #[test]
    fn ref_siblings_are_ignored_in_3_0_and_required_in_3_1() {
        let schemas = json!({
            "Pet": {"type": "object", "required": ["id"]},
            "Wrapped": {"$ref": "#/components/schemas/Pet", "required": ["name"]}
        });
        assert_eq!(
            run(Version::V30, schemas.clone(), "Wrapped", json!({"id": 1})).verdict(),
            ContractVerdict::Pass
        );
        let r = run(Version::V31, schemas.clone(), "Wrapped", json!({"id": 1}));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/Wrapped/required/0",
                "required property is missing"
            )]
        );
        let r = run(
            Version::V31,
            schemas.clone(),
            "Wrapped",
            json!({"name": "a"}),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/Pet/required/0",
                "required property is missing"
            )]
        );
        let r = run(Version::V32, schemas, "Wrapped", json!({"id": 1}));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/Wrapped/required/0",
                "required property is missing"
            )],
            "3.2 follows 3.1"
        );
    }

    #[test]
    fn siblings_on_a_middle_hop_of_a_3_1_chain_still_apply() {
        let schemas = json!({
            "S": {"$ref": "#/components/schemas/A"},
            "A": {"$ref": "#/components/schemas/B", "required": ["x"]},
            "B": {"type": "object"}
        });
        let r = run(Version::V31, schemas, "S", json!({}));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/A/required/0",
                "required property is missing"
            )]
        );
    }

    #[test]
    fn a_recursive_tree_validates_a_finite_body() {
        let schemas = json!({"Tree": {"type": "object", "properties": {
            "value": {"type": "integer"},
            "children": {"type": "array", "items": {"$ref": "#/components/schemas/Tree"}}
        }}});
        let good = json!({"value": 1, "children": [{"value": 2, "children": [{"value": 3, "children": []}]}]});
        assert_eq!(
            run(Version::V30, schemas.clone(), "Tree", good).verdict(),
            ContractVerdict::Pass
        );
        let bad = json!({"value": 1, "children": [{"value": 2, "children": [{"value": "x"}]}]});
        let r = run(Version::V30, schemas, "Tree", bad);
        assert_eq!(
            r.failures,
            [failure(
                "/children/0/children/0/value",
                "/components/schemas/Tree/properties/value/type",
                "expected integer, found string"
            )]
        );
    }

    #[test]
    fn an_all_of_self_loop_is_skipped_never_passed() {
        let schemas = json!({"Loop": {"allOf": [{"$ref": "#/components/schemas/Loop"}]}});
        let r = run(Version::V31, schemas, "Loop", json!({}));
        assert!(r.failures.is_empty());
        assert_eq!(
            r.verdict(),
            ContractVerdict::Skipped {
                reason: "the schema refers back to itself at the same place in the body".into(),
                schema_path: Some("/components/schemas/Loop".into()),
            }
        );
    }

    #[test]
    fn an_unchecked_keyword_is_skipped_but_never_hides_a_failure() {
        let v = verdict(
            json!({"type": "string", "if": {"type": "string"}}),
            json!("a"),
        );
        assert_eq!(
            v,
            ContractVerdict::Skipped {
                reason: "`if` is not checked".into(),
                schema_path: Some("/components/schemas/S/if".into()),
            }
        );
        let v = verdict(json!({"patternProperties": {"^a": {}}}), json!({"a": 1}));
        assert_eq!(
            skipped_reason(&v),
            Some("`patternProperties` is not checked")
        );
        let v = verdict(json!({"type": "string", "made-up": 1}), json!("a"));
        assert_eq!(
            skipped_reason(&v),
            Some("a keyword this check does not support")
        );
        assert_eq!(
            verdict(json!({"type": "integer", "if": {}}), json!("a")),
            ContractVerdict::Fail
        );
        assert_eq!(
            verdict(json!({"type": "integer", "pattern": "(?=x)"}), json!("a")),
            ContractVerdict::Fail,
            "a skipped pattern never hides a failure"
        );
    }

    #[test]
    fn annotations_are_never_a_reason_to_skip() {
        let schema = json!({"type": "string", "format": "email", "description": "d", "title": "t",
            "example": "e", "examples": ["e"], "readOnly": true, "deprecated": false, "x-note": 1,
            "$comment": "c", "default": "z", "externalDocs": {"url": "https://example.test"}});
        assert_eq!(verdict(schema, json!("zz")), ContractVerdict::Pass);
    }

    #[test]
    fn boolean_schemas_pass_or_fail_outright() {
        let r = run(
            Version::V31,
            json!({"S": {"properties": {"a": false, "b": true}}}),
            "S",
            json!({"a": 1, "b": 2}),
        );
        assert_eq!(
            r.failures,
            [failure(
                "/a",
                "/components/schemas/S/properties/a",
                "no value is allowed here"
            )]
        );
    }

    #[test]
    fn each_combinator_follows_the_three_valued_table() {
        let p = json!({"type": "string"});
        let f = json!({"type": "integer"});
        let u = json!({"pattern": "(?=x)"});
        let cases = [
            (json!({"allOf": [p, p]}), "pass"),
            (json!({"allOf": [p, f]}), "fail"),
            (json!({"allOf": [p, u]}), "unknown"),
            (json!({"allOf": [f, u]}), "fail"),
            (json!({"anyOf": [f, p]}), "pass"),
            (json!({"anyOf": [u, p]}), "pass"),
            (json!({"anyOf": [f, u]}), "unknown"),
            (json!({"anyOf": [f, f]}), "fail"),
            (json!({"oneOf": [p, f]}), "pass"),
            (json!({"oneOf": [p, p]}), "fail"),
            (json!({"oneOf": [f, f]}), "fail"),
            (json!({"oneOf": [p, u]}), "unknown"),
            (json!({"oneOf": [f, u]}), "unknown"),
            (json!({"oneOf": [p, p, u]}), "fail"),
            (json!({"not": p}), "fail"),
            (json!({"not": f}), "pass"),
            (json!({"not": u}), "unknown"),
        ];
        for (schema, want) in cases {
            assert_eq!(word(&verdict(schema.clone(), json!("s"))), want, "{schema}");
        }
    }

    #[test]
    fn a_failed_branch_combinator_reports_once_at_its_own_place() {
        let s = |schema: Value| run(Version::V31, json!({"S": schema}), "S", json!("s")).failures;
        let f = json!({"type": "integer"});
        let p = json!({"type": "string"});
        assert_eq!(
            s(json!({"anyOf": [f, f]})),
            [failure(
                "",
                "/components/schemas/S/anyOf",
                "matched none of the 2 schemas"
            )]
        );
        assert_eq!(
            s(json!({"oneOf": [f, f, f]})),
            [failure(
                "",
                "/components/schemas/S/oneOf",
                "matched none of the 3 schemas"
            )]
        );
        assert_eq!(
            s(json!({"oneOf": [p, p]})),
            [failure(
                "",
                "/components/schemas/S/oneOf",
                "matched 2 of the 2 schemas, expected exactly one"
            )]
        );
        assert_eq!(
            s(json!({"not": p})),
            [failure(
                "",
                "/components/schemas/S/not",
                "matched a schema it must not match"
            )]
        );
    }

    #[test]
    fn refs_that_cannot_be_followed_are_skipped_at_the_ref() {
        let cases = [
            ("other.yaml#/X", "an external `$ref` is not followed"),
            ("#node", "an anchor `$ref` is not followed"),
            ("#/components/schemas/Nope", "a `$ref` points at nothing"),
        ];
        for (target, reason) in cases {
            let v = verdict(json!({"$ref": target}), json!({}));
            assert_eq!(
                v,
                ContractVerdict::Skipped {
                    reason: reason.into(),
                    schema_path: Some("/components/schemas/S".into())
                },
                "{target}"
            );
        }
    }

    #[test]
    fn past_the_budget_the_rest_is_skipped_but_earlier_failures_stand() {
        let schemas = json!({"S": {"type": "array", "items": {"type": "string"}}});
        let strings = Value::Array((0..100).map(|i| json!(format!("s{i}"))).collect());
        let tight = EvalBounds {
            visits: 10,
            depth: 400,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(Version::V31, schemas.clone(), "S", strings, tight);
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body is too large to check in full")
        );
        let mut mixed: Vec<Value> = vec![json!(1)];
        mixed.extend((0..100).map(|i| json!(format!("s{i}"))));
        let r = run_with(Version::V31, schemas, "S", Value::Array(mixed), tight);
        assert_eq!(r.verdict(), ContractVerdict::Fail);
        assert_eq!(
            r.failures,
            [failure(
                "/0",
                "/components/schemas/S/items/type",
                "expected string, found integer"
            )]
        );
    }

    #[test]
    fn past_the_depth_cap_the_rest_is_skipped() {
        let schemas =
            json!({"Nest": {"type": "array", "items": {"$ref": "#/components/schemas/Nest"}}});
        let body: Value =
            serde_json::from_str(&format!("{}{}", "[".repeat(10), "]".repeat(10))).unwrap();
        let shallow = EvalBounds {
            visits: 1_000_000,
            depth: 5,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(Version::V31, schemas, "Nest", body, shallow);
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body or schema nests too deeply to check")
        );
    }

    #[test]
    fn a_ref_chain_past_the_cap_is_skipped() {
        let mut schemas = Map::new();
        for i in 1..=Resolver::MAX_CHAIN + 1 {
            let next = format!("#/components/schemas/s{}", i + 1);
            schemas.insert(format!("s{i}"), json!({"$ref": next}));
        }
        schemas.insert(
            format!("s{}", Resolver::MAX_CHAIN + 2),
            json!({"type": "string"}),
        );
        for version in [Version::V30, Version::V31] {
            let r = run(version, Value::Object(schemas.clone()), "s1", json!(1));
            assert!(r.failures.is_empty(), "{r:?}");
            assert_eq!(
                r.verdict(),
                ContractVerdict::Skipped {
                    reason: "a `$ref` chain is too long to follow".into(),
                    schema_path: Some(format!("/components/schemas/s{}", Resolver::MAX_CHAIN + 1)),
                }
            );
        }
    }

    #[test]
    fn a_3_0_ref_cycle_ends_skipped() {
        let schemas = json!({
            "A": {"$ref": "#/components/schemas/B"},
            "B": {"$ref": "#/components/schemas/A"}
        });
        let r = run(Version::V30, schemas, "A", json!({}));
        assert!(r.failures.is_empty(), "{r:?}");
        assert_eq!(
            r.verdict(),
            ContractVerdict::Skipped {
                reason: "the schema refers back to itself at the same place in the body".into(),
                schema_path: Some("/components/schemas/A".into()),
            }
        );
    }

    #[test]
    fn malformed_keyword_values_are_skipped_as_unsupported() {
        let cases = [
            (json!({"type": "integr"}), json!(1), "type"),
            (json!({"type": ["string", 1]}), json!("a"), "type"),
            (json!({"required": "a"}), json!({}), "required"),
            (json!({"required": ["a", 1]}), json!({"a": 1}), "required"),
            (json!({"items": 5}), json!([1]), "items"),
            (json!({"allOf": {"type": "string"}}), json!("a"), "allOf"),
            (json!({"anyOf": 1}), json!("a"), "anyOf"),
            (json!({"oneOf": "x"}), json!("a"), "oneOf"),
        ];
        for (schema, body, keyword) in cases {
            assert_eq!(
                verdict(schema.clone(), body),
                ContractVerdict::Skipped {
                    reason: "a keyword this check does not support".into(),
                    schema_path: Some(format!("/components/schemas/S/{keyword}")),
                },
                "{schema}"
            );
        }
    }

    #[test]
    fn enum_and_const_compare_as_json() {
        assert_eq!(
            verdict(json!({"enum": [1, "a"]}), json!(1.0)),
            ContractVerdict::Pass
        );
        assert_eq!(
            verdict(
                json!({"const": {"a": [1], "b": 2}}),
                json!({"b": 2, "a": [1.0]})
            ),
            ContractVerdict::Pass
        );
        let r = run(
            Version::V31,
            json!({"S": {"enum": ["a", "b"]}}),
            "S",
            json!("c"),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/enum",
                "value is not one of the allowed values"
            )]
        );
        let r = run(Version::V31, json!({"S": {"const": 3}}), "S", json!(4));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/const",
                "value is not the required constant"
            )]
        );
    }

    #[test]
    fn additional_properties_judge_names_outside_properties() {
        let closed = json!({"S": {"properties": {"a": {}}, "additionalProperties": false}});
        let r = run(Version::V31, closed, "S", json!({"a": 1, "b": 2}));
        assert_eq!(
            r.failures,
            [failure(
                "/b",
                "/components/schemas/S/additionalProperties",
                "property is not allowed here"
            )]
        );
        let typed = json!({"S": {"additionalProperties": {"type": "integer"}}});
        let r = run(Version::V31, typed, "S", json!({"x": "s"}));
        assert_eq!(
            r.failures,
            [failure(
                "/x",
                "/components/schemas/S/additionalProperties/type",
                "expected integer, found string"
            )]
        );
        let beside = verdict(
            json!({"patternProperties": {"^a": {}}, "additionalProperties": false}),
            json!({"b": 1}),
        );
        assert!(skipped_reason(&beside).is_some(), "{beside:?}");
    }

    #[test]
    fn additional_properties_beside_all_of_rejects_other_branches_names() {
        let schemas = json!({"S": {"allOf": [{"properties": {"a": {}}}], "properties": {"b": {}}, "additionalProperties": false}});
        let r = run(Version::V31, schemas, "S", json!({"a": 1, "b": 2}));
        assert_eq!(
            r.failures,
            [failure(
                "/a",
                "/components/schemas/S/additionalProperties",
                "property is not allowed here"
            )]
        );
    }

    #[test]
    fn prefix_items_then_items_and_the_array_form_is_skipped() {
        let tuple = json!({"S": {"prefixItems": [{"type": "integer"}, {"type": "string"}], "items": {"type": "boolean"}}});
        assert_eq!(
            run(Version::V31, tuple.clone(), "S", json!([1, "a", true])).verdict(),
            ContractVerdict::Pass
        );
        let r = run(Version::V31, tuple.clone(), "S", json!([1, "a", 3]));
        assert_eq!(
            r.failures,
            [failure(
                "/2",
                "/components/schemas/S/items/type",
                "expected boolean, found integer"
            )]
        );
        let r = run(Version::V31, tuple, "S", json!(["a"]));
        assert_eq!(
            r.failures,
            [failure(
                "/0",
                "/components/schemas/S/prefixItems/0/type",
                "expected integer, found string"
            )]
        );
        let v = verdict(json!({"items": [{"type": "integer"}]}), json!([1]));
        assert_eq!(
            skipped_reason(&v),
            Some("`items` in array form is not checked")
        );
    }

    #[test]
    fn bounds_follow_each_versions_exclusive_form() {
        let r = run(Version::V30, json!({"S": {"minimum": 3}}), "S", json!(2));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/minimum",
                "number is below the minimum"
            )]
        );
        assert_eq!(
            run(Version::V30, json!({"S": {"minimum": 3}}), "S", json!(3)).verdict(),
            ContractVerdict::Pass
        );
        let ex30 = json!({"S": {"minimum": 3, "exclusiveMinimum": true, "maximum": 9, "exclusiveMaximum": true}});
        assert_eq!(
            run(Version::V30, ex30.clone(), "S", json!(3)).verdict(),
            ContractVerdict::Fail
        );
        assert_eq!(
            run(Version::V30, ex30.clone(), "S", json!(9)).verdict(),
            ContractVerdict::Fail
        );
        assert_eq!(
            run(Version::V30, ex30, "S", json!(4)).verdict(),
            ContractVerdict::Pass
        );
        let ex31 = json!({"S": {"exclusiveMinimum": 3, "exclusiveMaximum": 9}});
        let r = run(Version::V31, ex31.clone(), "S", json!(3));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/exclusiveMinimum",
                "number is below the minimum"
            )]
        );
        let r = run(Version::V31, ex31, "S", json!(9));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/exclusiveMaximum",
                "number is above the maximum"
            )]
        );
        let wrong = run(
            Version::V31,
            json!({"S": {"minimum": 1, "exclusiveMinimum": true}}),
            "S",
            json!(5),
        )
        .verdict();
        assert_eq!(
            skipped_reason(&wrong),
            Some("`exclusiveMinimum` is written in a form this version does not use")
        );
        assert_eq!(
            verdict(json!({"minimum": 3}), json!("a string")),
            ContractVerdict::Pass
        );
    }

    #[test]
    fn multiple_of_handles_integers_and_decimals() {
        assert_eq!(
            verdict(json!({"multipleOf": 3}), json!(9)),
            ContractVerdict::Pass
        );
        assert_eq!(
            verdict(json!({"multipleOf": 3}), json!(10)),
            ContractVerdict::Fail
        );
        assert_eq!(
            verdict(json!({"multipleOf": 0.1}), json!(0.3)),
            ContractVerdict::Pass
        );
        let r = run(
            Version::V31,
            json!({"S": {"multipleOf": 0.1}}),
            "S",
            json!(0.35),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/multipleOf",
                "number is not a multiple of the required step"
            )]
        );
    }

    #[test]
    fn lengths_count_code_points_and_counts_bound_arrays_and_objects() {
        assert_eq!(
            verdict(json!({"maxLength": 2}), json!("é漢")),
            ContractVerdict::Pass
        );
        let r = run(
            Version::V31,
            json!({"S": {"maxLength": 2}}),
            "S",
            json!("abc"),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/maxLength",
                "string is longer than allowed"
            )]
        );
        let r = run(
            Version::V31,
            json!({"S": {"minLength": 2}}),
            "S",
            json!("a"),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/minLength",
                "string is shorter than allowed"
            )]
        );
        let r = run(
            Version::V31,
            json!({"S": {"minItems": 2, "maxItems": 3}}),
            "S",
            json!([1]),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/minItems",
                "array has fewer items than allowed"
            )]
        );
        let r = run(
            Version::V31,
            json!({"S": {"maxItems": 1}}),
            "S",
            json!([1, 2]),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/maxItems",
                "array has more items than allowed"
            )]
        );
        let r = run(
            Version::V31,
            json!({"S": {"minProperties": 1}}),
            "S",
            json!({}),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/minProperties",
                "object has fewer properties than allowed"
            )]
        );
        let r = run(
            Version::V31,
            json!({"S": {"maxProperties": 1}}),
            "S",
            json!({"a": 1, "b": 2}),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/maxProperties",
                "object has more properties than allowed"
            )]
        );
    }

    #[test]
    fn unique_items_uses_json_equality_and_is_charged_per_comparison() {
        assert_eq!(
            verdict(json!({"uniqueItems": true}), json!([1, 2])),
            ContractVerdict::Pass
        );
        let r = run(
            Version::V31,
            json!({"S": {"uniqueItems": true}}),
            "S",
            json!([1, 1.0, 1]),
        );
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/uniqueItems",
                "array items are not unique"
            )]
        );
        assert_eq!(
            verdict(
                json!({"uniqueItems": true}),
                json!([{"a": 1, "b": 2}, {"b": 2, "a": 1}])
            ),
            ContractVerdict::Fail
        );
        let distinct = Value::Array((0..20).map(Value::from).collect());
        let tight = EvalBounds {
            visits: 50,
            depth: 400,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(
            Version::V31,
            json!({"S": {"uniqueItems": true}}),
            "S",
            distinct,
            tight,
        );
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body is too large to check in full")
        );
    }

    #[test]
    fn a_write_only_property_is_not_required_in_a_3_0_response() {
        let schemas = json!({
            "S": {"type": "object", "required": ["id", "secret", "token"], "properties": {
                "id": {"type": "integer"},
                "secret": {"type": "string", "writeOnly": true},
                "token": {"$ref": "#/components/schemas/Token"}
            }},
            "Token": {"type": "string", "writeOnly": true}
        });
        assert_eq!(
            run(Version::V30, schemas.clone(), "S", json!({"id": 1})).verdict(),
            ContractVerdict::Pass
        );
        let r = run(Version::V31, schemas, "S", json!({"id": 1}));
        assert_eq!(r.failures.len(), 2, "{r:?}");
    }

    #[test]
    fn reasons_never_quote_the_body_or_the_description() {
        let schemas = json!({"S": {"type": "object", "required": ["DESCKEY1"], "properties": {
            "DESCKEY2": {"enum": ["DESCVAL1"]},
            "DESCKEY3": {"const": "DESCVAL2"},
            "DESCKEY4": {"type": "string", "maxLength": 1},
            "DESCKEY5": {"type": "integer", "minimum": 7777},
            "DESCKEY6": {"type": "array", "uniqueItems": true},
            "DESCKEY7": {"type": "object", "additionalProperties": false},
            "DESCKEY8": {"anyOf": [{"type": "integer"}, {"type": "boolean"}]},
            "DESCKEY9": {"type": "string", "pattern": "DESCVAL3"}
        }}});
        let body = json!({"DESCKEY2": "BODYVAL1", "DESCKEY3": "BODYVAL2", "DESCKEY4": "BODYVAL3",
            "DESCKEY5": 1234, "DESCKEY6": ["BODYVAL4", "BODYVAL4"], "DESCKEY7": {"BODYKEY1": 1},
            "DESCKEY8": "BODYVAL5", "DESCKEY9": "BODYVAL6"});
        let r = run(Version::V31, schemas, "S", body);
        assert_eq!(r.failures.len(), 9, "{r:?}");
        let skipped = verdict(json!({"type": "string", "DESCKEYX": 1}), json!("BODYVAL7"));
        let mut reasons: Vec<String> = r.failures.iter().map(|f| f.reason.clone()).collect();
        reasons.extend(skipped_reason(&skipped).map(str::to_owned));
        let deep = format!("{}DESCVAL8{}", "(".repeat(65), ")".repeat(65));
        let long = "DESCVAL6".repeat(1100);
        let wide = "BODYVAL9".repeat(300);
        let patterns = [
            ("DESCVAL4{", "BODYVAL8"),
            ("(?=DESCVAL5)", "BODYVAL8"),
            (long.as_str(), "BODYVAL8"),
            ("DESCVAL7.{1,1024}", wide.as_str()),
            (deep.as_str(), "BODYVAL8"),
        ];
        for (pattern, body) in patterns {
            let v = verdict(json!({"type": "string", "pattern": pattern}), json!(body));
            reasons.push(
                skipped_reason(&v)
                    .unwrap_or_else(|| panic!("{v:?}"))
                    .to_owned(),
            );
        }
        for reason in &reasons {
            for needle in ["DESC", "BODY", "7777", "1234"] {
                assert!(!reason.contains(needle), "{reason}");
            }
        }
    }

    #[test]
    fn pattern_is_checked_with_ecmascript_meaning() {
        let digits = json!({"type": "string", "pattern": "^\\d+$"});
        assert_eq!(verdict(digits.clone(), json!("123")), ContractVerdict::Pass);
        let r = run(Version::V31, json!({"S": digits}), "S", json!("12\u{663}"));
        assert_eq!(
            r.failures,
            [failure(
                "",
                "/components/schemas/S/pattern",
                "string does not match the pattern"
            )]
        );
        assert_eq!(
            verdict(json!({"pattern": "^.$"}), json!("\u{1F600}")),
            ContractVerdict::Pass
        );
        assert_eq!(
            verdict(json!({"pattern": "es"}), json!("test")),
            ContractVerdict::Pass,
            "unanchored"
        );
        assert_eq!(
            verdict(json!({"pattern": "^a$"}), json!(5)),
            ContractVerdict::Pass,
            "a non-string passes"
        );
        assert_eq!(
            skipped_reason(&verdict(json!({"pattern": 5}), json!("a"))),
            Some("a keyword this check does not support")
        );
        assert_eq!(
            verdict(json!({"pattern": "(?<=a)b"}), json!("ab")),
            ContractVerdict::Skipped {
                reason: "`pattern` uses a construct this check does not support".into(),
                schema_path: Some("/components/schemas/S/pattern".into()),
            }
        );
    }

    #[test]
    fn one_body_compiles_at_most_16_distinct_patterns() {
        let properties: Map<String, Value> = (0..17)
            .map(|i| {
                (
                    format!("p{i}"),
                    json!({"type": "string", "pattern": format!("^v{i}$")}),
                )
            })
            .collect();
        let body: Map<String, Value> = (0..17)
            .map(|i| (format!("p{i}"), json!(format!("v{i}"))))
            .collect();
        assert_eq!(
            verdict(json!({"properties": properties}), Value::Object(body)),
            ContractVerdict::Skipped {
                reason: "the body uses too many different patterns to check".into(),
                schema_path: Some("/components/schemas/S/properties/p16/pattern".into()),
            }
        );
        let items = Value::Array((0..100).map(|i| json!(format!("v{i}"))).collect());
        assert_eq!(
            verdict(json!({"items": {"pattern": "^v\\d+$"}}), items),
            ContractVerdict::Pass
        );
    }

    #[test]
    fn a_deep_pattern_under_a_deep_schema_is_checked_within_a_small_stack() {
        let got = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                // Quantified groups make both the parsed tree and the NFA compiler recurse.
                let groups = EvalBounds::DEFAULT.pattern_depth_max;
                let pattern = format!("^{}a{}$", "(?:".repeat(groups), ")?".repeat(groups));
                let mut schema = json!({"type": "string", "pattern": pattern});
                // Each `allOf` adds one level, so the pattern sits just under the depth cap.
                for _ in 0..EvalBounds::DEFAULT.depth - 2 {
                    schema = json!({"allOf": [schema]});
                }
                verdict(schema, json!("a"))
            })
            .expect("spawns")
            .join()
            .expect("no panic");
        assert_eq!(got, ContractVerdict::Pass);
    }

    #[test]
    fn pattern_work_is_charged_against_the_body_budget() {
        let items = Value::Array((0..200).map(|_| json!("a".repeat(1000))).collect());
        let tight = EvalBounds {
            visits: 2_000,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(
            Version::V31,
            json!({"S": {"items": {"pattern": "^a+$"}}}),
            "S",
            items,
            tight,
        );
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body is too large to check in full")
        );
    }

    #[test]
    fn rejected_extra_members_are_charged_against_the_budget() {
        let schemas = json!({"S": {"additionalProperties": false}});
        let extra: Map<String, Value> = (0..1000).map(|i| (format!("k{i}"), json!(i))).collect();
        let tight = EvalBounds {
            visits: 10,
            depth: 400,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(Version::V31, schemas, "S", Value::Object(extra), tight);
        assert!(r.failures.len() < 10, "{} failures", r.failures.len());
        assert!(r.visits <= 11, "{} visits", r.visits);
        assert_eq!(r.verdict(), ContractVerdict::Fail);
    }

    #[test]
    fn a_step_too_small_to_divide_by_is_skipped() {
        let v = verdict(json!({"multipleOf": 5e-324}), json!(1.5));
        assert_eq!(
            skipped_reason(&v),
            Some("a keyword this check does not support")
        );
    }

    #[test]
    fn the_depth_cap_is_reached_within_a_small_stack() {
        let verdict = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let root = crate::contract::measure::chain(2 * EvalBounds::DEFAULT.depth);
                let schema = &root["components"]["schemas"]["C0"];
                validate(
                    &root,
                    Version::V31,
                    schema,
                    "/components/schemas/C0",
                    &json!({}),
                    EvalBounds::DEFAULT,
                )
                .verdict()
            })
            .expect("spawns")
            .join()
            .expect("no panic");
        assert_eq!(
            skipped_reason(&verdict),
            Some("the body or schema nests too deeply to check")
        );
    }

    #[test]
    fn the_deepest_body_the_parser_reads_validates_within_a_small_stack() {
        let text = format!("{}{}", "[".repeat(127), "]".repeat(127));
        let body: Value = serde_json::from_str(&text).expect("within the parser's limit");
        let verdict = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                let schemas = json!({"Nest": {"type": "array", "items": {"$ref": "#/components/schemas/Nest"}}});
                run_with(Version::V31, schemas, "Nest", body, EvalBounds::DEFAULT).verdict()
            })
            .expect("spawns")
            .join()
            .expect("no panic");
        assert_eq!(verdict, ContractVerdict::Pass);
    }

    #[test]
    fn the_default_budget_stops_a_quadratic_unique_items_check() {
        let n = ((2 * EvalBounds::DEFAULT.visits) as f64).sqrt() as u64 + 2;
        let body = Value::Array((0..n).map(Value::from).collect());
        let r = run_with(
            Version::V31,
            json!({"S": {"type": "array", "uniqueItems": true}}),
            "S",
            body,
            EvalBounds::DEFAULT,
        );
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body is too large to check in full")
        );
    }

    #[test]
    fn unique_items_over_large_near_equal_items_is_charged_by_their_size() {
        let item = |last: u64| {
            Value::Array(
                (0..1000)
                    .map(|j| Value::from(if j == 999 { last } else { j }))
                    .collect(),
            )
        };
        let body = Value::Array((0..20).map(item).collect());
        let tight = EvalBounds {
            visits: 1000,
            depth: 400,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(
            Version::V31,
            json!({"S": {"uniqueItems": true}}),
            "S",
            body,
            tight,
        );
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body is too large to check in full")
        );
    }

    #[test]
    fn long_string_comparisons_are_charged_by_their_length() {
        let item = |last: u64| Value::from(format!("{}{last:02}", "a".repeat(64 * 1024)));
        let body = Value::Array((0..20).map(item).collect());
        let tight = EvalBounds {
            visits: 1000,
            depth: 400,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(
            Version::V31,
            json!({"S": {"uniqueItems": true}}),
            "S",
            body,
            tight,
        );
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body is too large to check in full")
        );
    }

    #[test]
    fn enum_scans_are_charged_by_the_values_compared() {
        let allowed: Vec<Value> = (0..10_000).map(|i| Value::from(format!("v{i}"))).collect();
        let body = Value::Array((0..100).map(|i| Value::from(format!("w{i}"))).collect());
        let tight = EvalBounds {
            visits: 1000,
            depth: 400,
            ..EvalBounds::DEFAULT
        };
        let schemas = json!({"S": {"items": {"enum": allowed}}});
        let r = run_with(Version::V31, schemas.clone(), "S", body, tight);
        assert!(r.failures.len() < 10, "{} failures", r.failures.len());
        assert_eq!(r.verdict(), ContractVerdict::Fail);
        let tighter = EvalBounds {
            visits: 100,
            depth: 400,
            ..EvalBounds::DEFAULT
        };
        let r = run_with(Version::V31, schemas, "S", json!(["w"]), tighter);
        assert_eq!(
            skipped_reason(&r.verdict()),
            Some("the body is too large to check in full")
        );
    }
}
