//! An import lists every item, also one whose name is read as settings.

use crate::import_update_support::bundle;
use crate::tree_support;

use apinata_core::import::{
    NoteKind, UpdateOptions, apply_update, parse_postman, plan_update, write_collection,
};
use apinata_core::{Collection, MemoryStore};
use tempfile::TempDir;
use tree_support::ip;

const SCHEMA: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";

#[test]
fn an_import_lists_every_item_and_says_which_got_another_file_name() {
    let one = |name: &str| {
        format!(r#"{{"name": "{name}", "request": {{"method": "GET", "url": "https://x.test"}}}}"#)
    };
    let json = format!(
        r#"{{"info": {{"name": "c", "schema": "{SCHEMA}"}}, "item": [{}, {}, {}, {}, {{"name": "f", "item": [{}]}}]}}"#,
        one("workspace"),
        one("FOLDER 1"),
        one("Folder"),
        one("folder 2"),
        one("opencollection"),
    );
    let imported = parse_postman(json.as_bytes()).expect("parses");
    let parent = TempDir::new().expect("tempdir");
    let (c, report) =
        write_collection(parent.path(), &imported, &[], &MemoryStore::new()).expect("writes");
    let opened = Collection::open(c.root()).expect("reopens");
    for (path, name) in [
        ("workspace 1.yml", "workspace"),
        ("FOLDER 1.yml", "FOLDER 1"),
        ("Folder 2.yml", "Folder"),
        ("folder 2 1.yml", "folder 2"),
        ("f/opencollection 1.yml", "opencollection"),
    ] {
        let listed = opened.request(&ip(path)).map(|r| r.name());
        assert_eq!(listed, Some(name), "{path}");
    }
    let renamed: Vec<&str> = (report.notes.iter())
        .filter(|n| n.kind == NoteKind::Renamed)
        .map(|n| n.detail.as_str())
        .collect();
    assert_eq!(
        renamed,
        [
            "the name `workspace` is kept for settings, so it was written to `workspace 1.yml`; \
             the display name is kept",
            "the name `Folder` is kept for settings, so it was written to `Folder 2.yml`; \
             the display name is kept",
            "the file name for `folder 2` is already taken by `Folder`, so it was written to \
             `folder 2 1.yml`; the display name is kept",
            "the name `opencollection` is kept for settings, so it was written to \
             `f/opencollection 1.yml`; the display name is kept",
        ]
    );
}

#[test]
fn a_spec_update_plans_the_file_name_it_writes_and_says_why() {
    let spec = |paths: &str| {
        let text = format!(
            r#"{{"openapi":"3.0.0","info":{{"title":"Shop","version":"1"}},
"servers":[{{"url":"http://127.0.0.1:1"}}],"paths":{{{paths}}}}}"#
        );
        bundle(text.as_bytes())
    };
    let first = r#""/a":{"get":{"summary":"List"}}"#;
    let parent = TempDir::new().expect("tempdir");
    let old = spec(first);
    let (mut c, _) =
        write_collection(parent.path(), &old.collection, &[], &MemoryStore::new()).expect("writes");
    let new = spec(&format!(
        r#"{first},"/w":{{"get":{{"summary":"workspace"}}}}"#
    ));
    let options = UpdateOptions::default();
    let planned = plan_update(&c, &new, &options).expect("plans");
    let applied = apply_update(&mut c, &new, &options, None).expect("applies");
    assert_eq!(format!("{planned:?}"), format!("{applied:?}"));
    assert_eq!(applied.added, [ip("workspace 1.yml")]);
    let opened = Collection::open(c.root()).expect("reopens");
    let request = opened.request(&applied.added[0]).expect("listed");
    assert_eq!(request.name(), "workspace");
    let notes: Vec<&str> = applied.notes.iter().map(|n| n.detail.as_str()).collect();
    assert_eq!(
        notes,
        [
            "the name `workspace` is kept for settings, so its file is `workspace 1.yml`; the display name is kept"
        ]
    );
}
