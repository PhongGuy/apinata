//! What core finds when it reads the collection again on its own is kept for `take_changes`, or
//! for the next reload, so a shell never misses a change another program made.

use crate::tree_support;

use apinata_core::{
    ChangeKind::*, Collection, IgnorePolicy, ItemKind, ItemKind::*, MemoryStore, OpenOptions,
    ReplaceScope, Trash, TrashError, TrashHandle, TrashLog, TreeError, item_ops,
};
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tree_support::{ROOT, changed_url, folder, ip, item, one, open, request, summary, swap, write};

type Found = Vec<(String, apinata_core::ChangeKind, ItemKind)>;

/// A trash that takes a file by deleting it, or takes nothing at all.
#[derive(Debug)]
struct Bin(bool);

impl Trash for Bin {
    fn available(&self) -> bool {
        self.0
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        if !self.0 {
            return Err(TrashError::Unavailable("no trash".into()));
        }
        fs::remove_file(path).map_err(|e| TrashError::Failed(e.to_string()))?;
        Ok(TrashHandle::new(path.to_path_buf(), "id".into()))
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        fs::write(handle.original(), request("a", 2)).map_err(|e| TrashError::Failed(e.to_string()))
    }
}

/// `b.yml` stands before `a.yml`, so no change to `a.yml` writes it.
fn tree() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("b.yml", &request("b", 1)),
        ("a.yml", &request("a", 2)),
        ("RO/folder.yml", &folder("RO", 3)),
        ("t/folder.yml", &folder("t", 4)),
        ("t/x.yml", &request("x", 1)),
    ])
}

fn change_b(dir: &TempDir) {
    write(dir, "b.yml", &changed_url("b", 1));
}

fn b_changed() -> Found {
    one("b.yml", Modified, Request)
}

/// The kept changes are `expected`, are given once, and memory matches the disk.
#[track_caller]
fn takes(dir: &TempDir, c: &mut Collection, expected: &Found) {
    assert_eq!(summary(dir, &c.take_changes()), *expected);
    assert!(c.take_changes().is_empty(), "given once");
    assert!(c.reload().is_empty(), "memory matches the disk");
}

#[test]
fn a_failed_delete_keeps_what_its_reload_found() {
    let (dir, mut c) = tree();
    change_b(&dir);
    c.trash(&ip("a.yml"), &Bin(false)).expect_err("fails");
    takes(&dir, &mut c, &b_changed());
}

#[test]
fn the_next_reload_returns_kept_changes_first() {
    for whole in [true, false] {
        let (dir, mut c) = tree();
        change_b(&dir);
        c.trash(&ip("a.yml"), &Bin(false)).expect_err("fails");
        write(&dir, "a.yml", &changed_url("a", 2));
        let changes = match whole {
            true => c.reload(),
            false => c.reload_path(&dir.path().join("a.yml")),
        };
        let expected = [b_changed(), one("a.yml", Modified, Request)].concat();
        assert_eq!(summary(&dir, &changes), expected);
        assert!(c.take_changes().is_empty());
    }
}

/// Kept changes come before what the paths bring, and an empty batch returns only those.
#[test]
fn a_batch_returns_kept_changes_first() {
    for empty in [true, false] {
        let (dir, mut c) = tree();
        change_b(&dir);
        c.trash(&ip("a.yml"), &Bin(false)).expect_err("fails");
        write(&dir, "a.yml", &changed_url("a", 2));
        let a = dir.path().join("a.yml");
        let (paths, own) = match empty {
            true => (vec![], vec![]),
            false => (vec![a], one("a.yml", Modified, Request)),
        };
        let changes = c.reload_paths(&paths);
        assert_eq!(summary(&dir, &changes), [b_changed(), own].concat());
        assert!(c.take_changes().is_empty());
    }
}

/// Even a path that names no item brings them.
#[test]
fn a_reload_of_nothing_still_returns_kept_changes() {
    let (dir, mut c) = tree();
    change_b(&dir);
    c.trash(&ip("a.yml"), &Bin(false)).expect_err("fails");
    let changes = c.reload_path(&dir.path().join("notes.txt"));
    assert_eq!(summary(&dir, &changes), b_changed());
}

#[cfg(unix)]
#[test]
fn a_renumber_that_fails_keeps_what_its_reload_found() {
    let (dir, mut c) = tree();
    change_b(&dir);
    let ro = dir.path().join("RO");
    let _g = crate::common::ModeGuard::set(&ro, 0o555);
    if fs::write(ro.join("probe"), "").is_ok() {
        return; // running as root: permissions do not block writes
    }
    let err = c.delete(&ip("a.yml")).expect_err("cannot renumber");
    assert!(matches!(err, TreeError::DeletedRenumber { .. }), "{err:?}");
    takes(&dir, &mut c, &b_changed());
}

#[cfg(unix)]
#[test]
fn a_put_back_that_cannot_renumber_keeps_what_its_reload_found() {
    let (dir, mut c) = tree();
    let record = c.seq_record(&[ip("t"), apinata_core::ItemPath::root()]);
    let to = apinata_core::DropTarget::Inside(ip("t"));
    let moved = c.move_item(&ip("a.yml"), to).expect("moves");
    change_b(&dir);
    let ro = dir.path().join("RO");
    let _g = crate::common::ModeGuard::set(&ro, 0o555);
    if fs::write(ro.join("probe"), "").is_ok() {
        return; // running as root: permissions do not block writes
    }
    let err = c.place(&moved, &ip("a.yml"), &record).expect_err("fails");
    assert!(matches!(err, TreeError::Renumber { .. }), "{err:?}");
    assert!(
        tree_support::exists(&dir, "a.yml"),
        "the move itself stands"
    );
    takes(&dir, &mut c, &b_changed());
}

#[test]
fn a_refused_rename_keeps_what_its_reload_found() {
    let (dir, mut c) = tree();
    let out = TempDir::new().expect("tempdir");
    change_b(&dir);
    swap(&dir, "t", out.path());
    let err = c.rename(&ip("t/x.yml"), "y", true).expect_err("refused");
    assert!(matches!(err, TreeError::ChangedOnDisk { .. }), "{err:?}");
    let expected = [b_changed(), one("t", Removed, Folder)].concat();
    takes(&dir, &mut c, &expected);
}

#[test]
fn a_refused_environment_delete_or_rename_keeps_what_its_reload_found() {
    let dev = "name: dev\n";
    for rename in [false, true] {
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("b.yml", &request("b", 1)),
            ("environments/dev.yml", dev),
        ]);
        let out = crate::common::write_tree(&[("dev.yml", dev)]);
        change_b(&dir);
        swap(&dir, "environments", out.path());
        let store = MemoryStore::new();
        let done = match rename {
            true => c.rename_environment("dev", "live", &store),
            false => c.delete_environment("dev", &store),
        };
        let error = done.expect_err("refused").to_string();
        assert!(error.contains("changed on disk, so nothing"), "{error}");
        takes(&dir, &mut c, &b_changed());
    }
}

#[test]
fn a_delete_that_reads_its_folder_first_keeps_what_it_found() {
    let (dir, mut c) = tree();
    change_b(&dir);
    item_ops::trash_item_logged(&mut c, "a.yml", &Bin(true), None).expect("trashes");
    takes(&dir, &mut c, &b_changed());
}

/// A folder swapped for a link to one that holds only `other.yml`.
fn swap_t(dir: &TempDir) -> TempDir {
    let out = TempDir::new().expect("tempdir");
    fs::write(out.path().join("other.yml"), request("other", 1)).expect("write");
    swap(dir, "t", out.path());
    out
}

#[test]
fn a_logged_delete_never_reads_through_a_swapped_folder() {
    let (dir, mut c) = tree();
    let _out = swap_t(&dir);
    let err = item_ops::trash_item_logged(&mut c, "t/x.yml", &Bin(true), None);
    let err = err.expect_err("refused").to_string();
    assert!(err.contains("changed on disk"), "{err}");
    takes(&dir, &mut c, &one("t", Removed, Folder));
}

#[test]
fn a_logged_restore_never_reads_through_a_swapped_folder() {
    let (dir, mut c) = tree();
    let logs = TempDir::new().expect("tempdir");
    let log = TrashLog::new(logs.path());
    item_ops::trash_item_logged(&mut c, "t/x.yml", &Bin(true), Some(&log)).expect("trashes");
    let _out = swap_t(&dir);
    let err = item_ops::restore_last_trashed(&mut c, &Bin(true), &log);
    let err = err.expect_err("refused").to_string();
    assert!(err.contains("changed on disk"), "{err}");
    takes(&dir, &mut c, &one("t", Removed, Folder));
}

/// A trash that puts the item back and then fails.
#[derive(Debug)]
struct FailsLate;

impl Trash for FailsLate {
    fn available(&self) -> bool {
        true
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        Bin(true).trash(path)
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        Bin(true).restore(handle)?;
        Err(TrashError::Failed("late".into()))
    }
}

#[test]
fn a_restore_that_fails_after_the_item_is_back_keeps_it_as_a_change() {
    let (dir, mut c) = tree();
    let trashed = c.trash(&ip("a.yml"), &FailsLate).expect("trashes");
    let err = c.restore_trashed(&trashed, &FailsLate).expect_err("fails");
    assert!(matches!(err, TreeError::Trash { .. }), "{err:?}");
    assert!(c.request(&ip("a.yml")).is_some(), "in the tree");
    takes(&dir, &mut c, &one("a.yml", Added, Request));
}

#[test]
fn a_restored_item_is_a_kept_change() {
    let (dir, mut c) = tree();
    let trashed = c.trash(&ip("a.yml"), &Bin(true)).expect("trashes");
    let back = c.restore_trashed(&trashed, &Bin(true)).expect("restores");
    assert_eq!(back.renumber_failure(), None);
    takes(&dir, &mut c, &one("a.yml", Added, Request));
}

#[test]
fn a_replace_that_could_not_save_keeps_what_it_loaded_instead() {
    let (dir, mut c) = tree();
    change_b(&dir);
    let done = c.replace("x.test", "y.test", &Default::default(), ReplaceScope::all());
    let report = done.expect("replaces");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    takes(&dir, &mut c, &b_changed());
}

/// The caller of a revert asked for that file's text, so only other files are news to it.
#[test]
fn a_revert_keeps_only_what_it_found_in_other_files() {
    let (dir, mut c) = tree();
    c.request_mut(&ip("b.yml")).expect("b").set_method("POST");
    change_b(&dir);
    c.revert(&dir.path().join("b.yml")).expect("reverts");
    takes(&dir, &mut c, &Vec::new());

    let mut c = Collection::open_with(
        dir.path(),
        &OpenOptions::new().ignore(IgnorePolicy::BrunoApp),
    )
    .expect("opens");
    let ignored = format!("{ROOT}extensions:\n  bruno:\n    ignore:\n      - b.yml\n");
    write(&dir, "opencollection.yml", &ignored);
    c.revert(&dir.path().join("opencollection.yml"))
        .expect("reverts");
    takes(&dir, &mut c, &one("b.yml", Removed, Request));
}

/// The change an adoption returns stands for its file; a refused one returns none.
#[test]
fn an_adoption_keeps_what_it_found_only_when_it_is_refused() {
    let (dir, mut c) = tree();
    change_b(&dir);
    let copy = request("b", 1).replace("GET", "PUT");
    c.adopt_conflict_copy(&ip("b.yml"), copy.as_bytes())
        .expect("adopts");
    takes(&dir, &mut c, &Vec::new());

    let (dir, mut c) = tree();
    write(&dir, "b.yml", &item("app", "b", 1));
    c.adopt_conflict_copy(&ip("b.yml"), copy.as_bytes())
        .expect_err("another type now");
    let expected = [one("b.yml", Removed, Request), one("b.yml", Added, Opaque)];
    takes(&dir, &mut c, &expected.concat());
}

#[test]
fn a_replace_in_a_file_that_is_gone_drops_the_half_made_edit() {
    let (dir, mut c) = tree();
    fs::remove_file(dir.path().join("b.yml")).expect("rm");
    let done = c.replace("x.test", "y.test", &Default::default(), ReplaceScope::all());
    assert_eq!(done.expect("replaces").failed.len(), 1);
    assert!(c.request(&ip("b.yml")).is_none());
    takes(&dir, &mut c, &one("b.yml", Removed, Request));
}
