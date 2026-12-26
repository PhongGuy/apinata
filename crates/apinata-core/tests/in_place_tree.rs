//! Renames, moves and restores stay inside the collection when a folder is swapped for a link.
//! The errors are compared as text, since that is what each shell shows.

use crate::tree_support;

use apinata_core::{
    Collection, DropTarget, ItemPath, Trash, TrashError, TrashHandle, TrashLog, TreeError, item_ops,
};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tree_support::{BROKEN, ROOT, exists, folder, ip, link, listing, open, request, swap};

/// A trash that moves what it is given into its own directory and back.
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
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        fs::rename(self.0.path().join(handle.id()), handle.original())
            .map_err(|e| TrashError::Failed(e.to_string()))
    }
}

fn files() -> Vec<(&'static str, String)> {
    vec![
        ("opencollection.yml", ROOT.to_owned()),
        ("a.yml", request("a", 1)),
        ("f/folder.yml", folder("f", 2)),
        ("f/x.yml", request("x", 1)),
        ("f/bad.yml", BROKEN.to_owned()),
        ("f/g/folder.yml", folder("g", 2)),
        ("f/g/y.yml", request("y", 1)),
        ("t/folder.yml", folder("t", 3)),
    ]
}

fn tree() -> (TempDir, Collection) {
    let files = files();
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    open(&files)
}

/// A folder outside the collection that holds the same files as `f`, byte for byte, as another
/// checkout of the collection does. Only the check on the folders can tell them apart.
fn outside() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    for (path, text) in files() {
        if let Some(rel) = path.strip_prefix("f/") {
            let at = dir.path().join(rel);
            fs::create_dir_all(at.parent().expect("parent")).expect("mkdir");
            fs::write(at, text).expect("write");
        }
    }
    dir
}

type Act = fn(&mut Collection) -> Result<ItemPath, TreeError>;

/// Runs `act` with `swapped` replaced by a link to a folder outside: the error is `text`, and
/// nothing changed on either side.
#[track_caller]
fn refused(swapped: &str, act: Act, text: &str) {
    let ((dir, mut c), out) = (tree(), outside());
    swap(&dir, swapped, out.path());
    let before = (listing(dir.path()), listing(out.path()));
    let err = act(&mut c).expect_err("refused").to_string();
    let after = (listing(dir.path()), listing(out.path()));
    assert_eq!(after, before, "nothing is touched");
    assert_eq!(err, text);
    assert!(c.folder(&ip(swapped)).is_none(), "the tree is read again");
}

#[test]
fn a_rename_below_a_swapped_folder_is_refused() {
    let text = "it changed on disk, so nothing was renamed";
    refused("f", |c| c.rename(&ip("f/x.yml"), "x2", true), text);
    refused("f", |c| c.rename(&ip("f/g"), "g2", true), text);
    refused("f", |c| c.rename(&ip("f/g/y.yml"), "y2", true), text);
    refused("f", |c| c.rename(&ip("f"), "f2", true), text);
    refused("f", |c| c.rename_broken_item(&ip("f/bad.yml"), "ok"), text);
}

#[test]
fn a_move_out_of_a_swapped_folder_is_refused() {
    let text = "it changed on disk, so nothing was moved";
    refused(
        "f",
        |c| c.move_item(&ip("f/x.yml"), DropTarget::Inside(ip("t"))),
        text,
    );
    refused(
        "f",
        |c| c.move_item(&ip("f/g"), DropTarget::Before(ip("a.yml"))),
        text,
    );
    refused(
        "f",
        |c| {
            let record = c.seq_record(&[ip("f"), ip("t")]);
            c.place(&ip("f/x.yml"), &ip("t/x.yml"), &record)
        },
        text,
    );
}

#[test]
fn a_move_into_a_swapped_folder_is_refused() {
    let text = "the folder it was to go to changed on disk, so nothing was moved";
    refused(
        "f",
        |c| c.move_item(&ip("a.yml"), DropTarget::Inside(ip("f"))),
        text,
    );
    refused(
        "f",
        |c| c.move_item(&ip("a.yml"), DropTarget::After(ip("f/g/y.yml"))),
        text,
    );
    // The name is free behind the link, or taken there, and neither answer is asked for.
    for to in ["f/new.yml", "f/x.yml"] {
        let act: Act = match to {
            "f/x.yml" => |c| c.place(&ip("a.yml"), &ip("f/x.yml"), &c.seq_record(&[])),
            _ => |c| c.place(&ip("a.yml"), &ip("f/new.yml"), &c.seq_record(&[])),
        };
        refused("f", act, text);
    }
}

#[test]
fn a_restore_into_a_swapped_folder_is_refused_and_can_be_repeated() {
    // Behind the link the name is free for the first item and taken for the second.
    for (item, taken) in [("f/g", false), ("f/x.yml", true)] {
        let ((dir, mut c), out, bin) = (tree(), outside(), Bin::new());
        if !taken {
            fs::remove_dir_all(out.path().join("g")).expect("rm");
        }
        let trashed = c.trash(&ip(item), &bin).expect("trashes");
        fs::rename(dir.path().join("f"), dir.path().join("kept")).expect("set aside");
        link(out.path(), &dir.path().join("f"));
        let before = listing(out.path());
        let err = c.restore_trashed(&trashed, &bin).expect_err("refused");
        assert_eq!(
            err.to_string(),
            "it changed on disk, so nothing was restored"
        );
        assert_eq!(listing(out.path()), before);
        assert_eq!(bin.len(), 1, "it is still in the trash");
        fs::remove_file(dir.path().join("f"))
            .or_else(|_| fs::remove_dir(dir.path().join("f")))
            .expect("rm the link");
        fs::rename(dir.path().join("kept"), dir.path().join("f")).expect("back");
        c.reload();
        c.restore_trashed(&trashed, &bin).expect("restores");
        assert!(exists(&dir, item));
    }
}

// The record is all that leads back to the item, so a refusal must not drop it.
#[test]
fn a_refused_restore_keeps_the_record_of_the_delete() {
    let ((dir, mut c), out, bin) = (tree(), outside(), Bin::new());
    let logs = TempDir::new().expect("tempdir");
    let log = TrashLog::new(logs.path());
    fs::remove_file(out.path().join("x.yml")).expect("rm");
    item_ops::trash_item_logged(&mut c, "f/x.yml", &bin, Some(&log)).expect("trashes");
    fs::rename(dir.path().join("f"), dir.path().join("kept")).expect("set aside");
    link(out.path(), &dir.path().join("f"));
    let err = item_ops::restore_last_trashed(&mut c, &bin, &log).expect_err("refused");
    assert_eq!(
        err.to_string(),
        "could not restore f/x.yml from the trash: it changed on disk, so nothing was restored"
    );
    fs::remove_file(dir.path().join("f"))
        .or_else(|_| fs::remove_dir(dir.path().join("f")))
        .expect("rm the link");
    fs::rename(dir.path().join("kept"), dir.path().join("f")).expect("back");
    c.reload();
    let back = item_ops::restore_last_trashed(&mut c, &bin, &log).expect("restores");
    assert_eq!(back.item(), &ip("f/x.yml"));
    assert!(exists(&dir, "f/x.yml"));
}

#[test]
fn a_collection_opened_through_a_link_still_renames_and_moves() {
    let (dir, _) = tree();
    let elsewhere = TempDir::new().expect("tempdir");
    let via = elsewhere.path().join("via");
    link(dir.path(), &via);
    let mut c = Collection::open(&via).expect("opens");
    let renamed = c.rename(&ip("f/x.yml"), "new", true).expect("renames");
    let moved = c
        .move_item(&renamed, DropTarget::Inside(ip("t")))
        .expect("moves");
    assert_eq!(moved, ip("t/new.yml"));
    assert!(exists(&dir, "t/new.yml"));
}

/// The folder's read error sits on its own path, which ends in `.yml` as a request file's does.
#[cfg(unix)]
#[test]
fn an_unreadable_folder_named_as_a_file_is_renamed_with_its_node() {
    use apinata_core::{ChangeKind::Added, ItemKind::Request};
    use std::os::unix::fs::PermissionsExt;
    use tree_support::{one, summary};
    let (dir, _) = open(&[
        ("opencollection.yml", ROOT),
        ("n.yml/x.yml", &request("x", 1)),
    ]);
    let old = dir.path().join("n.yml");
    let _g = crate::common::ModeGuard::set(&old, 0o000);
    if fs::read_dir(&old).is_ok() {
        return; // running as root: permissions do not block reads
    }
    let mut c = Collection::open(dir.path()).expect("opens");
    assert!(c.is_broken_item(&ip("n.yml")) && c.folder(&ip("n.yml")).is_some());
    let renamed = c.rename_broken_item(&ip("n.yml"), "m");
    // Its rights come back before anything can fail, or the folder could not be removed.
    let new = dir.path().join("m.yml");
    let at = if new.is_dir() { &new } else { &old };
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(renamed.expect("renames"), ip("m.yml"));
    assert!(new.is_dir() && !old.exists());
    assert!(c.folder(&ip("m.yml")).is_some() && c.folder(&ip("n.yml")).is_none());
    let changes = summary(&dir, &c.reload());
    assert_eq!(
        changes,
        one("m.yml/x.yml", Added, Request),
        "only the rights"
    );
}
