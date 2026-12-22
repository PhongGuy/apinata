//! Finding the operation of the description that a collection request was made for.

use super::index::OperationIndex;
use crate::import::SpecBaseline;
use crate::import::operation_key;
use crate::item_path::ItemPath;

const OTHER_DESCRIPTION: &str = "imported from another description";
const NO_MATCH: &str = "no operation in the description matches this request";
const AMBIGUOUS: &str = "more than one operation in the description matches this request";

/// Which operation a request was made for, or why none is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Match {
    /// The operation's position in the index.
    Found(usize),
    /// No single operation; the reason says why.
    Skipped(&'static str),
}

/// Match the request at `request_path` (sent as `method` to `raw_url`) to one operation.
///
/// A request under one of `folders` belongs to another description. Otherwise the root
/// `baseline`'s record of the file decides, and failing that the URL's operation key, as is
/// or with any server base path removed, must name exactly one operation.
pub(crate) fn match_operation(
    index: &OperationIndex,
    baseline: Option<&SpecBaseline>,
    folders: &[ItemPath],
    request_path: &ItemPath,
    raw_url: &str,
    method: &str,
) -> Match {
    let request = request_path.as_str();
    let under = |folder: &ItemPath| {
        request
            .strip_prefix(folder.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
    };
    if folders.iter().any(under) {
        return Match::Skipped(OTHER_DESCRIPTION);
    }
    // An operation recorded for this file wins even when the URL was edited since.
    if let Some(baseline) = baseline {
        let recorded = baseline
            .keys()
            .filter(|key| baseline.file(key) == Some(request))
            .find_map(|key| match index.lookup(key) {
                [only] => Some(*only),
                _ => None,
            });
        if let Some(found) = recorded {
            return Match::Found(found);
        }
    }

    let key = operation_key(method, raw_url);
    let (verb, path) = key.split_once(' ').unwrap_or((key.as_str(), ""));
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut found: Vec<usize> = index.lookup(&key).to_vec();
    for base in index.base_paths() {
        let strips =
            base.len() <= segments.len() && base.iter().zip(&segments).all(|(b, s)| b == s);
        if strips {
            let stripped = format!("{verb} /{}", segments[base.len()..].join("/"));
            found.extend_from_slice(index.lookup(&stripped));
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [only] => Match::Found(*only),
        [] => Match::Skipped(NO_MATCH),
        _ => Match::Skipped(AMBIGUOUS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::openapi::version::Version;
    use crate::import::{FieldHashes, SpecBaseline};
    use serde_json::{Value, json};

    fn doc() -> Value {
        json!({"openapi": "3.0.3",
        "servers": [
            {"url": "https://api.test/v1"},
            {"url": "{scheme}://api.test/{ver}", "variables": {"scheme": {"default": "https"}, "ver": {"default": "v2"}}},
            {"url": "https://bare.test"}
        ],
        "paths": {
            "/pets": {"get": {"servers": [{"url": "https://edge.test/op/"}]}},
            "/pets/{id}": {"servers": [{"url": "/edge"}], "get": {}},
            "/a/{x}": {"get": {}},
            "/a/{y}": {"get": {}}
        }})
    }

    fn index() -> OperationIndex {
        OperationIndex::build(&doc(), Version::V30)
    }

    fn key(index: &OperationIndex, m: Match) -> Option<String> {
        match m {
            Match::Found(i) => Some(index.get(i).key.clone()),
            Match::Skipped(_) => None,
        }
    }

    fn path(p: &str) -> ItemPath {
        ItemPath::new(p).expect("item path")
    }

    #[test]
    fn server_base_paths_are_read_once_with_variable_defaults() {
        let mut d = doc();
        let big = json!({"url": "/{big}", "variables": {"big": {"default": "x".repeat(10_000)}}});
        d["servers"].as_array_mut().expect("servers").push(big);
        let index = OperationIndex::build(&d, Version::V30);
        let bases: Vec<String> = index.base_paths().iter().map(|b| b.join("/")).collect();
        assert_eq!(bases, ["v1", "v2", "op", "edge"]);
    }

    #[test]
    fn a_url_matches_by_its_key_with_or_without_a_server_base_path() {
        let index = index();
        let found = |url: &str| {
            key(
                &index,
                match_operation(&index, None, &[], &path("r.yml"), url, "get"),
            )
        };
        assert_eq!(found("{{baseUrl}}/pets").as_deref(), Some("GET /pets"));
        assert_eq!(
            found("{{baseUrl}}/pets/:id").as_deref(),
            Some("GET /pets/{}")
        );
        assert_eq!(
            found("{{baseUrl}}/pets/{id}?q=1").as_deref(),
            Some("GET /pets/{}")
        );
        assert_eq!(
            found("{{host}}/v1/pets/:petId").as_deref(),
            Some("GET /pets/{}")
        );
        assert_eq!(found("{{host}}/v2/pets").as_deref(), Some("GET /pets"));
        assert_eq!(
            found("{{host}}/edge/pets/:id").as_deref(),
            Some("GET /pets/{}")
        );
        assert_eq!(found("{{host}}/op/pets").as_deref(), Some("GET /pets"));
    }

    #[test]
    fn a_concrete_unknown_or_ambiguous_url_is_skipped_with_its_reason() {
        let index = index();
        let skipped =
            |url: &str| match match_operation(&index, None, &[], &path("r.yml"), url, "GET") {
                Match::Skipped(reason) => reason,
                Match::Found(i) => panic!("matched {}", index.get(i).key),
            };
        let none = "no operation in the description matches this request";
        assert_eq!(skipped("{{baseUrl}}/pets/42"), none);
        assert_eq!(skipped("{{baseUrl}}/owners"), none);
        assert_eq!(
            skipped("{{baseUrl}}/a/:z"),
            "more than one operation in the description matches this request"
        );
    }

    #[test]
    fn the_baseline_file_decides_before_the_url() {
        let index = index();
        let mut baseline = SpecBaseline::default();
        for (k, file) in [
            ("GET /pets/{}", "pets/one.yml"),
            ("DELETE /gone", "pets/gone.yml"),
        ] {
            baseline.insert(k.to_owned(), FieldHashes::new(std::iter::empty()));
            baseline.set_file(k.to_owned(), file.to_owned());
        }
        let got = match_operation(
            &index,
            Some(&baseline),
            &[],
            &path("pets/one.yml"),
            "{{baseUrl}}/renamed",
            "GET",
        );
        assert_eq!(key(&index, got).as_deref(), Some("GET /pets/{}"));
        let got = match_operation(
            &index,
            Some(&baseline),
            &[],
            &path("pets/gone.yml"),
            "{{baseUrl}}/pets",
            "GET",
        );
        assert_eq!(
            key(&index, got).as_deref(),
            Some("GET /pets"),
            "a lost operation falls back to the URL"
        );
    }

    #[test]
    fn a_request_under_a_folder_with_its_own_baseline_is_skipped() {
        let index = index();
        let folders = [path("other")];
        let got = match_operation(
            &index,
            None,
            &folders,
            &path("other/deep/list.yml"),
            "{{baseUrl}}/pets",
            "GET",
        );
        assert_eq!(got, Match::Skipped("imported from another description"));
        let beside = match_operation(
            &index,
            None,
            &folders,
            &path("otherwise.yml"),
            "{{baseUrl}}/pets",
            "GET",
        );
        assert_eq!(key(&index, beside).as_deref(), Some("GET /pets"));
    }
}
