//! What a failed check leaves on the disk, for content that otherwise always reads back.

use super::UNREADABLE;
use crate::legacy::{ConvertError, plan_conversion};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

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
