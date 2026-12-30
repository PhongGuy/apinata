//! Request files that failed to load: recognising them, renaming the file alone, and deleting
//! or trashing them without renumbering their siblings.

use crate::tree_support;

use apinata_core::{
    Collection, IgnorePolicy, OpenOptions, Trash, TrashError, TrashHandle, TreeError, item_ops,
};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use tempfile::TempDir;
use tree_support::{BROKEN, ROOT, disk_seq, exists, folder, ip, item, open, read, request};

/// A trash that moves items into its own temporary directory and back.
#[derive(Debug)]
struct FakeBin {
    dir: TempDir,
    next: Mutex<u32>,
}

impl FakeBin {
    fn new() -> FakeBin {
        FakeBin {
            dir: TempDir::new().expect("tempdir"),
            next: Mutex::new(0),
        }
    }
}

impl Trash for FakeBin {
    fn available(&self) -> bool {
        true
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        let mut n = self.next.lock().expect("lock");
        *n += 1;
        let id = OsString::from(format!("item{n}"));
        fs::rename(path, self.dir.path().join(&id))
            .map_err(|e| TrashError::Failed(e.to_string()))?;
        Ok(TrashHandle::new(path.to_path_buf(), id))
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        fs::rename(self.dir.path().join(handle.id()), handle.original())
            .map_err(|e| TrashError::Failed(e.to_string()))
    }
}

/// Two requests with a gap in their numbers, so any renumbering shows.
fn gapped(extra: &[(&str, &str)]) -> (TempDir, Collection) {
    let a = request("a", 1);
    let c = request("c", 3);
    let mut files = vec![
        ("opencollection.yml", ROOT),
        ("a.yml", a.as_str()),
        ("c.yml", c.as_str()),
    ];
    files.extend_from_slice(extra);
    open(&files)
}

fn error_paths(dir: &TempDir, c: &Collection) -> Vec<String> {
    c.load_errors()
        .iter()
        .map(|e| {
            let rel = e.path().strip_prefix(dir.path()).expect("inside");
            rel.to_string_lossy().into_owned()
        })
        .collect()
}

#[test]
fn only_a_failed_item_file_counts_as_broken() {
    let (_dir, c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("ui.yml", &item("app", "ui", 2)),
        ("bad.yml", BROKEN),
        ("f/folder.yml", BROKEN),
        ("g/folder.yml", &folder("g", 3)),
        ("g/bad.yml", BROKEN),
    ]);
    assert!(c.is_broken_item(&ip("bad.yml")));
    assert!(c.is_broken_item(&ip("g/bad.yml")));
    for not in ["a.yml", "ui.yml", "f/folder.yml", "f", "missing.yml"] {
        assert!(!c.is_broken_item(&ip(not)), "{not} is not a broken item");
    }
}

#[test]
fn renaming_a_broken_item_moves_the_file_and_its_error() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("g/bad.yml", BROKEN)]);
    let renamed = c
        .rename_broken_item(&ip("g/bad.yml"), "  Fixed later  ")
        .expect("renames");
    assert_eq!(renamed, ip("g/Fixed later.yml"));
    assert_eq!(read(&dir, "g/Fixed later.yml"), BROKEN);
    assert!(!exists(&dir, "g/bad.yml"));
    assert_eq!(error_paths(&dir, &c), ["g/Fixed later.yml"]);
    assert!(c.is_broken_item(&renamed));
}

#[test]
fn renaming_a_broken_item_refuses_unusable_names() {
    let root = format!("{ROOT}extensions:\n  bruno:\n    ignore:\n      - 'new.yml'\n");
    let (dir, _) = open(&[("opencollection.yml", &root), ("bad.yml", BROKEN)]);
    let app = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
    let mut c = Collection::open_with(dir.path(), &app).expect("opens");
    for name in ["   ", "new", "collection"] {
        let err = c
            .rename_broken_item(&ip("bad.yml"), name)
            .expect_err("refused");
        assert!(
            matches!(err, TreeError::InvalidName { .. }),
            "{name}: {err:?}"
        );
    }
    assert!(exists(&dir, "bad.yml"));
    let err = c
        .rename_broken_item(&ip("missing.yml"), "x")
        .expect_err("refused");
    assert!(matches!(err, TreeError::NotFound { .. }), "{err:?}");
}

#[test]
fn renaming_a_broken_item_onto_a_taken_name_adds_a_suffix() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &request("x", 1)),
        ("bad.yml", BROKEN),
    ]);
    let renamed = c.rename_broken_item(&ip("bad.yml"), "x").expect("renames");
    assert_eq!(renamed, ip("x 1.yml"));
    assert_eq!(read(&dir, "x 1.yml"), BROKEN);
    assert!(c.request(&ip("x.yml")).is_some());
}

#[test]
fn rename_item_routes_a_broken_item_to_the_file_rename() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("bad.yml", BROKEN)]);
    let renamed = item_ops::rename_item(&mut c, "bad.yml", "better").expect("renames");
    assert_eq!(renamed, ip("better.yml"));
    assert_eq!(read(&dir, "better.yml"), BROKEN);
}

#[test]
fn deleting_a_broken_item_leaves_the_siblings_numbers_alone() {
    let (dir, mut c) = gapped(&[("bad.yml", BROKEN)]);
    c.delete(&ip("bad.yml")).expect("deletes");
    assert!(!exists(&dir, "bad.yml"));
    assert!(error_paths(&dir, &c).is_empty());
    assert_eq!(disk_seq(&dir, "c.yml"), Some(3));
}

#[test]
fn trashing_and_restoring_a_broken_item_leaves_the_siblings_numbers_alone() {
    let (dir, mut c) = gapped(&[("bad.yml", BROKEN)]);
    let bin = FakeBin::new();
    let trashed = c.trash(&ip("bad.yml"), &bin).expect("trashes");
    assert!(!exists(&dir, "bad.yml"));
    assert_eq!(disk_seq(&dir, "c.yml"), Some(3));
    let back = c.restore_trashed(&trashed, &bin).expect("restores");
    assert_eq!(back.renumber_failure(), None);
    assert_eq!(read(&dir, "bad.yml"), BROKEN);
    assert_eq!(error_paths(&dir, &c), ["bad.yml"]);
    assert_eq!(disk_seq(&dir, "c.yml"), Some(3));
}

#[test]
fn trash_item_logged_accepts_a_broken_item() {
    let (dir, mut c) = gapped(&[("bad.yml", BROKEN)]);
    let bin = FakeBin::new();
    let warnings = item_ops::trash_item_logged(&mut c, "bad.yml", &bin, None).expect("trashes");
    assert!(!exists(&dir, "bad.yml"));
    assert_eq!(warnings.len(), 1, "only the no-log warning: {warnings:?}");
    assert_eq!(disk_seq(&dir, "c.yml"), Some(3));
}
