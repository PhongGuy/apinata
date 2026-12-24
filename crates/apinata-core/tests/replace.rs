//! Replacing text across a collection: scope, regex expansion, byte stability and failure
//! handling.

use crate::common::write_tree;
use apinata_core::{
    Collection, IgnorePolicy, ItemPath, OpenOptions, ReplaceScope, ScriptPhase, SearchField,
    SearchItem, SearchOptions,
};
use std::fs;
use tempfile::TempDir;

const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\n";

fn request(name: &str, url: &str, rest: &str) -> String {
    format!("info:\n  name: {name}\n  type: http\nhttp:\n  method: GET\n  url: {url}\n{rest}")
}

fn open(files: &[(&str, &str)]) -> (TempDir, Collection) {
    let mut all = vec![("opencollection.yml", ROOT)];
    all.extend_from_slice(files);
    let dir = write_tree(&all);
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}

fn disk(dir: &TempDir, rel: &str) -> String {
    fs::read_to_string(dir.path().join(rel)).expect("reads")
}

fn lit() -> SearchOptions {
    SearchOptions::default()
}

#[test]
fn literal_replace_all_covers_every_field_and_match() {
    let rest = "  headers:\n    - name: X-Old\n      value: old and Old\n  body:\n    type: text\n    data: old old\n";
    let (d, mut c) = open(&[("a.yml", &request("old name", "https://x.test/old", rest))]);
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    let text = disk(&d, "a.yml");
    assert!(!text.to_lowercase().contains("old"), "{text}");
    assert!(text.contains("name: new name"));
    assert!(text.contains("X-new"));
    assert!(text.contains("new and new"));
    assert!(text.contains("new new"));
    assert_eq!(r.replaced, 7);
    assert_eq!(r.files_changed, 1);
    assert!(r.skipped_unsaved.is_empty() && r.failed.is_empty());
    assert!(!r.scripts_changed);
    assert!(c.search("old").hits.is_empty());
}

#[test]
fn case_sensitive_leaves_other_cases() {
    let (d, mut c) = open(&[("a.yml", &request("Old old", "https://x.test/", ""))]);
    let opts = lit().with_case_sensitive(true);
    let r = c.replace("old", "new", &opts, ReplaceScope::all()).unwrap();
    assert!(disk(&d, "a.yml").contains("name: Old new"));
    assert_eq!(r.replaced, 1);
}

#[test]
fn regex_expands_groups_and_dollar_forms() {
    let (d, mut c) = open(&[("a.yml", &request("v1-v22", "https://x.test/", ""))]);
    let opts = lit().with_regex(true);
    c.replace(
        "v(\\d)(\\d)?",
        "[$2|$1|$&|$$|${1}x|$9|$z]",
        &opts,
        ReplaceScope::all(),
    )
    .unwrap();
    let text = disk(&d, "a.yml");
    assert!(
        text.contains("[|1|v1|$|1x||$z]-[2|2|v22|$|2x||$z]"),
        "{text}"
    );
}

#[test]
fn zero_length_regex_matches_are_not_replaced() {
    let (d, mut c) = open(&[("a.yml", &request("abc", "https://x.test/", ""))]);
    let opts = lit().with_regex(true);
    let r = c.replace("z*", "!", &opts, ReplaceScope::all()).unwrap();
    assert_eq!(r.replaced, 0);
    assert!(disk(&d, "a.yml").contains("name: abc"));
}

#[test]
fn hit_scope_replaces_one_match_in_that_field_only() {
    let (d, mut c) = open(&[("a.yml", &request("old old", "https://x.test/old", ""))]);
    let hit = c
        .search("old")
        .hits
        .into_iter()
        .find(|h| h.field == SearchField::Name)
        .unwrap();
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    let text = disk(&d, "a.yml");
    assert!(text.contains("name: new old"), "{text}");
    assert!(text.contains("https://x.test/old"));
    assert_eq!(r.replaced, 1);
    assert_eq!(r.files_changed, 1);
}

#[test]
fn hit_scope_uses_the_hits_key() {
    let rest = "  headers:\n    - name: A\n      value: old\n    - name: B\n      value: old\n";
    let (d, mut c) = open(&[("a.yml", &request("r", "https://x.test/", rest))]);
    let hit = c
        .search("old")
        .hits
        .into_iter()
        .find(|h| h.key.as_deref() == Some("B"))
        .unwrap();
    c.replace("old", "new", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    let text = disk(&d, "a.yml");
    assert_eq!(text.matches("old").count(), 1, "{text}");
    assert!(text.contains("value: new"));
}

#[test]
fn untouched_files_and_regions_keep_their_bytes() {
    // Written the way the saver writes it, with a blank line before the `http` block.
    let canon = |n: &str, u: &str| {
        format!("info:\n  name: {n}\n  type: http\n\nhttp:\n  method: GET\n  url: {u}\n")
    };
    let a = canon("a", "https://x.test/old");
    let b = request("b", "https://x.test/none", "");
    let (d, mut c) = open(&[("a.yml", &a), ("b.yml", &b)]);
    c.replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(disk(&d, "b.yml").as_bytes(), b.as_bytes());
    assert_eq!(disk(&d, "a.yml"), a.replace("old", "new"));
}

#[test]
fn auth_and_secret_values_are_never_touched() {
    let rest = "  auth:\n    type: bearer\n    token: old-token\n";
    let (d, mut c) = open(&[
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: old\n    value: old\n",
        ),
        ("a.yml", &request("a", "https://x.test/", rest)),
    ]);
    fs::write(d.path().join(".env"), "old=old\n").unwrap();
    let env_before = disk(&d, "environments/dev.yml");
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.replaced, 0);
    assert!(disk(&d, "a.yml").contains("token: old-token"));
    assert_eq!(disk(&d, "environments/dev.yml"), env_before);
    assert_eq!(disk(&d, ".env"), "old=old\n");
}

#[test]
fn unsaved_requests_are_skipped_and_named() {
    let (d, mut c) = open(&[
        ("a.yml", &request("a", "https://x.test/old", "")),
        ("b.yml", &request("b", "https://x.test/old", "")),
    ]);
    let before = disk(&d, "a.yml");
    let path = c.search("old").hits[0].path.clone();
    c.request_mut(&path).unwrap().set_name("edited old");
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.skipped_unsaved, ["edited old"]);
    assert_eq!(r.files_changed, 1);
    assert_eq!(disk(&d, "a.yml"), before);
    assert_eq!(c.request(&path).unwrap().name(), "edited old");
    assert!(c.request(&path).unwrap().is_dirty());
    assert!(disk(&d, "b.yml").contains("https://x.test/new"));
}

#[test]
fn a_setter_failure_skips_the_file_and_reverts_memory() {
    let rest = "  headers:\n    - name: X-Old\n      value: ok\n";
    let (d, mut c) = open(&[
        ("a.yml", &request("old", "https://x.test/", rest)),
        ("b.yml", &request("old b", "https://x.test/", "")),
    ]);
    let before = disk(&d, "a.yml");
    let r = c
        .replace("Old", "bad\nname", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert_eq!(r.failed[0].0, "old");
    assert_eq!(disk(&d, "a.yml"), before);
    let path = c.search("old").hits[0].path.clone();
    let req = c.request(&path).unwrap();
    assert!(!req.is_dirty());
    assert_eq!(req.name(), "old");
    assert_eq!(req.headers()[0].name, "X-Old");
    assert_eq!(r.files_changed, 1);
    assert!(r.summary().contains("1 failed"), "{}", r.summary());
}

#[test]
fn script_changes_are_reported_and_summarised() {
    let rest = "runtime:\n  scripts:\n    - type: before-request\n      code: |-\n        bru.setVar(\"old\", 1);\n";
    let (d, mut c) = open(&[("a.yml", &request("a", "https://x.test/", rest))]);
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert!(r.scripts_changed);
    assert!(disk(&d, "a.yml").contains("bru.setVar(\"new\", 1);"));
    assert_eq!(
        r.summary(),
        "Replaced 1 in 1 file; scripts changed, they will ask for trust again"
    );
}

#[test]
fn summary_pluralises_and_names_skips() {
    let (_d, mut c) = open(&[
        ("a.yml", &request("a", "https://x.test/old", "")),
        ("b.yml", &request("b", "https://x.test/old", "")),
        ("c.yml", &request("c", "https://x.test/old", "")),
    ]);
    let path = c.search("old").hits[2].path.clone();
    c.request_mut(&path).unwrap().set_name("dirty");
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(
        r.summary(),
        "Replaced 2 in 2 files; skipped 1 with unsaved edits"
    );
}

#[test]
fn unicode_text_is_replaced_on_char_boundaries() {
    let (d, mut c) = open(&[("a.yml", &request("Ünï ÅÄÖ ünï", "https://x.test/", ""))]);
    let r = c.replace("ÜNÏ", "é", &lit(), ReplaceScope::all()).unwrap();
    assert_eq!(r.replaced, 2);
    assert!(disk(&d, "a.yml").contains("name: é ÅÄÖ é"));
}

#[test]
fn an_invalid_regex_errors_and_changes_nothing() {
    let a = request("a", "https://x.test/(", "");
    let (d, mut c) = open(&[("a.yml", &a)]);
    let opts = lit().with_regex(true);
    assert!(c.replace("(", "x", &opts, ReplaceScope::all()).is_err());
    assert_eq!(disk(&d, "a.yml"), a);
}

/// The hit for `field` whose snippet holds `snippet`, so a test can pick between repeats.
fn hit_with(c: &Collection, field: SearchField, snippet: &str) -> apinata_core::SearchHit {
    c.search("foo")
        .hits
        .into_iter()
        .find(|h| h.field == field && h.snippet == snippet)
        .expect("hit")
}

#[test]
fn hit_targets_the_right_repeated_header() {
    let rest =
        "  headers:\n    - name: X-A\n      value: foo\n    - name: X-A\n      value: foo bar\n";
    let (d, mut c) = open(&[("a.yml", &request("r", "https://x.test/", rest))]);
    let hit = hit_with(&c, SearchField::HeaderValue, "foo bar");
    c.replace("foo", "baz", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    let text = disk(&d, "a.yml");
    assert!(text.contains("value: foo\n"), "{text}");
    assert!(text.contains("value: baz bar"), "{text}");
}

#[test]
fn hit_targets_the_right_repeated_form_field() {
    let rest = "  body:\n    type: form-urlencoded\n    data:\n      - name: k\n        value: foo\n      - name: k\n        value: foo bar\n";
    let (d, mut c) = open(&[("a.yml", &request("r", "https://x.test/", rest))]);
    let hit = hit_with(&c, SearchField::Body, "foo bar");
    c.replace("foo", "baz", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    let text = disk(&d, "a.yml");
    assert!(text.contains("value: foo\n"), "{text}");
    assert!(text.contains("value: baz bar"), "{text}");
}

#[test]
fn hit_targets_the_right_repeated_multipart_field() {
    let rest = "  body:\n    type: multipart-form\n    data:\n      - name: k\n        type: text\n        value: foo\n      - name: k\n        type: text\n        value: foo bar\n";
    let (d, mut c) = open(&[("a.yml", &request("r", "https://x.test/", rest))]);
    let hit = hit_with(&c, SearchField::Body, "foo bar");
    c.replace("foo", "baz", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    let text = disk(&d, "a.yml");
    assert!(text.contains("value: foo\n"), "{text}");
    assert!(text.contains("value: baz bar"), "{text}");
}

#[test]
fn many_literal_matches_are_all_replaced() {
    let name = "ab ".repeat(20_000);
    let (d, mut c) = open(&[("a.yml", &request(name.trim(), "https://x.test/", ""))]);
    let r = c.replace("AB", "c", &lit(), ReplaceScope::all()).unwrap();
    assert_eq!(r.replaced, 20_000);
    assert!(disk(&d, "a.yml").contains(&"c ".repeat(19_999)));
}

#[test]
fn hit_counts_multipart_files_like_search_does() {
    let rest = "  body:\n    type: multipart-form\n    data:\n      - name: k\n        type: file\n        value: [a.png]\n      - name: k\n        type: text\n        value: foo bar\n";
    let (d, mut c) = open(&[("a.yml", &request("r", "https://x.test/", rest))]);
    let hit = hit_with(&c, SearchField::Body, "foo bar");
    let r = c
        .replace("foo", "baz", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    assert_eq!(r.replaced, 1);
    assert!(disk(&d, "a.yml").contains("value: baz bar"));
}

#[test]
fn hit_replaces_graphql_query_and_variables() {
    let rest = "  body:\n    query: \"{ foo }\"\n    variables: '{\"v\": \"foo\"}'\n";
    let text = format!(
        "info:\n  name: g\n  type: graphql\ngraphql:\n  method: POST\n  url: https://x.test/\n{rest}"
    );
    let (d, mut c) = open(&[("g.yml", &text)]);
    for key in ["query", "variables"] {
        let hit = c
            .search("foo")
            .hits
            .into_iter()
            .find(|h| h.key.as_deref() == Some(key))
            .unwrap();
        let r = c
            .replace("foo", "baz", &lit(), ReplaceScope::hit(hit))
            .unwrap();
        assert_eq!(r.replaced, 1, "{key}");
    }
    assert!(!disk(&d, "g.yml").contains("foo"));
}

#[test]
fn a_stale_hit_replaces_nothing() {
    let (d, mut c) = open(&[("a.yml", &request("foo", "https://x.test/", ""))]);
    let hit = c.search("foo").hits.remove(0);
    c.replace("foo", "bar", &lit(), ReplaceScope::all())
        .unwrap();
    let before = disk(&d, "a.yml");
    let r = c
        .replace("foo", "baz", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    assert_eq!(r.replaced, 0);
    assert_eq!(disk(&d, "a.yml"), before);
}

#[test]
fn changed_paths_follow_tree_order_and_exclude_skipped_and_failed() {
    let bad = "  headers:\n    - name: X-Old\n      value: ok\n";
    let (_d, mut c) = open(&[
        ("a.yml", &request("same", "https://x.test/old", "")),
        ("sub/b.yml", &request("same", "https://x.test/old", "")),
        ("sub/c.yml", &request("dirty", "https://x.test/old", "")),
        ("z.yml", &request("last", "https://x.test/old", "")),
        ("y.yml", &request("other", "https://x.test/old", bad)),
    ]);
    let dirty = c
        .search("old")
        .hits
        .iter()
        .find(|h| h.request_name == "dirty")
        .unwrap()
        .path
        .clone();
    c.request_mut(&dirty).unwrap().set_name("dirty old");
    // The replacement is a bad header name only for the request that has the header.
    let r = c
        .replace("old", "x\ny", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.skipped_unsaved, ["dirty old"], "{r:?}");
    assert_eq!(r.failed.len(), 1, "{r:?}");
    let paths: Vec<&str> = r.changed_paths.iter().map(|p| p.as_str()).collect();
    assert_eq!(paths.len(), r.files_changed, "{paths:?}");
    assert!(!paths.contains(&dirty.as_str()), "{paths:?}");
    assert!(!paths.iter().any(|p| p.ends_with("y.yml")), "{paths:?}");
    // Both same-named requests are listed, folders before requests as the sidebar shows.
    assert_eq!(paths.len(), 3, "{paths:?}");
    assert!(paths[0].ends_with("b.yml"), "{paths:?}");
    assert!(paths[1].ends_with("a.yml"), "{paths:?}");
    assert!(paths[2].ends_with("z.yml"), "{paths:?}");
}

/// The file's text from its `params:` line to the end, which every request below ends with.
fn params_block(text: &str) -> &str {
    &text[text.find("  params:").expect("params block")..]
}

#[test]
fn a_url_replace_keeps_an_untouched_params_block_byte_identical() {
    // Path param first and a described query param: re-deriving would reorder and drop both.
    let params = "  params:\n    - name: id\n      value: \"7\"\n      type: path\n    - name: q\n      value: \"1\"\n      type: query\n      description: the page\n";
    let a = request("a", "https://old.test/u/:id?q=1", params);
    let (d, mut c) = open(&[("a.yml", &a)]);
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.replaced, 1);
    let text = disk(&d, "a.yml");
    assert!(text.contains("url: https://new.test/u/:id?q=1"), "{text}");
    assert_eq!(params_block(&text), params, "{text}");
}

#[test]
fn a_url_replace_adds_no_params_block_to_a_file_without_one() {
    let (d, mut c) = open(&[("a.yml", &request("a", "https://old.test/?q=1", ""))]);
    c.replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    let text = disk(&d, "a.yml");
    assert!(text.contains("url: https://new.test/?q=1"), "{text}");
    assert!(!text.contains("params:"), "{text}");
}

#[test]
fn a_replace_inside_the_query_updates_the_params_block_to_match() {
    let params = "  params:\n    - name: q\n      value: old\n      type: query\n";
    let a = request("a", "https://x.test/?q=old", params);
    let (d, mut c) = open(&[("a.yml", &a)]);
    c.replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    let text = disk(&d, "a.yml");
    assert!(text.contains("url: https://x.test/?q=new"), "{text}");
    assert_eq!(
        params_block(&text),
        "  params:\n    - name: q\n      value: new\n      type: query\n",
        "{text}"
    );
}

/// A small deterministic generator, so the property cases below are the same on every run.
struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }

    /// A name from a tiny alphabet so repeats are common, holding the needle in some case
    /// about half the time.
    fn name(&mut self) -> String {
        let mut s: String = (0..1 + self.below(2))
            .map(|_| ['a', '-'][self.below(2)])
            .collect();
        if self.below(2) == 0 {
            let at = self.below(s.len() + 1);
            s.insert_str(at, ["zq", "Zq", "zQ", "ZQ"][self.below(4)]);
        }
        s
    }
}

/// The header names and form field names of the request at `path`, in file order.
fn names_of(c: &Collection, path: &apinata_core::ItemPath) -> (Vec<String>, Vec<String>) {
    let r = c.request(path).expect("request");
    let fields = match r.body() {
        apinata_core::BodySpec::FormUrlEncoded(f) => f.into_iter().map(|f| f.name).collect(),
        other => panic!("{other:?}"),
    };
    (r.headers().into_iter().map(|h| h.name).collect(), fields)
}

/// `name` with its first needle, in any case, swapped for `R`.
fn swap_first(name: &str) -> String {
    let at = name.to_lowercase().find("zq").expect("needle");
    format!("{}R{}", &name[..at], &name[at + 2..])
}

#[test]
fn hits_on_header_and_form_field_names_are_found_and_replaced_one_by_one() {
    let (mut total, mut repeated) = (0, 0);
    for seed in 0..32u64 {
        let mut g = Lcg(seed);
        let headers: Vec<String> = (0..1 + g.below(4)).map(|_| g.name()).collect();
        let fields: Vec<String> = (0..1 + g.below(4)).map(|_| g.name()).collect();
        let mut rest = String::from("  headers:\n");
        for h in &headers {
            rest.push_str(&format!("    - name: \"{h}\"\n      value: v\n"));
        }
        rest.push_str("  body:\n    type: form-urlencoded\n    data:\n");
        for f in &fields {
            rest.push_str(&format!("      - name: \"{f}\"\n        value: v\n"));
        }
        let text = request("r", "https://x.test/", &rest);
        let has = |n: &&String| n.to_lowercase().contains("zq");
        let expected: Vec<(SearchField, String)> = headers
            .iter()
            .filter(has)
            .map(|h| (SearchField::HeaderName, h.clone()))
            .chain(
                fields
                    .iter()
                    .filter(has)
                    .map(|f| (SearchField::Body, f.clone())),
            )
            .collect();

        let (_d, c) = open(&[("a.yml", &text)]);
        let hits = c.search("zq").hits;
        let found: Vec<(SearchField, String)> = hits
            .iter()
            .map(|h| (h.field, h.key.clone().unwrap_or_default()))
            .collect();
        assert_eq!(found, expected, "seed {seed}");
        total += expected.len();
        repeated += (1..expected.len())
            .filter(|&i| expected[..i].contains(&expected[i]))
            .count();

        // Each hit, replaced alone in a fresh copy, changes exactly its own name.
        for (j, hit) in hits.into_iter().enumerate() {
            let path = hit.path.clone();
            let (d, mut c) = open(&[("a.yml", &text)]);
            let r = c
                .replace("zq", "R", &lit(), ReplaceScope::hit(hit))
                .unwrap();
            assert_eq!(r.replaced, 1, "seed {seed} hit {j}");
            let (mut want_h, mut want_f) = (headers.clone(), fields.clone());
            let nth = |names: &[String], k: usize| {
                names
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.to_lowercase().contains("zq"))
                    .nth(k)
                    .map(|(i, _)| i)
            };
            let in_headers = headers.iter().filter(has).count();
            if j < in_headers {
                let i = nth(&headers, j).unwrap();
                want_h[i] = swap_first(&headers[i]);
            } else {
                let i = nth(&fields, j - in_headers).unwrap();
                want_f[i] = swap_first(&fields[i]);
            }
            let saved = Collection::open(d.path()).expect("reopens");
            assert_eq!(
                names_of(&saved, &path),
                (want_h, want_f),
                "seed {seed} hit {j}"
            );
        }
    }
    // The seeds must exercise many hits, some on repeated names.
    assert!(
        total >= 20 && repeated >= 2,
        "{total} hits, {repeated} repeats"
    );
}

const SCRIPTED_ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: Shop\nrequest:\n  scripts:\n    - type: tests\n      code: old_c()\n";
const USERS: &str = "info:\n  name: Users\n  type: folder\nrequest:\n  scripts:\n    - type: before-request\n      code: old_f()\n";

fn config_open(extra: &[(&str, &str)]) -> (TempDir, Collection) {
    let mut all = vec![
        ("opencollection.yml", SCRIPTED_ROOT),
        ("users/folder.yml", USERS),
    ];
    all.extend_from_slice(extra);
    let dir = write_tree(&all);
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}

fn users() -> ItemPath {
    ItemPath::new("users").unwrap()
}

fn paths(r: &apinata_core::ReplaceReport) -> Vec<&str> {
    r.changed_paths.iter().map(|p| p.as_str()).collect()
}

#[test]
fn replace_all_rewrites_folder_and_collection_scripts_in_walk_order() {
    let (d, mut c) = config_open(&[("a.yml", &request("a", "https://x.test/old", ""))]);
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(
        paths(&r),
        ["opencollection.yml", "users/folder.yml", "a.yml"]
    );
    assert_eq!((r.replaced, r.files_changed), (3, 3));
    assert!(r.scripts_changed);
    assert!(disk(&d, "opencollection.yml").contains("new_c()"));
    assert!(disk(&d, "users/folder.yml").contains("new_f()"));
    assert_eq!(c.file().script(ScriptPhase::Tests), "new_c()");
    let folder = c.folder(&users()).unwrap().file().unwrap();
    assert_eq!(folder.script(ScriptPhase::PreRequest), "new_f()");
    assert!(!folder.is_dirty() && !c.file().is_dirty());
    assert!(c.search("old").hits.is_empty());
}

#[test]
fn a_config_script_replace_is_summarised_as_a_script_change() {
    let (_d, mut c) = config_open(&[]);
    let r = c
        .replace("old_f", "new_f", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(paths(&r), ["users/folder.yml"]);
    assert_eq!(
        r.summary(),
        "Replaced 1 in 1 file; scripts changed, they will ask for trust again"
    );
}

#[test]
fn a_folder_hit_replaces_only_that_folder() {
    let admin = "info:\n  name: Admin\n  type: folder\nrequest:\n  scripts:\n    - type: before-request\n      code: old_a()\n";
    let (d, mut c) = config_open(&[("users/admin/folder.yml", admin)]);
    let (root_before, users_before) =
        (disk(&d, "opencollection.yml"), disk(&d, "users/folder.yml"));
    let hit = c
        .search("old")
        .hits
        .into_iter()
        .find(|h| h.item == SearchItem::Folder && h.path.as_str() == "users/admin")
        .unwrap();
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    assert_eq!(paths(&r), ["users/admin/folder.yml"]);
    assert_eq!(r.replaced, 1);
    assert!(disk(&d, "users/admin/folder.yml").contains("new_a()"));
    assert_eq!(disk(&d, "opencollection.yml"), root_before);
    assert_eq!(disk(&d, "users/folder.yml"), users_before);
}

#[test]
fn a_collection_hit_replaces_only_the_collection_file() {
    let (d, mut c) = config_open(&[]);
    let users_before = disk(&d, "users/folder.yml");
    let hit = c.search("old").hits.remove(0);
    assert_eq!(hit.item, SearchItem::Collection);
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    assert_eq!(paths(&r), ["opencollection.yml"]);
    assert_eq!(disk(&d, "users/folder.yml"), users_before);
}

#[test]
fn a_stale_folder_hit_replaces_nothing() {
    // The hit names the pre-request script; once that no longer matches, the tests script,
    // which still does, must stay untouched.
    let admin = "info:\n  name: Admin\n  type: folder\nrequest:\n  scripts:\n    - type: before-request\n      code: old_p()\n    - type: tests\n      code: old_t()\n";
    let (d, mut c) = config_open(&[("users/admin/folder.yml", admin)]);
    let hit = c
        .search("old")
        .hits
        .into_iter()
        .find(|h| h.path.as_str() == "users/admin" && h.key.as_deref() == Some("pre-request"))
        .unwrap();
    c.replace("old_p", "new_p", &lit(), ReplaceScope::all())
        .unwrap();
    let before = disk(&d, "users/admin/folder.yml");
    let r = c
        .replace("old", "x", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    assert_eq!(r.replaced, 0);
    assert_eq!(disk(&d, "users/admin/folder.yml"), before);
    assert!(before.contains("old_t()"), "{before}");
}

#[test]
fn dirty_folder_and_collection_files_are_skipped_and_named() {
    let (d, mut c) = config_open(&[]);
    let (root_before, users_before) =
        (disk(&d, "opencollection.yml"), disk(&d, "users/folder.yml"));
    c.folder_file_mut(&users()).unwrap().set_docs("edited");
    c.file_mut().set_docs("edited");
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.skipped_unsaved, ["Shop", "Users"]);
    assert_eq!(r.files_changed, 0);
    assert_eq!(disk(&d, "opencollection.yml"), root_before);
    assert_eq!(disk(&d, "users/folder.yml"), users_before);
    let folder = c.folder(&users()).unwrap().file().unwrap();
    assert!(folder.is_dirty());
    assert_eq!(folder.script(ScriptPhase::PreRequest), "old_f()");
}

#[test]
fn no_folder_yml_is_ever_created() {
    let (d, mut c) = open(&[("bare/r.yml", &request("r", "https://x.test/old", ""))]);
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(paths(&r), ["bare/r.yml"]);
    assert!(!d.path().join("bare/folder.yml").exists());
    // A stub from `folder_file_mut` is an unsaved draft: searched, then skipped as dirty.
    let bare = ItemPath::new("bare").unwrap();
    c.folder_file_mut(&bare)
        .unwrap()
        .set_script(ScriptPhase::PreRequest, "old_s()");
    let hit = c.search("old_s").hits.remove(0);
    assert_eq!((hit.item, hit.path.as_str()), (SearchItem::Folder, "bare"));
    let r = c
        .replace("old_s", "new_s", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.skipped_unsaved, ["bare"]);
    assert!(!d.path().join("bare/folder.yml").exists());
}

#[test]
fn a_save_conflict_reverts_the_folder_to_the_disk() {
    let (d, mut c) = config_open(&[]);
    let theirs = "info:\n  name: Users\n  type: folder\nrequest:\n  scripts:\n    - type: before-request\n      code: theirs_old()\n";
    fs::write(d.path().join("users/folder.yml"), theirs).unwrap();
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert_eq!(r.failed[0].0, "Users");
    assert!(r.failed[0].1.contains("changed on disk"), "{r:?}");
    assert_eq!(paths(&r), ["opencollection.yml"]);
    assert_eq!(disk(&d, "users/folder.yml"), theirs);
    let folder = c.folder(&users()).unwrap().file().unwrap();
    assert!(!folder.is_dirty());
    assert_eq!(folder.script(ScriptPhase::PreRequest), "theirs_old()");
}

#[test]
fn a_root_file_broken_on_disk_keeps_the_loaded_script_and_reports_the_load_error() {
    let (d, mut c) = config_open(&[]);
    fs::write(d.path().join("opencollection.yml"), "opencollection: [\n").unwrap();
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(r.failed.len(), 1, "{r:?}");
    assert_eq!(r.failed[0].0, "Shop");
    assert_eq!(paths(&r), ["users/folder.yml"]);
    assert!(!c.file().is_dirty());
    assert_eq!(c.file().script(ScriptPhase::Tests), "old_c()");
    assert!(
        c.load_errors()
            .iter()
            .any(|e| e.path().ends_with("opencollection.yml")),
        "{:?}",
        c.load_errors()
    );
}

#[test]
fn emptying_a_folder_script_removes_its_entry() {
    let (d, mut c) = config_open(&[]);
    c.replace("old_f()", "", &lit(), ReplaceScope::all())
        .unwrap();
    let text = disk(&d, "users/folder.yml");
    assert!(!text.contains("before-request"), "{text}");
    let folder = c.folder(&users()).unwrap().file().unwrap();
    assert_eq!(folder.script(ScriptPhase::PreRequest), "");
}

#[test]
fn a_grpc_hook_hit_rewrites_only_that_hook() {
    let item = "info:\n  name: g\n  type: grpc\ngrpc:\n  url: \"grpc://127.0.0.1:1\"\n  method: /echo.Echo/Unary\nruntime:\n  scripts:\n    - type: grpc:before-call-start\n      code: old_start()\n    - type: grpc:after-call-end\n      code: old_end()\n";
    let (d, mut c) = open(&[("g.yml", item)]);
    let hit = (c.search("old").hits.into_iter())
        .find(|h| h.key.as_deref() == Some("after-call-end"))
        .expect("an after-call-end hit");
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::hit(hit))
        .unwrap();
    assert!(r.scripts_changed);
    assert_eq!(r.replaced, 1);
    let text = disk(&d, "g.yml");
    assert!(text.contains("code: new_end()"), "{text}");
    assert!(text.contains("code: old_start()"), "{text}");
}

#[test]
fn a_replace_over_the_work_limit_changes_no_file() {
    // The first request and the folder match and could be saved before the last is reached.
    let hostile = "a".repeat(30) + "!";
    let files = [
        ("a.yml", request("aaa", "https://x.test/", "")),
        (
            "f/folder.yml",
            "info:\n  name: f\n  type: folder\nrequest:\n  scripts:\n    - type: tests\n      code: aaa\n"
                .to_owned(),
        ),
        ("z.yml", request(&hostile, "https://x.test/", "")),
    ];
    let borrowed: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let (d, mut c) = open(&borrowed);
    let opts = lit().with_regex(true);
    let err = c
        .replace("(a+)+$", "b", &opts, ReplaceScope::all())
        .unwrap_err();
    assert!(
        matches!(err, apinata_core::SearchError::TooCostly),
        "{err:?}"
    );
    for (path, text) in &files {
        assert_eq!(&disk(&d, path), text, "{path}");
    }
    // The loaded requests are as they were too, so a later save writes nothing of it.
    assert_eq!(c.search("aaa").hits.len(), 3);
    let one = c.replace("^a+$", "b", &opts, ReplaceScope::all()).unwrap();
    assert_eq!((one.replaced, one.files_changed), (2, 2));
}

#[test]
fn a_replace_steps_over_empty_matches() {
    let (d, mut c) = open(&[("a.yml", &request("é😀bbéb", "https://x.test/", ""))]);
    let opts = lit().with_regex(true);
    let r = c.replace("b*", "-", &opts, ReplaceScope::all()).unwrap();
    assert_eq!(r.replaced, 2);
    assert!(disk(&d, "a.yml").contains("name: é😀-é-"));
}

/// [`config_open`] under the policy that reads the root file's ignore list, as the app opens it.
fn app_open(extra: &[(&str, &str)]) -> (TempDir, Collection) {
    let (dir, _) = config_open(extra);
    let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
    let c = Collection::open_with(dir.path(), &options).expect("opens");
    (dir, c)
}

/// The root file as another program left it: a new script and an ignore list, so settling its
/// conflict rescans the whole collection.
fn root_ignoring(name: &str) -> String {
    format!("{SCRIPTED_ROOT}      # theirs\nextensions:\n  bruno:\n    ignore:\n      - '{name}'\n")
}

#[test]
fn files_refreshed_by_a_root_conflict_are_not_overwritten() {
    let body = |text: &str| {
        let rest = format!("  body:\n    type: text\n    data: {text}\n");
        request("a", "https://x.test/", &rest)
    };
    let (d, mut c) = app_open(&[
        ("a.yml", &body("old mine")),
        ("b.yml", &request("old b", "https://x.test/", "")),
    ]);
    let their_request = body("old theirs");
    let their_folder = USERS.replace("old_f()", "old_theirs()");
    fs::write(d.path().join("opencollection.yml"), root_ignoring("none")).unwrap();
    fs::write(d.path().join("a.yml"), &their_request).unwrap();
    fs::write(d.path().join("users/folder.yml"), &their_folder).unwrap();

    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert_eq!(disk(&d, "a.yml"), their_request, "{r:?}");
    assert_eq!(disk(&d, "users/folder.yml"), their_folder, "{r:?}");
    let failed: Vec<_> = r.failed.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(failed, ["Shop", "Users", "a"]);
    for (_, reason) in &r.failed {
        assert!(reason.contains("changed on disk"), "{r:?}");
    }
    // The file nobody else touched is still replaced.
    assert_eq!((paths(&r), r.replaced), (vec!["b.yml"], 1));
    // Memory holds the disk's text, and a second replace takes it from there.
    let again = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    assert!(again.failed.is_empty(), "{again:?}");
    assert!(disk(&d, "a.yml").contains("new theirs"));
    assert!(disk(&d, "users/folder.yml").contains("new_theirs()"));
}

#[test]
fn an_item_gone_after_a_root_conflict_is_reported() {
    let text = request("old a", "https://x.test/", "");
    let (d, mut c) = app_open(&[("a.yml", &text)]);
    fs::write(d.path().join("opencollection.yml"), root_ignoring("a.yml")).unwrap();
    fs::remove_file(d.path().join("users/folder.yml")).unwrap();
    let r = c
        .replace("old", "new", &lit(), ReplaceScope::all())
        .unwrap();
    let failed: Vec<_> = r.failed.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(failed, ["Shop", "Users", "old a"], "{r:?}");
    assert!(r.changed_paths.is_empty(), "{r:?}");
    assert_eq!(disk(&d, "a.yml"), text);
    assert!(!d.path().join("users/folder.yml").exists());
}
