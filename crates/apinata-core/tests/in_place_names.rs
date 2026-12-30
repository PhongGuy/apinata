//! A name is taken by whatever has it, a link included, unless that is the item itself.

mod converted;
mod imported;
mod reserved;

use crate::tree_support;

use apinata_core::{Collection, DropTarget, TreeError};
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tree_support::{ROOT, disk_seq, folder, ip, link, open, read, request};

/// `x.yml`, a link to `y.yml` beside it, loaded as when the watcher reports it.
fn linked_beside_its_target() -> (TempDir, Collection) {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("y.yml", &request("y", 1))]);
    link(Path::new("y.yml"), &dir.path().join("x.yml"));
    c.reload_path(&dir.path().join("x.yml"));
    assert!(c.request(&ip("x.yml")).is_some());
    (dir, c)
}

#[test]
fn a_link_renamed_to_its_targets_name_takes_a_numbered_one() {
    let (dir, mut c) = linked_beside_its_target();
    let renamed = c.rename(&ip("x.yml"), "y", true);
    let target = fs::symlink_metadata(dir.path().join("y.yml")).expect("the target");
    assert!(target.is_file(), "the target is still a file");
    assert_eq!(read(&dir, "y.yml"), request("y", 1));
    assert_eq!(renamed.expect("renames"), ip("y 1.yml"));
    assert_eq!(read(&dir, "y 1.yml"), request("y", 1), "still a link to it");
}

#[test]
fn a_link_put_back_onto_its_target_is_refused() {
    let (dir, mut c) = linked_beside_its_target();
    let record = c.seq_record(&[]);
    let placed = c.place(&ip("x.yml"), &ip("y.yml"), &record);
    let target = fs::symlink_metadata(dir.path().join("y.yml")).expect("the target");
    assert!(target.is_file(), "the target is still a file");
    let err = placed.expect_err("taken");
    assert!(matches!(err, TreeError::Taken { .. }), "{err:?}");
}

#[test]
fn a_link_moved_into_its_targets_folder_takes_a_numbered_name() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("a/folder.yml", &folder("a", 1)),
        ("b/folder.yml", &folder("b", 2)),
        ("b/x.yml", &request("x", 1)),
    ]);
    link(
        &Path::new("..").join("b").join("x.yml"),
        &dir.path().join("a/x.yml"),
    );
    c.reload_path(&dir.path().join("a/x.yml"));
    let moved = c.move_item(&ip("a/x.yml"), DropTarget::Inside(ip("b")));
    let target = fs::symlink_metadata(dir.path().join("b/x.yml")).expect("the target");
    assert!(target.is_file(), "the target is still a file");
    assert_eq!(moved.expect("moves"), ip("b/x 1.yml"));
    // The new number goes through the link, as every save does.
    assert_eq!(disk_seq(&dir, "b/x.yml"), Some(2));
}

#[test]
fn a_link_that_leads_nowhere_keeps_its_name() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("a.yml", &request("a", 1))]);
    link(Path::new("nowhere.yml"), &dir.path().join("l.yml"));
    let renamed = c.rename(&ip("a.yml"), "l", true).expect("renames");
    assert!(fs::symlink_metadata(dir.path().join("l.yml")).is_ok_and(|m| m.is_symlink()));
    assert_eq!(renamed, ip("l 1.yml"));
}

#[cfg(windows)]
#[test]
fn another_case_of_its_own_name_is_no_clash() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("f", 1)),
        ("f/x.yml", &request("x", 1)),
    ]);
    let names = |at: &Path| -> Vec<String> {
        let entries = fs::read_dir(at).expect("read_dir");
        let name = |e: std::io::Result<fs::DirEntry>| e.expect("entry").file_name();
        entries
            .map(|e| name(e).to_string_lossy().into_owned())
            .collect()
    };
    let request = c.rename(&ip("f/x.yml"), "X", true).expect("a request");
    assert_eq!(request, ip("f/X.yml"));
    let folder = c.rename(&ip("f"), "F", true).expect("a folder");
    assert_eq!(folder, ip("F"));
    assert!(names(dir.path()).contains(&"F".to_owned()));
    assert!(names(&dir.path().join("F")).contains(&"X.yml".to_owned()));
    // The way back, as an undo takes it.
    let record = c.seq_record(&[]);
    c.place(&ip("F"), &ip("f"), &record).expect("goes back");
    assert!(names(dir.path()).contains(&"f".to_owned()));
}
