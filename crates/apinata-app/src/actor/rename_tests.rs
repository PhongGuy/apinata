//! A rename that moved the file but could not write the name into it.

#![allow(clippy::expect_used)]

use super::*;
use apinata_core::MemoryStore;

#[test]
fn a_name_that_was_not_written_is_one_warning_and_the_tabs_follow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = "opencollection: 1.0.0\ninfo:\n  name: c\n";
    let request = "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: /\n";
    for (path, text) in [("opencollection.yml", root), ("b.yml", request)] {
        std::fs::write(dir.path().join(path), text).expect("write");
    }
    let collection = Collection::open(dir.path()).expect("opens");
    let file = collection.root().join("b.yml");
    let mut actor = Actor::new(
        collection,
        Arc::new(MemoryStore::new()),
        RuntimeVars::default(),
        EnvOverlay::default(),
        TokenCache::in_memory(),
    );
    let item = |path: &str| ItemPath::new(path).expect("path");
    let result = Err(TreeError::NameNotWritten {
        moved: item("b.yml"),
        folder: false,
        source: Box::new(TreeError::Conflict { path: file }),
    });
    let moved = actor.moved_with_warning(7, Target::Request(item("a.yml")), result);
    assert_eq!(
        moved.expect("the rename stands"),
        Some(NoticeKind::Moved {
            from: item("a.yml"),
            to: item("b.yml"),
        })
    );
    let [notice] = actor.notices.as_slice() else {
        panic!("{:?}", actor.notices)
    };
    assert_eq!(notice.command, 7);
    let NoticeKind::Warnings(texts) = &notice.kind else {
        panic!("{notice:?}")
    };
    let start = "The file is now `b.yml`, but the name inside it is still the old one: ";
    assert!(texts[0].starts_with(start), "{texts:?}");
    let shown = dir.path().to_string_lossy().into_owned();
    assert!(!texts[0].contains(&shown), "paths are relative: {texts:?}");
}
