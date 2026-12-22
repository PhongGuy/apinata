//! Finding the operation of the description that a collection request was made for.

use super::index::{OperationIndex, Seg, decoded};
use super::{MatchedBy, WrittenPathFit};
use crate::import::SpecBaseline;
use crate::import::operation_key;
use crate::item_path::ItemPath;

const OTHER_DESCRIPTION: &str = "imported from another description";
const NO_MATCH: &str = "no operation in the description matches this request";
const AMBIGUOUS: &str = "more than one operation in the description matches this request";
const NO_FIT: &str = "the sent URL does not fit the written one";

/// The URL that went out and whether it still lines up with the written path.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sent<'a> {
    pub(crate) url: &'a str,
    pub(crate) fit: WrittenPathFit,
}

/// Which operation a request was made for, or why none is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Match {
    /// The operation's position in the index and the rule that found it.
    Found(usize, MatchedBy),
    /// No single operation; the reason says why.
    Skipped(&'static str),
}

/// Match the request at `request_path` (written as `raw_url`, sent as `method` to `sent.url`)
/// to one operation.
///
/// A request under one of `folders` belongs to another description. Otherwise the root
/// `baseline`'s record of the file decides, then the written URL's operation key, as is or
/// with any server base path removed, and last the sent path against the path templates,
/// which `sent.fit` rules out when a variable segment of the written path held a `/`.
pub(crate) fn match_operation(
    index: &OperationIndex,
    baseline: Option<&SpecBaseline>,
    folders: &[ItemPath],
    request_path: &ItemPath,
    raw_url: &str,
    sent: Sent<'_>,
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
            return Match::Found(found, MatchedBy::Recorded);
        }
    }

    let key = operation_key(method, raw_url);
    let (verb, path) = key.split_once(' ').unwrap_or((key.as_str(), ""));
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut found: Vec<usize> = index.lookup(&key).to_vec();
    // The key would read a port or host suffix glued to the leading variable as a path
    // segment, so such a URL is left to the template rule.
    let keyed = !leading_variable(raw_url).is_some_and(|rest| glued_address(rest).is_some());
    if !keyed {
        found.clear();
    }
    for base in index.base_paths().iter().filter(|_| keyed) {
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
        [only] => Match::Found(*only, MatchedBy::Key),
        // A variable that held a slash spread over sent segments the template rule would
        // count as the written path's own.
        [] if sent.fit == WrittenPathFit::VariableHeldSlash => Match::Skipped(NO_FIT),
        [] => match_template(index, raw_url, sent.url, method),
        _ => Match::Skipped(AMBIGUOUS),
    }
}

/// One path segment of the URL as the request file writes it.
enum Written {
    /// Plain text, percent-decoded; the sent path must repeat it.
    Literal(String),
    /// A whole `:name` or `{name}`, which only a template parameter matches.
    Param,
    /// Text holding a `{{variable}}`; the sent path alone says what it became.
    Variable,
}

/// Match by path template: the written URL says how many segments the path has and which of
/// them are fixed, the sent URL supplies their values, and the template with the most literal
/// segments wins. Hosts are not compared.
fn match_template(index: &OperationIndex, raw_url: &str, sent_url: &str, method: &str) -> Match {
    let (Some(shape), Some((sent, sent_slash))) = (written_path(raw_url), sent_path(sent_url))
    else {
        return Match::Skipped(NO_FIT);
    };
    let WrittenPath {
        segments: written,
        whole,
        slash,
    } = shape;
    // Counted from the end, since a leading variable may hold a path of its own. After a
    // written address nothing may come before, so the two lengths must agree.
    let fits = if whole {
        sent.len() == written.len()
    } else {
        sent.len() >= written.len()
    };
    if !fits {
        return Match::Skipped(NO_FIT);
    }
    let values = &sent[sent.len() - written.len()..];
    // An empty value, or a trailing slash only one side has, means a variable was empty and
    // the segments no longer line up.
    let emptied =
        values.iter().any(String::is_empty) || (!written.is_empty() && slash != sent_slash);
    let moved =
        |(w, value): (&Written, &String)| matches!(w, Written::Literal(text) if text != value);
    if emptied || written.iter().zip(values).any(moved) {
        return Match::Skipped(NO_FIT);
    }

    // The path as is, then behind each server base path its leading values spell out.
    let behind = |base: &&Vec<String>| {
        base.len() <= written.len()
            && (base.iter().zip(&written).zip(values))
                .all(|((b, w), value)| !matches!(w, Written::Param) && decoded(b) == *value)
    };
    let bases = index.base_paths().iter().filter(behind).map(Vec::len);
    let method = method.to_ascii_uppercase();
    let mut best: Option<(usize, usize)> = None;
    let mut tied = false;
    for start in std::iter::once(0).chain(bases) {
        let (written, values) = (&written[start..], &values[start..]);
        for &at in index.bucket(&method, written.len()) {
            let Some(literals) = literal_fit(&index.get(at).template, written, values) else {
                continue;
            };
            match best {
                // Two spellings of one base path reach the same operation; that is no tie.
                Some((_, other)) if other == at => {}
                Some((most, _)) if literals < most => {}
                Some((most, _)) if literals == most => tied = true,
                _ => {
                    best = Some((literals, at));
                    tied = false;
                }
            }
        }
    }
    match best {
        Some(_) if tied => Match::Skipped(AMBIGUOUS),
        Some((_, at)) => Match::Found(at, MatchedBy::PathTemplate),
        None => Match::Skipped(NO_MATCH),
    }
}

/// How many literal segments of `template` the path repeats, or `None` when it does not fit:
/// a parameter takes any value, but a written parameter is taken only by a parameter.
fn literal_fit(template: &[Seg], written: &[Written], values: &[String]) -> Option<usize> {
    let mut literals = 0;
    for ((seg, w), value) in template.iter().zip(written).zip(values) {
        match (seg, w) {
            (Seg::Param, _) => {}
            (Seg::Literal(text), Written::Literal(_) | Written::Variable) if text == value => {
                literals += 1;
            }
            _ => return None,
        }
    }
    Some(literals)
}

/// The path of the URL as the request file writes it.
struct WrittenPath {
    segments: Vec<Written>,
    /// A written address without variables came before, so nothing else precedes the path.
    whole: bool,
    /// The path ends with a slash.
    slash: bool,
}

/// What follows the one leading `{{variable}}` of a URL written without a scheme, up to its
/// query or fragment.
fn leading_variable(raw_url: &str) -> Option<&str> {
    let url = raw_url.split(['?', '#']).next().unwrap_or("");
    let scheme = url.split_once("://").filter(|(s, _)| !s.contains('/'));
    let leading = url
        .strip_prefix("{{")
        .and_then(|rest| rest.split_once("}}"));
    leading.filter(|_| scheme.is_none()).map(|(_, rest)| rest)
}

/// The path after text glued to the leading variable that still belongs to the address: a
/// port (`:8080`, `:{{port}}`), a host suffix (`.example.com`) or another variable. `None`
/// when `rest` starts with a slash or with plain text, which is the path's first segment.
fn glued_address(rest: &str) -> Option<&str> {
    let glued = &rest[..rest.find('/').unwrap_or(rest.len())];
    let port = glued.strip_prefix(':').is_some_and(|port| {
        port.starts_with("{{") || (!port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
    });
    (port || glued.starts_with('.') || glued.starts_with("{{")).then(|| &rest[glued.len()..])
}

/// The written URL's path after its address: `scheme://authority`, the authority alone when
/// no scheme is written, or one leading `{{variable}}` with a port or host suffix glued to it.
/// `None` for a `.` or `..` segment, which the sent URL no longer shows.
fn written_path(raw_url: &str) -> Option<WrittenPath> {
    let (path, whole) = path_after_address(raw_url);
    let mut segments = Vec::new();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        segments.push(if segment.contains("{{") {
            Written::Variable
        } else if operation_key("", &format!("/{segment}")) == " /{}" {
            // The key writes a parameter as `{}`, so both rules agree on what one is.
            Written::Param
        } else {
            let text = decoded(segment);
            if text == "." || text == ".." {
                return None;
            }
            Written::Literal(text)
        });
    }
    Some(WrittenPath {
        segments,
        whole,
        slash: path.ends_with('/'),
    })
}

/// The path of `raw_url` up to its query, after the address [`written_path`] describes, and
/// whether that address held no variable.
fn path_after_address(raw_url: &str) -> (&str, bool) {
    let url = raw_url.split(['?', '#']).next().unwrap_or("");
    let from_slash = |text: &str| text.find('/').unwrap_or(text.len());
    let scheme = url.split_once("://").filter(|(s, _)| !s.contains('/'));
    let leading = url
        .strip_prefix("{{")
        .and_then(|rest| rest.split_once("}}"));
    match (scheme, leading) {
        (Some((scheme, rest)), _) => {
            let (authority, path) = rest.split_at(from_slash(rest));
            (path, !scheme.contains("{{") && !authority.contains("{{"))
        }
        (None, Some((_, rest))) => (glued_address(rest).unwrap_or(rest), false),
        (None, None) => {
            let (authority, path) = url.split_at(from_slash(url));
            (path, !authority.contains("{{"))
        }
    }
}

/// The written path's segments that hold a `{{variable}}`, after the address `written_path`
/// leaves out, so a leading variable and a port or host glued to it are not among them.
pub(crate) fn path_variable_segments(raw_url: &str) -> Vec<&str> {
    let (path, _) = path_after_address(raw_url);
    path.split('/').filter(|s| s.contains("{{")).collect()
}

/// The percent-decoded path segments of the URL that went out, and whether the path ends
/// with a slash. Empty segments are kept, since each marks a value that was empty.
fn sent_path(sent_url: &str) -> Option<(Vec<String>, bool)> {
    let (_, rest) = sent_url.split_once("://")?;
    let path = rest.find(['/', '?', '#']).map_or("", |at| &rest[at..]);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let path = path.strip_prefix('/').unwrap_or(path);
    let (path, slash) = match path.strip_suffix('/') {
        Some(path) => (path, true),
        None => (path, false),
    };
    let segments = match path {
        "" => Vec::new(),
        path => path.split('/').map(decoded).collect(),
    };
    Some((segments, slash))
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
            Match::Found(i, _) => Some(index.get(i).key.clone()),
            Match::Skipped(_) => None,
        }
    }

    /// `url` as sent when its leading variable holds a bare origin.
    fn sent(url: &str) -> String {
        match url
            .strip_prefix("{{")
            .and_then(|rest| rest.split_once("}}"))
        {
            Some((_, rest)) => format!("http://h.test{rest}"),
            None => url.to_owned(),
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
                match_operation(
                    &index,
                    None,
                    &[],
                    &path("r.yml"),
                    url,
                    Sent {
                        url: &sent(url),
                        fit: WrittenPathFit::Exact,
                    },
                    "get",
                ),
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
    fn an_unknown_or_ambiguous_url_is_skipped_with_its_reason() {
        let index = index();
        let skipped = |url: &str| match match_operation(
            &index,
            None,
            &[],
            &path("r.yml"),
            url,
            Sent {
                url: &sent(url),
                fit: WrittenPathFit::Exact,
            },
            "GET",
        ) {
            Match::Skipped(reason) => reason,
            Match::Found(i, _) => panic!("matched {}", index.get(i).key),
        };
        let none = "no operation in the description matches this request";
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
            Sent {
                url: &sent("{{baseUrl}}/renamed"),
                fit: WrittenPathFit::Exact,
            },
            "GET",
        );
        assert_eq!(key(&index, got).as_deref(), Some("GET /pets/{}"));
        let got = match_operation(
            &index,
            Some(&baseline),
            &[],
            &path("pets/gone.yml"),
            "{{baseUrl}}/pets",
            Sent {
                url: &sent("{{baseUrl}}/pets"),
                fit: WrittenPathFit::Exact,
            },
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
            Sent {
                url: &sent("{{baseUrl}}/pets"),
                fit: WrittenPathFit::Exact,
            },
            "GET",
        );
        assert_eq!(got, Match::Skipped("imported from another description"));
        let beside = match_operation(
            &index,
            None,
            &folders,
            &path("otherwise.yml"),
            "{{baseUrl}}/pets",
            Sent {
                url: &sent("{{baseUrl}}/pets"),
                fit: WrittenPathFit::Exact,
            },
            "GET",
        );
        assert_eq!(key(&index, beside).as_deref(), Some("GET /pets"));
    }

    #[test]
    fn a_real_path_value_matches_the_template_and_says_so() {
        let index = index();
        let url = "{{baseUrl}}/pets/42";
        let got = match_operation(
            &index,
            None,
            &[],
            &path("r.yml"),
            url,
            Sent {
                url: &sent(url),
                fit: WrittenPathFit::Exact,
            },
            "GET",
        );
        let Match::Found(i, by) = got else {
            panic!("{got:?}");
        };
        assert_eq!(index.get(i).key, "GET /pets/{}");
        assert_eq!(by, MatchedBy::PathTemplate);
        let url = "{{baseUrl}}/pets/:id";
        let got = match_operation(
            &index,
            None,
            &[],
            &path("r.yml"),
            url,
            Sent {
                url: &sent(url),
                fit: WrittenPathFit::Exact,
            },
            "GET",
        );
        assert!(matches!(got, Match::Found(_, MatchedBy::Key)), "{got:?}");
    }

    /// Fifteen thousand operations sharing one method and segment count, the worst bucket.
    fn one_bucket(n: usize) -> OperationIndex {
        let mut paths = serde_json::Map::new();
        for i in 0..n {
            paths.insert(format!("/r{i}/{{id}}"), json!({"get": {}, "put": {}}));
        }
        paths.insert("/r0/{id}/more".into(), json!({"get": {}}));
        OperationIndex::build(&json!({"openapi": "3.0.3", "paths": paths}), Version::V30)
    }

    #[test]
    fn a_request_scans_only_the_bucket_of_its_method_and_length() {
        let index = one_bucket(15_000);
        assert_eq!(index.bucket("GET", 2).len(), 15_000);
        assert_eq!(index.bucket("GET", 3).len(), 1);
        assert_eq!(index.bucket("PUT", 2).len(), 15_000);
        assert!(index.bucket("GET", 1).is_empty());
        assert!(index.bucket("DELETE", 2).is_empty());
        let url = "{{b}}/r14999/7";
        let got = match_operation(
            &index,
            None,
            &[],
            &path("r.yml"),
            url,
            Sent {
                url: &sent(url),
                fit: WrittenPathFit::Exact,
            },
            "put",
        );
        let Match::Found(i, MatchedBy::PathTemplate) = got else {
            panic!("{got:?}");
        };
        assert_eq!(index.get(i).pointer, "/paths/~1r14999~1{id}/put");
    }

    #[test]
    fn a_segment_the_url_parser_reshapes_does_not_fit_and_an_encoded_one_does() {
        let doc = json!({"openapi": "3.0.3", "paths": {
            "/x/{p}/y": {"get": {}}, "/x/y": {"get": {}}, "/y": {"get": {}},
            "/x/{a}/{b}/y": {"get": {}}, "/{a}/{b}/{c}": {"get": {}}
        }});
        let index = OperationIndex::build(&doc, Version::V30);
        let matched = |segment: &str, prefix: &str| {
            let sent = url::Url::parse(&format!("http://h.test/x/{segment}/y")).expect("parses");
            let raw = format!("{prefix}/x/{segment}/y");
            let got = match_operation(
                &index,
                None,
                &[],
                &path("r.yml"),
                &raw,
                Sent {
                    url: sent.as_str(),
                    fit: WrittenPathFit::Exact,
                },
                "GET",
            );
            match got {
                Match::Found(i, _) => index.get(i).pointer.clone(),
                Match::Skipped(reason) => reason.to_owned(),
            }
        };
        for prefix in ["{{b}}", "http://h.test"] {
            for reshaped in ["a\\b", "a\tb", "a\nb", ".", "..", "%2e", "%2E%2e"] {
                assert_eq!(matched(reshaped, prefix), NO_FIT, "{reshaped:?} {prefix}");
            }
            for kept in [
                "a b", "a%20b", "é", "%C3%A9", "a^b", "a%2Fb", "%zz", "a%", "a;b",
            ] {
                assert_eq!(
                    matched(kept, prefix),
                    "/paths/~1x~1{p}~1y/get",
                    "{kept:?} {prefix}"
                );
            }
        }
    }

    /// A root with one parameter beside a two-segment template, the shape a path held in one
    /// variable can be mistaken for.
    fn rooted() -> OperationIndex {
        let doc = json!({"openapi": "3.0.3", "paths": {
            "/{tenant}": {"get": {}}, "/pets/{id}": {"get": {}}
        }});
        OperationIndex::build(&doc, Version::V30)
    }

    #[test]
    fn a_variable_that_held_a_slash_does_not_fit_the_written_path() {
        let index = rooted();
        let url = "{{baseUrl}}/{{rest}}";
        let got = |fit| {
            let sent = "http://h.test/pets/42";
            match_operation(
                &index,
                None,
                &[],
                &path("r.yml"),
                url,
                Sent { url: sent, fit },
                "GET",
            )
        };
        assert_eq!(
            got(WrittenPathFit::VariableHeldSlash),
            Match::Skipped(NO_FIT)
        );
        assert!(matches!(got(WrittenPathFit::Exact), Match::Found(..)));
    }

    #[test]
    fn a_variable_that_held_one_segment_still_matches_by_template() {
        let index = rooted();
        let found = |url: &str| {
            let got = match_operation(
                &index,
                None,
                &[],
                &path("r.yml"),
                url,
                Sent {
                    url: &sent(url),
                    fit: WrittenPathFit::Exact,
                },
                "GET",
            );
            key(&index, got)
        };
        assert_eq!(found("{{baseUrl}}/{{id}}").as_deref(), Some("GET /{}"));
        assert_eq!(
            found("{{baseUrl}}/pets/{{id}}").as_deref(),
            Some("GET /pets/{}")
        );
    }

    #[test]
    fn only_variable_segments_of_the_path_are_listed() {
        let listed = |url| path_variable_segments(url);
        assert_eq!(listed("{{baseUrl}}/{{rest}}"), ["{{rest}}"]);
        assert_eq!(listed("{{baseUrl}}/pets/{{id}}?q={{q}}"), ["{{id}}"]);
        assert_eq!(listed("{{host}}:{{port}}/a/x{{b}}y"), ["x{{b}}y"]);
        assert_eq!(listed("{{host}}.example.test/{{v}}"), ["{{v}}"]);
        assert_eq!(listed("http://{{host}}:8080/{{a}}/b/"), ["{{a}}"]);
        assert!(listed("{{baseUrl}}").is_empty());
        assert!(listed("https://{{host}}/pets").is_empty());
    }
}
