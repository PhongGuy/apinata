//! The permanent delete the app offers once the Recycle Bin refused an item: it removes exactly
//! what the user was shown, and says so when only part of a folder went.

use crate::tree_support;

use apinata_core::{Collection, ItemPath, TreeError};
use std::fs;
use tempfile::TempDir;
use tree_support::{BROKEN, ROOT, disk_seq, exists, folder, ip, open, request};

fn tree() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("b.yml", &request("b", 2)),
        ("c.yml", &request("c", 3)),
        ("bad.yml", BROKEN),
        ("f/folder.yml", &folder("f", 4)),
        ("f/x.yml", &request("x", 1)),
        ("f/g/folder.yml", &folder("g", 1)),
        ("f/g/y.yml", &request("y", 1)),
    ])
}

#[track_caller]
fn assert_changed(result: Result<(), TreeError>) {
    let err = result.expect_err("refused");
    assert!(matches!(err, TreeError::ChangedOnDisk { .. }), "{err:?}");
}

#[test]
fn a_file_goes_and_its_siblings_are_renumbered() {
    let (dir, mut c) = tree();
    c.delete_for_good(&ip("b.yml"), false).expect("deletes");
    assert!(!exists(&dir, "b.yml") && c.request(&ip("b.yml")).is_none());
    assert_eq!(disk_seq(&dir, "c.yml"), Some(2));
    c.delete_for_good(&ip("bad.yml"), false)
        .expect("one that failed to load goes too");
    assert!(!exists(&dir, "bad.yml"));
    assert!(exists(&dir, "a.yml") && exists(&dir, "f/x.yml"));
}

#[test]
fn a_folder_goes_with_everything_inside() {
    let (dir, mut c) = tree();
    c.delete_for_good(&ip("f"), true).expect("deletes");
    assert!(!exists(&dir, "f") && c.folder(&ip("f")).is_none());
    assert!(exists(&dir, "a.yml"));
}

#[test]
fn a_kind_other_than_the_one_shown_deletes_nothing() {
    let (dir, mut c) = tree();
    assert_changed(c.delete_for_good(&ip("f"), false));
    assert_changed(c.delete_for_good(&ip("a.yml"), true));
    assert!(exists(&dir, "f/x.yml") && exists(&dir, "a.yml"));
}

#[test]
fn a_file_or_a_folder_swapped_for_a_link_deletes_nothing() {
    for (rel, is_folder) in [("a.yml", false), ("f", true)] {
        let (dir, mut c) = tree();
        let out = TempDir::new().expect("tempdir");
        let target = out.path().join("target");
        fs::rename(dir.path().join(rel), &target).expect("moves out");
        let at = dir.path().join(rel);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &at).expect("symlink");
        #[cfg(windows)]
        if is_folder {
            std::os::windows::fs::symlink_dir(&target, &at).expect("symlink");
        } else {
            std::os::windows::fs::symlink_file(&target, &at).expect("symlink");
        }
        assert_changed(c.delete_for_good(&ip(rel), is_folder));
        assert!(fs::symlink_metadata(&at).is_ok(), "the link itself stays");
        assert!(target.exists() && (!is_folder || target.join("x.yml").exists()));
    }
}

#[test]
fn an_item_already_gone_leaves_its_siblings_alone() {
    let (dir, mut c) = tree();
    fs::remove_file(dir.path().join("a.yml")).expect("rm");
    let err = c
        .delete_for_good(&ip("a.yml"), false)
        .expect_err("not there");
    assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
    assert_eq!(disk_seq(&dir, "b.yml"), Some(2));
    // A folder that is gone was not deleted in part either.
    fs::remove_dir_all(dir.path().join("f")).expect("rm");
    let err = c.delete_for_good(&ip("f"), true).expect_err("not there");
    assert!(!matches!(err, TreeError::PartlyDeleted { .. }), "{err:?}");
}

#[test]
fn the_root_and_an_unknown_item_are_refused() {
    let (dir, mut c) = tree();
    let root = c.delete_for_good(&ItemPath::root(), true);
    assert!(
        matches!(root, Err(TreeError::InvalidMove { .. })),
        "{root:?}"
    );
    let unknown = c.delete_for_good(&ip("no.yml"), false);
    assert!(
        matches!(unknown, Err(TreeError::NotFound { .. })),
        "{unknown:?}"
    );
    assert!(exists(&dir, "a.yml") && exists(&dir, "f/x.yml"));
}

#[cfg(unix)]
mod partway {
    use super::*;
    use crate::common::ModeGuard;

    /// Whether this user can write into a read-only folder, as root can; the failures below
    /// cannot be staged then.
    fn unrestricted() -> bool {
        let dir = TempDir::new().expect("tempdir");
        let _locked = ModeGuard::set(dir.path(), 0o555);
        let free = fs::write(dir.path().join("probe"), "").is_ok();
        if free {
            eprintln!("skipped: permissions are not enforced for this user");
        }
        free
    }

    #[test]
    fn a_folder_that_stops_partway_says_so() {
        if unrestricted() {
            return;
        }
        // `p` is read-only, so the contents of `p/f` go but `p/f` itself cannot.
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("p/folder.yml", &folder("p", 1)),
            ("p/f/folder.yml", &folder("f", 1)),
            ("p/f/x.yml", &request("x", 1)),
        ]);
        let _locked = ModeGuard::set(dir.path().join("p"), 0o555);
        let err = c.delete_for_good(&ip("p/f"), true).expect_err("stops");
        assert!(matches!(err, TreeError::PartlyDeleted { .. }), "{err:?}");
        let text = err.to_string();
        assert!(text.starts_with("only part of it was deleted: "), "{text}");
        assert!(exists(&dir, "p/f") && !exists(&dir, "p/f/x.yml"));
    }

    // 0o555 lists but deletes nothing, 0o000 cannot be read, 0o444 lists names and no more.
    #[test]
    fn a_folder_that_lost_nothing_is_not_called_partly_deleted() {
        if unrestricted() {
            return;
        }
        for mode in [0o555, 0o000, 0o444] {
            // No folder inside: one could still be emptied, which would be a loss.
            let (dir, mut c) = open(&[
                ("opencollection.yml", ROOT),
                ("f/folder.yml", &folder("f", 1)),
                ("f/x.yml", &request("x", 1)),
            ]);
            let locked = ModeGuard::set(dir.path().join("f"), mode);
            let err = c.delete_for_good(&ip("f"), true).expect_err("refused");
            assert!(
                !matches!(err, TreeError::PartlyDeleted { .. }),
                "{mode:o}: {err:?}"
            );
            locked.restore();
            for rel in ["f/x.yml", "f/folder.yml"] {
                assert!(exists(&dir, rel), "{mode:o}: {rel}");
            }
        }
    }

    // The order files go in is the system's, so the text must match whatever happened.
    #[test]
    fn an_unreadable_folder_inside_does_not_hide_or_invent_a_loss() {
        if unrestricted() {
            return;
        }
        let (dir, mut c) = tree();
        let _locked = ModeGuard::set(dir.path().join("f/g"), 0o000);
        let err = c.delete_for_good(&ip("f"), true).expect_err("stops");
        let lost = !exists(&dir, "f/x.yml") || !exists(&dir, "f/folder.yml");
        let partly = matches!(err, TreeError::PartlyDeleted { .. });
        assert_eq!(partly, lost, "{err:?}");
    }
}
