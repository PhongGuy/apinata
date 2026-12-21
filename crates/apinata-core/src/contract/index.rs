//! The operations of a description, keyed as the importer keys the requests it writes.

use super::push_segment;
use crate::import::openapi::operations::{METHODS, colon_params};
use crate::import::openapi::refs::Resolver;
use crate::import::openapi::version::Version;
use crate::import::operation_key;
use serde_json::Value;
use std::collections::HashMap;

/// One operation: its key and the JSON pointer of its operation object.
#[derive(Debug)]
pub(crate) struct Operation {
    pub(crate) key: String,
    pub(crate) pointer: String,
}

/// Every operation in document order, with the positions of those sharing each key.
#[derive(Debug, Default)]
pub(crate) struct OperationIndex {
    ops: Vec<Operation>,
    by_key: HashMap<String, Vec<usize>>,
}

impl OperationIndex {
    /// Index `root`'s `paths`. A `paths` that is not an object, and a path item whose `$ref`
    /// cannot be followed, contribute no operations.
    pub(crate) fn build(root: &Value, version: Version) -> OperationIndex {
        let mut index = OperationIndex::default();
        let Some(paths) = root.get("paths").and_then(Value::as_object) else {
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
                let mut pointer = item_pointer.clone();
                push_segment(&mut pointer, key);
                index.push(operation_key(method, &url), pointer);
            }
        }
        index
    }

    fn push(&mut self, key: String, pointer: String) {
        self.by_key
            .entry(key.clone())
            .or_default()
            .push(self.ops.len());
        self.ops.push(Operation { key, pointer });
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
}
