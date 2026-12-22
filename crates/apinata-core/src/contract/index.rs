//! The operations of a description, keyed as the importer keys the requests it writes.

use super::push_segment;
use crate::import::openapi::operations::{METHODS, colon_params};
use crate::import::openapi::refs::Resolver;
use crate::import::openapi::version::Version;
use crate::import::operation_key;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// A server base path longer than this, after variable substitution, is not kept.
const MAX_BASE_PATH: usize = 1024;

/// One segment of an operation's path as the description writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seg {
    /// Text, percent-decoded, that a request path must repeat exactly.
    Literal(String),
    /// A whole `{name}`, which stands for any one segment.
    Param,
    /// Text around a parameter, such as `{name}.json`; no request path is matched to it.
    Mixed,
}

/// One operation: its key, the JSON pointer of its operation object and its path segments.
#[derive(Debug)]
pub(crate) struct Operation {
    pub(crate) key: String,
    pub(crate) pointer: String,
    pub(crate) template: Vec<Seg>,
}

/// Every operation in document order, with the positions of those sharing each key and of
/// those sharing each method and path length.
#[derive(Debug, Default)]
pub(crate) struct OperationIndex {
    ops: Vec<Operation>,
    by_key: HashMap<String, Vec<usize>>,
    by_shape: HashMap<&'static str, HashMap<usize, Vec<usize>>>,
    base_paths: Vec<Vec<String>>,
}

impl OperationIndex {
    /// Index `root`'s `paths` and its server base paths. A `paths` that is not an object, and a
    /// path item whose `$ref` cannot be followed, contribute no operations.
    pub(crate) fn build(root: &Value, version: Version) -> OperationIndex {
        let mut index = OperationIndex::default();
        let mut bases = BasePaths::default();
        bases.add_servers(root);
        if version == Version::Swagger2
            && let Some(base) = root.get("basePath").and_then(Value::as_str)
        {
            bases.add(base.to_owned());
        }
        let Some(paths) = root.get("paths").and_then(Value::as_object) else {
            index.base_paths = bases.list;
            return index;
        };
        let mut resolver = Resolver::new(root, version);
        for (path, raw) in paths {
            let resolved = resolver.target(raw, "paths");
            // The pointer of a referenced item is its last hop; otherwise its place in `paths`.
            let item_pointer = match resolved.followed.last() {
                Some(hop) => hop.strip_prefix('#').unwrap_or(hop).to_owned(),
                None => {
                    let mut pointer = String::from("/paths");
                    push_segment(&mut pointer, path);
                    pointer
                }
            };
            let url = format!("{{{{baseUrl}}}}{}", colon_params(path));
            let template = template(path);
            bases.add_servers(&resolved.value);
            for (key, value) in resolved.value.as_object().into_iter().flatten() {
                let Some((_, method)) = METHODS
                    .iter()
                    .find(|(name, _)| key.eq_ignore_ascii_case(name))
                else {
                    continue;
                };
                if !value.is_object() {
                    continue;
                }
                bases.add_servers(value);
                let mut pointer = item_pointer.clone();
                push_segment(&mut pointer, key);
                index.push(
                    method,
                    operation_key(method, &url),
                    pointer,
                    template.clone(),
                );
            }
        }
        index.base_paths = bases.list;
        index
    }

    fn push(&mut self, method: &'static str, key: String, pointer: String, template: Vec<Seg>) {
        let at = self.ops.len();
        self.by_key.entry(key.clone()).or_default().push(at);
        let lengths = self.by_shape.entry(method).or_default();
        lengths.entry(template.len()).or_default().push(at);
        self.ops.push(Operation {
            key,
            pointer,
            template,
        });
    }

    /// How many operations the description has.
    pub(crate) fn len(&self) -> usize {
        self.ops.len()
    }

    /// The operation at position `i` in document order.
    pub(crate) fn get(&self, i: usize) -> &Operation {
        &self.ops[i]
    }

    /// The positions of the operations with `key`, empty when none.
    pub(crate) fn lookup(&self, key: &str) -> &[usize] {
        self.by_key.get(key).map_or(&[], Vec::as_slice)
    }

    /// The positions of the operations of the upper-case `method` whose path has `segments`
    /// segments, empty when none.
    pub(crate) fn bucket(&self, method: &str, segments: usize) -> &[usize] {
        let lengths = self.by_shape.get(method);
        lengths
            .and_then(|lengths| lengths.get(&segments))
            .map_or(&[], Vec::as_slice)
    }

    /// Each server base path, as path segments, in discovery order without repeats.
    pub(crate) fn base_paths(&self) -> &[Vec<String>] {
        &self.base_paths
    }
}

/// The segments of `path`, without empty ones. Only a segment that is one whole `{name}` is a
/// parameter; any other use of a brace makes the segment mixed.
fn template(path: &str) -> Vec<Seg> {
    let segment = |s: &str| {
        let name = s.strip_prefix('{').and_then(|rest| rest.strip_suffix('}'));
        match name {
            Some(name) if !name.is_empty() && !name.contains(['{', '}']) => Seg::Param,
            _ if s.contains(['{', '}']) => Seg::Mixed,
            _ => Seg::Literal(decoded(s)),
        }
    };
    (path.split('/').filter(|s| !s.is_empty()))
        .map(segment)
        .collect()
}

/// `segment` percent-decoded, or as written when that is not UTF-8.
pub(crate) fn decoded(segment: &str) -> String {
    match percent_decode_str(segment).decode_utf8() {
        Ok(text) => text.into_owned(),
        Err(_) => segment.to_owned(),
    }
}

/// The distinct non-empty base paths met so far, in discovery order.
#[derive(Default)]
struct BasePaths {
    list: Vec<Vec<String>>,
    seen: HashSet<Vec<String>>,
}

impl BasePaths {
    /// Add the base path of each entry in `holder`'s `servers`.
    fn add_servers(&mut self, holder: &Value) {
        let servers = holder.get("servers").and_then(Value::as_array);
        for server in servers.into_iter().flatten() {
            if let Some(url) = substitute(server) {
                self.add(url);
            }
        }
    }

    /// Keep the path of `url`: after its authority when absolute or protocol-relative,
    /// without query or fragment. The authority ends at the first `/`, `?` or `#`.
    fn add(&mut self, url: String) {
        let authority = url
            .split_once("://")
            .map(|(_, rest)| rest)
            .or_else(|| url.strip_prefix("//"));
        let path = match authority {
            Some(rest) => match rest.find(['/', '?', '#']) {
                Some(at) if rest[at..].starts_with('/') => &rest[at..],
                _ => "",
            },
            None => url.as_str(),
        };
        let path = path.split(['?', '#']).next().unwrap_or("");
        if path.len() > MAX_BASE_PATH {
            return;
        }
        let segments: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if !segments.is_empty() && self.seen.insert(segments.clone()) {
            self.list.push(segments);
        }
    }
}

/// A server's `url` with each `{name}` replaced by its variable's default, as text. A name
/// with no default stays as written. `None` without a text `url`, or once the substitutions
/// add more than a base path may hold, so a huge default is never copied far.
fn substitute(server: &Value) -> Option<String> {
    let url = server.get("url")?.as_str()?;
    let vars = server.get("variables");
    let mut out = String::with_capacity(url.len());
    let mut rest = url;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return Some(out);
        };
        let name = &after[..close];
        let text = match vars
            .and_then(|v| v.get(name))
            .and_then(|v| v.get("default"))
        {
            Some(Value::String(text)) => Cow::Borrowed(text.as_str()),
            Some(value @ (Value::Number(_) | Value::Bool(_))) => Cow::Owned(value.to_string()),
            _ => Cow::Borrowed(&rest[open..open + close + 2]),
        };
        if out.len() + text.len() > url.len() + MAX_BASE_PATH {
            return None;
        }
        out.push_str(&text);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::openapi::version::Version;
    use serde_json::json;

    fn listed(index: &OperationIndex) -> Vec<(&str, &str)> {
        (0..index.len())
            .map(|i| (index.get(i).key.as_str(), index.get(i).pointer.as_str()))
            .collect()
    }

    #[test]
    fn operations_are_keyed_as_the_importer_keys_them() {
        let doc = json!({"openapi": "3.1.0", "paths": {
            "/pets/{id}": {"get": {}, "PUT": {}, "parameters": [], "summary": "s"},
            "/files/{name}.json": {"get": {}},
            "/store": {"$ref": "#/components/pathItems/Store"}
        }, "components": {"pathItems": {"Store": {"post": {}}}}});
        let index = OperationIndex::build(&doc, Version::V31);
        assert_eq!(
            listed(&index),
            [
                ("GET /pets/{}", "/paths/~1pets~1{id}/get"),
                ("PUT /pets/{}", "/paths/~1pets~1{id}/PUT"),
                ("GET /files/:name.json", "/paths/~1files~1{name}.json/get"),
                ("POST /store", "/components/pathItems/Store/post"),
            ]
        );
        assert_eq!(index.lookup("GET /pets/{}"), [0]);
        assert!(index.lookup("DELETE /pets/{}").is_empty());
    }

    #[test]
    fn operations_sharing_a_key_are_all_listed() {
        let doc =
            json!({"openapi": "3.0.3", "paths": {"/a/{x}": {"get": {}}, "/a/{y}": {"get": {}}}});
        assert_eq!(
            OperationIndex::build(&doc, Version::V30).lookup("GET /a/{}"),
            [0, 1]
        );
    }

    #[test]
    fn a_swagger_base_path_and_an_unclosed_variable_are_kept_as_written() {
        let doc =
            json!({"swagger": "2.0", "basePath": "/api/v1", "servers": [{"url": "/x/{open"}]});
        let index = OperationIndex::build(&doc, Version::Swagger2);
        let bases: Vec<String> = index.base_paths().iter().map(|b| b.join("/")).collect();
        assert_eq!(bases, ["x/{open", "api/v1"]);
    }

    #[test]
    fn a_server_path_starts_only_where_its_authority_ends() {
        let servers = [
            "https://api.test?x=/y",
            "https://api.test#/frag",
            "//cdn.test/v3",
            "https://api.test/v4?x=/z",
        ];
        let servers: Vec<Value> = servers.iter().map(|url| json!({"url": url})).collect();
        let doc = json!({"openapi": "3.0.3", "servers": servers});
        let index = OperationIndex::build(&doc, Version::V30);
        let bases: Vec<String> = index.base_paths().iter().map(|b| b.join("/")).collect();
        assert_eq!(bases, ["v3", "v4"]);
    }

    #[test]
    fn a_document_without_usable_paths_has_no_operations() {
        let docs = [
            json!({"openapi": "3.0.3"}),
            json!({"openapi": "3.0.3", "paths": []}),
            json!({"openapi": "3.0.3", "paths": {"/x": {"$ref": "#/nope"}}}),
        ];
        for doc in docs {
            assert_eq!(OperationIndex::build(&doc, Version::V30).len(), 0, "{doc}");
        }
    }

    #[test]
    fn a_path_is_read_as_literal_parameter_and_mixed_segments() {
        let doc = json!({"openapi": "3.0.3", "paths": {
            "/pets/{id}/": {"get": {}},
            "/files/{name}.json": {"get": {}},
            "//a/{x}{y}/{}": {"post": {}},
            "/": {"get": {}}
        }});
        let index = OperationIndex::build(&doc, Version::V30);
        let lit = |s: &str| Seg::Literal(s.to_owned());
        assert_eq!(index.get(0).template, [lit("pets"), Seg::Param]);
        assert_eq!(index.get(1).template, [lit("files"), Seg::Mixed]);
        assert_eq!(index.get(2).template, [lit("a"), Seg::Mixed, Seg::Mixed]);
        assert!(index.get(3).template.is_empty());
        assert_eq!(index.bucket("GET", 2), [0, 1]);
        assert_eq!(index.bucket("POST", 3), [2]);
        assert_eq!(index.bucket("GET", 0), [3]);
        assert!(index.bucket("get", 2).is_empty());
    }
}
