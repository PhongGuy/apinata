//! Deletes stay inside the collection: a folder swapped for a link after loading is refused by
//! each of the three ways to delete, and what the link leads to is untouched.

use crate::tree_support;

use apinata_core::{Collection, ItemPath, Trash, TrashError, TrashHandle, TreeError};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tree_support::{
    BROKEN, ROOT, disk_seq, exists, folder, ip, item, link, listing, open, request, swap,
};

const CHANGED: &str = "it changed on disk, so nothing was deleted";

/// A trash that moves what it is given into its own directory, as a real one does.
#[derive(Debug)]
struct Bin(TempDir);

impl Bin {
    fn new() -> Bin {
        Bin(TempDir::new().expect("tempdir"))
    }
    fn len(&self) -> usize {
        fs::read_dir(self.0.path()).expect("read_dir").count()
    }
}

impl Trash for Bin {
    fn available(&self) -> bool {
        true
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        let id = OsString::from(format!("item{}", self.len()));
        fs::rename(path, self.0.path().join(&id)).map_err(|e| TrashError::Failed(e.to_string()))?;
        Ok(TrashHandle::new(path.to_path_buf(), id))
    }
    fn restore(&self, _: &TrashHandle) -> Result<(), TrashError> {
        Err(TrashError::Missing)
    }
}

fn tree() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("b.yml", &request("b", 2)),
        ("bad.yml", BROKEN),
        ("f/folder.yml", &folder("f", 3)),
        ("f/x.yml", &request("x", 1)),
        ("f/g/folder.yml", &folder("g", 1)),
        ("f/g/y.yml", &request("y", 1)),
    ])
}

const OUTSIDE: [&str; 4] = ["a.yml", "x.yml", "folder.yml", "g/y.yml"];

/// A folder outside the collection holding files with the names used inside it.
fn outside() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    for rel in OUTSIDE {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, request("outside", 9)).expect("write");
    }
    dir
}

fn assert_outside_intact(dir: &TempDir) {
    for rel in OUTSIDE {
        let text = fs::read_to_string(dir.path().join(rel)).expect("the outside file is there");
        assert_eq!(text, request("outside", 9), "{rel}");
    }
}

#[track_caller]
fn assert_changed(result: Result<(), TreeError>) {
    let err = result.expect_err("refused");
    assert!(matches!(err, TreeError::ChangedOnDisk { .. }), "{err:?}");
    assert_eq!(err.to_string(), CHANGED);
}

/// Runs `check` with each way to delete that takes any item.
fn each_way(check: impl Fn(&dyn Fn(&mut Collection, &ItemPath) -> Result<(), TreeError>)) {
    check(&|c, item| c.delete(item));
    let bin = Bin::new();
    check(&|c, item| c.trash(item, &bin).map(drop));
}

#[test]
fn a_parent_swapped_for_a_link_deletes_nothing() {
    each_way(|remove| {
        for item in ["f/x.yml", "f/g/y.yml", "f/g"] {
            let ((dir, mut c), out) = (tree(), outside());
            swap(&dir, "f", out.path());
            assert_changed(remove(&mut c, &ip(item)));
            assert_outside_intact(&out);
            assert!(c.folder(&ip("f")).is_none(), "the refusal reloads the tree");
        }
    });
}

#[test]
fn a_folder_swapped_for_a_link_deletes_nothing() {
    each_way(|remove| {
        let ((dir, mut c), out) = (tree(), outside());
        swap(&dir, "f", out.path());
        assert_changed(remove(&mut c, &ip("f")));
        assert!(
            fs::symlink_metadata(dir.path().join("f")).is_ok(),
            "the link stays"
        );
        assert_outside_intact(&out);
    });
}

#[test]
fn an_empty_folder_swapped_for_a_link_deletes_nothing() {
    for (swapped, item) in [("e", "e"), ("p", "p/e")] {
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("e/folder.yml", &folder("e", 1)),
            ("p/folder.yml", &folder("p", 2)),
            ("p/e/folder.yml", &folder("e", 1)),
        ]);
        let out = TempDir::new().expect("tempdir");
        fs::create_dir(out.path().join("e")).expect("mkdir");
        for rel in ["folder.yml", "e/folder.yml"] {
            fs::write(out.path().join(rel), "outside").expect("write");
        }
        // A target holding nothing but its folder.yml, which would pass for an empty folder.
        let target = if swapped == "e" {
            out.path().join("e")
        } else {
            out.path().to_path_buf()
        };
        swap(&dir, swapped, &target);
        assert_changed(c.delete_empty_folder(&ip(item)));
        for rel in ["folder.yml", "e/folder.yml"] {
            assert!(out.path().join(rel).exists(), "{rel}");
        }
    }
}

/// A collection whose only folder, `e`, holds nothing but its folder.yml.
fn with_empty_folder() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("e/folder.yml", &folder("e", 1)),
    ])
}

#[test]
fn an_empty_folder_whose_folder_file_became_a_folder_stays() {
    let ((dir, mut c), at) = (with_empty_folder(), "e/folder.yml");
    fs::remove_file(dir.path().join(at)).expect("rm");
    fs::create_dir(dir.path().join(at)).expect("mkdir");
    fs::write(dir.path().join(at).join("keep.txt"), "keep").expect("write");
    let before = listing(dir.path());
    assert_changed(c.delete_empty_folder(&ip("e")));
    assert_eq!(listing(dir.path()), before);
}

#[test]
fn an_empty_folder_whose_folder_file_links_to_a_folder_stays() {
    let ((dir, mut c), out) = (with_empty_folder(), outside());
    swap(&dir, "e/folder.yml", out.path());
    let before = (listing(dir.path()), listing(out.path()));
    assert_changed(c.delete_empty_folder(&ip("e")));
    assert_eq!((listing(dir.path()), listing(out.path())), before);
}

#[test]
fn an_empty_folder_goes_with_its_linked_folder_file_and_the_target_stays() {
    for target in ["a.yml", "nowhere.yml"] {
        let ((dir, mut c), out) = (with_empty_folder(), outside());
        swap(&dir, "e/folder.yml", &out.path().join(target));
        let before = listing(out.path());
        c.delete_empty_folder(&ip("e")).expect("deletes");
        let root = ("opencollection.yml".to_owned(), ROOT.to_owned());
        assert_eq!(listing(dir.path()), [root], "{target}");
        assert_eq!(listing(out.path()), before, "{target}");
    }
}

#[test]
fn a_changed_kind_deletes_nothing() {
    each_way(|remove| {
        for rel in ["a.yml", "bad.yml"] {
            let (dir, mut c) = tree();
            let at = dir.path().join(rel);
            fs::remove_file(&at).expect("rm");
            fs::create_dir(&at).expect("mkdir");
            fs::write(at.join("keep.txt"), "keep").expect("write");
            assert_changed(remove(&mut c, &ip(rel)));
            assert!(at.join("keep.txt").exists());
        }
        let (dir, mut c) = tree();
        fs::remove_dir_all(dir.path().join("f")).expect("rm");
        fs::write(dir.path().join("f"), "keep").expect("write");
        assert_changed(remove(&mut c, &ip("f")));
        assert_changed_or_gone(remove(&mut c, &ip("f/x.yml")));
        assert_eq!(
            fs::read_to_string(dir.path().join("f")).expect("read"),
            "keep"
        );
    });
}

// The first refusal reloaded the tree, so the item may simply be unknown by now.
fn assert_changed_or_gone(result: Result<(), TreeError>) {
    let err = result.expect_err("refused");
    let nothing_deleted = matches!(
        err,
        TreeError::ChangedOnDisk { .. } | TreeError::NotFound { .. }
    );
    assert!(nothing_deleted, "{err:?}");
}

#[test]
fn a_linked_file_the_tree_holds_goes_and_its_target_stays() {
    each_way(|remove| {
        for text in [request("l", 3), item("custom", "l", 3), BROKEN.to_owned()] {
            let (dir, mut c) = tree();
            let out = TempDir::new().expect("tempdir");
            let target = out.path().join("target.yml");
            fs::write(&target, &text).expect("write");
            let at = dir.path().join("l.yml");
            link(&target, &at);
            // As the watcher reports a file that appeared.
            c.reload_path(&at);
            remove(&mut c, &ip("l.yml")).expect("deletes");
            assert!(fs::symlink_metadata(&at).is_err(), "the link is gone");
            assert_eq!(fs::read_to_string(&target).expect("the target"), text);
        }
    });
}

#[test]
fn a_file_swapped_for_a_link_loses_only_the_link() {
    each_way(|remove| {
        let ((dir, mut c), out) = (tree(), outside());
        swap(&dir, "a.yml", &out.path().join("a.yml"));
        remove(&mut c, &ip("a.yml")).expect("deletes");
        assert!(fs::symlink_metadata(dir.path().join("a.yml")).is_err());
        assert_outside_intact(&out);

        // A link to a folder is not a file, whatever it is called.
        let ((dir, mut c), out) = (tree(), outside());
        swap(&dir, "a.yml", out.path());
        assert_changed(remove(&mut c, &ip("a.yml")));
        assert_outside_intact(&out);
    });
}

#[test]
fn a_linked_file_whose_target_is_gone_still_deletes() {
    each_way(|remove| {
        for text in [request("l", 3), BROKEN.to_owned()] {
            let (dir, mut c) = tree();
            let out = TempDir::new().expect("tempdir");
            let target = out.path().join("target.yml");
            fs::write(&target, &text).expect("write");
            let at = dir.path().join("l.yml");
            link(&target, &at);
            c.reload_path(&at);
            fs::remove_file(&target).expect("rm");
            remove(&mut c, &ip("l.yml")).expect("deletes");
            assert!(fs::symlink_metadata(&at).is_err(), "the link is gone");
        }
    });
}

#[test]
fn a_collection_opened_through_a_link_still_deletes() {
    each_way(|remove| {
        let (dir, _) = tree();
        let elsewhere = TempDir::new().expect("tempdir");
        let via = elsewhere.path().join("via");
        link(dir.path(), &via);
        let mut c = Collection::open(&via).expect("opens");
        for rel in ["f/g/y.yml", "f/g", "bad.yml", "a.yml"] {
            remove(&mut c, &ip(rel)).expect("deletes");
            assert!(!exists(&dir, rel), "{rel}");
        }
        assert_eq!(disk_seq(&dir, "b.yml"), Some(1), "siblings are renumbered");
        assert!(exists(&dir, "f/x.yml"));
    });
}

#[test]
fn a_link_inside_a_deleted_folder_goes_and_its_target_stays() {
    let ((dir, mut c), out) = (tree(), outside());
    link(out.path(), &dir.path().join("f/out"));
    c.delete(&ip("f")).expect("deletes");
    assert!(!exists(&dir, "f"));
    assert_outside_intact(&out);
}

#[test]
fn an_item_already_gone_fails_as_before() {
    let (dir, mut c) = tree();
    fs::remove_file(dir.path().join("a.yml")).expect("rm");
    let err = c.delete(&ip("a.yml")).expect_err("not there");
    assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
    assert_eq!(disk_seq(&dir, "b.yml"), Some(2));
}

#[cfg(not(windows))]
#[test]
fn a_name_ending_in_a_dot_or_a_space_is_ordinary_here() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("x./r.yml", &request("r", 1)),
        ("x /r.yml", &request("r", 1)),
        ("x/r.yml", &request("r", 1)),
    ]);
    c.delete(&ip("x./r.yml")).expect("deletes");
    c.delete(&ip("x ")).expect("deletes");
    assert!(!exists(&dir, "x./r.yml") && !exists(&dir, "x "));
    assert!(exists(&dir, "x/r.yml"));
}

// A junction needs no special right, so it is the link a user is most likely to have.
#[cfg(windows)]
#[test]
fn a_folder_swapped_for_a_junction_deletes_nothing() {
    each_way(|remove| {
        for item in ["f", "f/x.yml", "f/g/y.yml"] {
            let ((dir, mut c), out) = (tree(), outside());
            let at = dir.path().join("f");
            fs::remove_dir_all(&at).expect("rm");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&at)
                .arg(out.path())
                .output()
                .expect("cmd runs");
            assert!(made.status.success(), "{made:?}");
            assert_changed(remove(&mut c, &ip(item)));
            assert_outside_intact(&out);
            assert!(fs::symlink_metadata(&at).is_ok(), "the junction stays");
        }
    });
}

#[cfg(windows)]
#[test]
fn a_name_windows_reads_as_its_neighbour_deletes_neither() {
    each_way(|remove| {
        let dir = TempDir::new().expect("tempdir");
        fs::write(dir.path().join("opencollection.yml"), ROOT).expect("write");
        fs::create_dir(dir.path().join("x")).expect("mkdir");
        fs::write(dir.path().join("x/folder.yml"), folder("x", 1)).expect("write");
        fs::write(dir.path().join("x/r.yml"), request("r", 1)).expect("write");
        // Only a verbatim path, which `canonicalize` returns, can name the folder `x.`.
        let twin = fs::canonicalize(dir.path()).expect("canonical").join("x.");
        fs::create_dir(&twin).expect("mkdir");
        let mut c = Collection::open(dir.path()).expect("opens");
        assert!(c.folder(&ip("x.")).is_some(), "both folders are listed");
        for item in ["x.", "x./r.yml"] {
            if c.folder(&ip(item)).is_none() && c.request(&ip(item)).is_none() {
                continue;
            }
            let err = remove(&mut c, &ip(item)).expect_err("refused");
            assert!(matches!(err, TreeError::UnsafeName { .. }), "{err:?}");
        }
        assert!(
            dir.path().join("x/r.yml").exists(),
            "the neighbour is untouched"
        );
        assert!(fs::symlink_metadata(&twin).is_ok());
        fs::remove_dir(&twin).expect("cleanup");
    });
}
