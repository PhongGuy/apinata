//! What a failed check leaves on the disk, for content that otherwise always reads back.

use super::UNREADABLE;
use crate::document::Document;
use crate::import::{add_request, parse_postman, parse_request, write_collection};
use crate::legacy::{ConvertError, plan_conversion};
use crate::{Collection, ItemPath, MemoryStore, SaveError, TreeError};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use tempfile::TempDir;
use yaml_serde::{Mapping, Value};

fn tree(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    for (rel, text) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    dir
}

/// Every path under `dir` with its content, directories included.
fn listing(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(at) = open.pop() {
        for entry in fs::read_dir(&at).expect("lists") {
            let path = entry.expect("entry").path();
            let name = path.strip_prefix(dir).expect("below").display().to_string();
            if path.is_dir() {
                open.push(path);
                found.push((name, String::new()));
            } else {
                found.push((name, fs::read_to_string(&path).expect("read")));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_conversion_that_would_not_read_back_is_refused_while_planning() {
    let request = |url: &str| {
        format!("meta {{\n  name: a\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: {url}\n}}\n")
    };
    let dir = tree(&[
        (
            "bruno.json",
            r#"{"version": "1", "name": "L", "type": "collection"}"#,
        ),
        ("a.bru", &request("https://x.test/a")),
        ("f/b.bru", &request(&format!("https://x.test/{UNREADABLE}"))),
    ]);
    let before = listing(dir.path());
    match plan_conversion(dir.path()).expect_err("refused") {
        ConvertError::Io { path, message } => {
            assert_eq!(path, Path::new("f/b.yml"));
            assert!(message.starts_with("not saved: "), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(listing(dir.path()), before);
}

const ROOT: (&str, &str) = (
    "opencollection.yml",
    "opencollection: 1.0.0\ninfo:\n  name: C\n",
);

#[test]
fn a_document_that_would_not_read_back_is_never_created() {
    let dir = tree(&[("there.yml", "name: a\n")]);
    let before = listing(dir.path());
    let mut root = Mapping::new();
    root.insert("name".into(), UNREADABLE.into());
    // The check comes first, so a taken name fails the same way.
    for name in ["new.yml", "there.yml"] {
        let error = Document::create(&dir.path().join(name), root.clone()).expect_err("refused");
        assert_eq!(error.kind(), ErrorKind::InvalidData, "{name}");
    }
    assert_eq!(listing(dir.path()), before);
}

#[test]
fn a_refused_save_comes_before_any_look_at_the_disk() {
    let dir = tree(&[("sub/e.yml", "name: a\n")]);
    let path = dir.path().join("sub/e.yml");
    let mut doc = Document::load(&path).expect("loads");
    doc.set(&["name"], Value::from(UNREADABLE), &[&["name"]]);
    let refused = |saved: Result<(), SaveError>| match saved.expect_err("refused") {
        SaveError::Io { path: at, source } => {
            assert_eq!((at, source.kind()), (path.clone(), ErrorKind::InvalidData));
        }
        other => panic!("{other:?}"),
    };
    // Someone else's change would be a conflict, but only for a text that can be written.
    fs::write(&path, "name: theirs\n").expect("write");
    refused(doc.save());
    refused(doc.save_overwrite());
    assert_eq!(fs::read_to_string(&path).expect("read"), "name: theirs\n");
    // A removed file's directory is made again by a save, but not by a refused one.
    fs::remove_dir_all(dir.path().join("sub")).expect("remove");
    doc.mark_removed();
    refused(doc.save());
    refused(doc.save_overwrite());
    assert!(doc.is_dirty());
    assert!(listing(dir.path()).is_empty());
}

#[test]
fn a_folder_or_request_that_cannot_be_written_leaves_nothing() {
    let dir = tree(&[ROOT]);
    let before = listing(dir.path());
    let mut c = Collection::open(dir.path()).expect("opens");
    let root = ItemPath::root();
    let error = c.create_folder(&root, UNREADABLE).expect_err("refused");
    assert!(matches!(error, TreeError::Io { .. }), "{error:?}");
    let command = format!("curl https://x.test/{UNREADABLE}");
    let parsed = parse_request(None, &command).expect("parses");
    add_request(&mut c, &root, "r", &parsed.request).expect_err("refused");
    assert_eq!(listing(dir.path()), before);
    assert!(c.request(&ItemPath::new("r.yml").expect("path")).is_none());
}

#[test]
fn an_imported_collection_that_cannot_be_written_leaves_nothing() {
    let export = format!(
        r#"{{"info": {{"name": "C", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"}},
        "item": [{{"name": "a", "request": {{"method": "GET", "url": "https://x.test/a"}}}},
                 {{"name": "b", "request": {{"method": "GET", "url": "https://x.test/{UNREADABLE}"}}}}]}}"#
    );
    let imported = parse_postman(export.as_bytes()).expect("parses");
    let dir = tree(&[]);
    write_collection(dir.path(), &imported, &[], &MemoryStore::new()).expect_err("refused");
    assert!(listing(dir.path()).is_empty());
}
