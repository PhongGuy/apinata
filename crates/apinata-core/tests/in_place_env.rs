//! An environment is deleted or renamed only where it was read, and a rename settles the file
//! before it writes the name or moves a secret.

#[cfg(windows)]
use crate::common::caseless_store::CaselessStore;
use crate::common::write_tree;
use crate::tree_support;

use apinata_core::{
    ChangeKind, Collection, EnvError, GlobalEnvironments, MemoryStore, SaveError, SecretStore,
};
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tree_support::{ROOT, ignores_case, link, listing, respell};

const STAGING: &str = "name: staging\nvariables:\n  - secret: true\n    name: token\n";
const OTHERS: &str = "name: staging\nvariables:\n  - name: host\n    value: theirs\n";
const DELETED: &str = "environment `staging` changed on disk, so nothing was deleted";
const RENAMED: &str = "environment `staging` changed on disk, so nothing was renamed";

/// A collection whose environment `staging` has a stored secret `token`.
fn staging() -> (TempDir, Collection, MemoryStore) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/staging.yml", STAGING),
    ]);
    let c = Collection::open(dir.path()).expect("opens");
    let store = MemoryStore::new();
    put(&store, &c, "staging", "token");
    (dir, c, store)
}

fn put(store: &dyn SecretStore, c: &Collection, env: &str, var: &str) {
    store.set(&c.secret_key(env, var), "s3cret").expect("sets");
}

fn stored(store: &dyn SecretStore, c: &Collection, env: &str, var: &str) -> bool {
    let value = store.get(&c.secret_key(env, var)).expect("gets");
    value.is_some()
}

fn outside(text: &str) -> TempDir {
    write_tree(&[("staging.yml", text)])
}

/// Puts a link to `target` in the place of the folder `environments`.
fn swap(dir: &TempDir, target: &Path) {
    let at = dir.path().join("environments");
    fs::remove_dir_all(&at).expect("rm");
    link(target, &at);
}

#[test]
fn a_delete_behind_a_swapped_folder_is_refused_once_and_then_acts_on_what_is_shown() {
    // The same bytes behind the link look as if nothing had changed.
    for text in [OTHERS, STAGING] {
        let ((dir, mut c, store), out) = (staging(), outside(text));
        swap(&dir, out.path());
        let refused = c.delete_environment("staging", &store);
        assert_eq!(listing(out.path()), [("staging.yml".into(), text.into())]);
        assert_eq!(refused.expect_err("refused").to_string(), DELETED);
        assert!(stored(&store, &c, "staging", "token"), "the secret stays");
        // The list was read again, so it shows the file behind the link now.
        c.delete_environment("staging", &store).expect("deletes");
        assert!(listing(out.path()).is_empty());
    }
}

#[test]
fn a_rename_behind_a_swapped_folder_is_refused_once() {
    for text in [OTHERS, STAGING] {
        let ((dir, mut c, store), out) = (staging(), outside(text));
        swap(&dir, out.path());
        let refused = c.rename_environment("staging", "live", &store);
        assert_eq!(listing(out.path()), [("staging.yml".into(), text.into())]);
        assert_eq!(refused.expect_err("refused").to_string(), RENAMED);
        assert!(stored(&store, &c, "staging", "token"), "the secret stays");
        let warnings = c.rename_environment("staging", "live", &store);
        assert_eq!(warnings.expect("renames"), []);
        assert!(out.path().join("live.yml").exists());
    }
}

#[test]
fn a_folder_linked_from_the_start_keeps_working() {
    let (root, out) = (
        write_tree(&[("opencollection.yml", ROOT)]),
        outside(STAGING),
    );
    link(out.path(), &root.path().join("environments"));
    let mut c = Collection::open(root.path()).expect("opens");
    let store = MemoryStore::new();
    c.rename_environment("staging", "live", &store)
        .expect("renames");
    assert!(out.path().join("live.yml").exists());
    c.create_environment("extra", &store).expect("creates");
    for name in ["live", "extra"] {
        c.delete_environment(name, &store).expect("deletes");
    }
    assert!(listing(out.path()).is_empty());

    // The user's folder of global environments may be a link as well.
    let (home, out) = (TempDir::new().expect("tempdir"), outside(STAGING));
    let via = home.path().join("global-environments");
    link(out.path(), &via);
    let mut globals = GlobalEnvironments::open(&via).expect("opens");
    globals
        .rename_environment("staging", "live", &store)
        .expect("renames");
    globals.delete_environment("live", &store).expect("deletes");
    assert!(listing(out.path()).is_empty());
}

#[test]
fn a_file_swapped_for_a_link_is_refused_until_the_link_is_gone() {
    let ((dir, mut c, store), out) = (staging(), outside(STAGING));
    let at = dir.path().join("environments/staging.yml");
    fs::remove_file(&at).expect("rm");
    link(&out.path().join("staging.yml"), &at);
    for _ in 0..2 {
        let deleted = c.delete_environment("staging", &store);
        assert_eq!(deleted.expect_err("refused").to_string(), DELETED);
        let renamed = c.rename_environment("staging", "live", &store);
        assert_eq!(renamed.expect_err("refused").to_string(), RENAMED);
    }
    assert!(fs::symlink_metadata(&at).is_ok_and(|m| m.is_symlink()));
    assert!(stored(&store, &c, "staging", "token"));
    fs::remove_file(&at).expect("rm the link");
    fs::write(&at, STAGING).expect("write");
    c.delete_environment("staging", &store).expect("deletes");
    assert!(!stored(&store, &c, "staging", "token"));
}

#[test]
fn a_folder_that_is_gone_fails_as_before_and_a_dangling_link_is_refused() {
    let (dir, mut c, store) = staging();
    fs::remove_dir_all(dir.path().join("environments")).expect("rm");
    let err = c.delete_environment("staging", &store);
    let err = err.expect_err("there is nothing to delete");
    assert!(
        matches!(err, EnvError::Save(SaveError::Io { .. })),
        "{err:?}"
    );

    let (dir, mut c, store) = staging();
    swap(&dir, &dir.path().join("nowhere"));
    let err = c.delete_environment("staging", &store);
    assert_eq!(err.expect_err("refused").to_string(), DELETED);
    assert!(stored(&store, &c, "staging", "token"));
}

#[test]
fn a_folder_replaced_by_a_file_is_refused_and_the_list_is_read_again() {
    for rename in [false, true] {
        let (dir, mut c, store) = staging();
        c.create_environment("other", &store).expect("creates");
        let at = dir.path().join("environments");
        fs::remove_dir_all(&at).expect("rm");
        fs::write(&at, "a file").expect("write");
        let (err, text) = match rename {
            true => (c.rename_environment("staging", "live", &store), RENAMED),
            false => (c.delete_environment("staging", &store), DELETED),
        };
        assert_eq!(err.expect_err("refused").to_string(), text);
        assert_eq!(fs::read_to_string(&at).expect("read"), "a file");
        assert!(stored(&store, &c, "staging", "token"), "the secret stays");
        assert!(c.environments().is_empty(), "nothing is there to show");
        let found: Vec<_> = (c.take_changes().into_iter())
            .map(|change| (change.path, change.kind))
            .collect();
        let gone = ["other.yml", "staging.yml"].map(|name| (at.join(name), ChangeKind::Removed));
        assert_eq!(found, gone);
    }
}

/// `staging` with an unsaved colour, its file gone and noticed.
fn gone_with_edits(text: &str) -> (TempDir, Collection, MemoryStore) {
    let (dir, mut c, store) = staging();
    let at = dir.path().join("environments/staging.yml");
    fs::write(&at, text).expect("write");
    c.reload();
    let env = c.environment_mut("staging").expect("loaded");
    env.set_color(Some("#ff0000".into()));
    fs::remove_dir_all(dir.path().join("environments")).expect("rm");
    c.reload();
    (dir, c, store)
}

#[test]
fn renaming_an_environment_whose_file_is_gone_saves_its_draft_there() {
    // The second one holds the new name already.
    for text in [STAGING.to_owned(), STAGING.replace("staging", "live")] {
        for linked in [false, true] {
            let (dir, mut c, store) = gone_with_edits(&text);
            let out = TempDir::new().expect("tempdir");
            if linked {
                link(out.path(), &dir.path().join("environments"));
            }
            let warnings = c.rename_environment("staging", "live", &store);
            assert_eq!(warnings.expect("renames"), []);
            let made = fs::read_to_string(dir.path().join("environments/live.yml"));
            let made = made.expect("the new file");
            assert!(
                made.contains("name: live") && made.contains("#ff0000"),
                "{made}"
            );
            assert!(!c.environment("live").expect("listed").is_dirty());
            assert!(stored(&store, &c, "live", "token"));
            assert!(!stored(&store, &c, "staging", "token"));
            // It was made in that folder, so it is in place there.
            c.delete_environment("live", &store).expect("deletes");
        }
    }
}

#[test]
fn a_gone_file_that_came_back_is_a_conflict_and_keeps_its_secrets() {
    let (dir, mut c, store) = gone_with_edits(STAGING);
    fs::create_dir(dir.path().join("environments")).expect("mkdir");
    let at = dir.path().join("environments/staging.yml");
    fs::write(&at, OTHERS).expect("write");
    let err = c.rename_environment("staging", "live", &store);
    let err = err.expect_err("a conflict");
    assert!(
        matches!(&err, EnvError::Save(SaveError::Conflict { path }) if *path == at),
        "{err:?}"
    );
    assert_eq!(fs::read_to_string(&at).expect("read"), OTHERS);
    assert!(!dir.path().join("environments/live.yml").exists());
    assert!(stored(&store, &c, "staging", "token"));
    assert!(c.environment("staging").expect("listed").is_dirty());
}

#[test]
fn a_gone_file_whose_new_name_the_disk_refuses_leaves_the_draft_as_it_was() {
    let (dir, mut c, store) = gone_with_edits(STAGING);
    let err = c.rename_environment("staging", &"x".repeat(255), &store);
    assert!(
        matches!(err, Err(EnvError::Save(SaveError::Io { .. }))),
        "{err:?}"
    );
    assert!(!dir.path().join("environments").exists(), "no folder stays");
    let env = c.environment("staging").expect("listed");
    assert_eq!(env.path(), dir.path().join("environments/staging.yml"));
    assert!(env.is_dirty() && env.color().as_deref() == Some("#ff0000"));
    assert!(stored(&store, &c, "staging", "token"));
}

#[test]
fn a_rename_the_disk_refuses_leaves_the_file_and_the_unsaved_edits_alone() {
    let (dir, mut c, store) = staging();
    let env = c.environment_mut("staging").expect("loaded");
    env.set_color(Some("#ff0000".into()));
    // A valid name whose file name is longer than the file system takes.
    let err = c.rename_environment("staging", &"x".repeat(255), &store);
    assert!(
        matches!(err, Err(EnvError::Save(SaveError::Io { .. }))),
        "{err:?}"
    );
    let at = dir.path().join("environments/staging.yml");
    assert_eq!(fs::read_to_string(&at).expect("read"), STAGING);
    let env = c.environment("staging").expect("listed");
    assert!(env.is_dirty(), "the edit is still unsaved");
    assert!(stored(&store, &c, "staging", "token"));
}

#[test]
fn a_rename_onto_a_dangling_link_is_refused() {
    let (dir, mut c, store) = staging();
    let at = dir.path().join("environments/live.yml");
    link(Path::new("nowhere.yml"), &at);
    let err = c.rename_environment("staging", "live", &store);
    assert!(matches!(err, Err(EnvError::Exists { .. })), "{err:?}");
    assert!(fs::symlink_metadata(&at).is_ok_and(|m| m.is_symlink()));
}

// Windows finds `staging.yml` under `Staging.yml` too, and one entry holds both secrets there.
#[cfg(windows)]
#[test]
fn another_case_of_its_own_name_is_no_clash() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/staging.yml", STAGING),
    ]);
    let mut c = Collection::open(dir.path()).expect("opens");
    let store = CaselessStore::new();
    put(&store, &c, "staging", "token");
    let warnings = c.rename_environment("staging", "Staging", &store);
    assert_eq!(warnings.expect("renames"), []);
    let names: Vec<_> = fs::read_dir(dir.path().join("environments"))
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["Staging.yml"]);
    assert!(stored(&store, &c, "Staging", "token"));
}

// Where names ignore case, `staging` still finds the file another program named `Staging.yml`.
#[test]
fn a_file_whose_name_changed_its_case_is_not_deleted_or_renamed_as_the_old_one() {
    for kept in [false, true] {
        for rename in [false, true] {
            let (dir, mut c, store) = staging();
            if !ignores_case(&dir) {
                return;
            }
            if kept {
                let env = c.environment_mut("staging").expect("loaded");
                env.set_color(Some("#ff0000".into()));
            }
            respell(&dir, "environments/staging.yml", "environments/Staging.yml");
            if kept {
                c.reload();
            }
            let before = listing(dir.path());
            let (result, text) = match rename {
                true => (c.rename_environment("staging", "live", &store), RENAMED),
                false => (c.delete_environment("staging", &store), DELETED),
            };
            let err = result.expect_err("refused");
            assert_eq!(
                listing(dir.path()),
                before,
                "kept: {kept}, rename: {rename}"
            );
            assert!(stored(&store, &c, "staging", "token"), "the secret stays");
            let names: Vec<_> = c.environments().iter().map(|e| e.name()).collect();
            if !kept {
                assert_eq!(err.to_string(), text);
                assert_eq!(names, ["Staging"], "the list was read again");
                continue;
            }
            assert_eq!(names, ["Staging", "staging"], "the edits are kept");
            assert!(c.environment("staging").expect("listed").is_dirty());
            let old = dir.path().join("environments/staging.yml");
            c.revert(&old).expect("reverts");
            assert!(c.environment("staging").is_none());
            assert_eq!(listing(dir.path()), before);
        }
    }
}

#[test]
fn a_global_environment_whose_name_changed_its_case_is_refused_too() {
    let (home, store) = (
        write_tree(&[("opencollection.yml", ROOT)]),
        MemoryStore::new(),
    );
    if !ignores_case(&home) {
        return;
    }
    let at = home.path().join("globals");
    fs::create_dir(&at).expect("mkdir");
    fs::write(at.join("staging.yml"), STAGING).expect("write");
    let mut globals = GlobalEnvironments::open(&at).expect("opens");
    respell(&home, "globals/staging.yml", "globals/Staging.yml");
    let before = listing(home.path());
    let err = globals.delete_environment("staging", &store);
    assert!(
        matches!(err, Err(EnvError::ChangedOnDisk { .. })),
        "{err:?}"
    );
    let err = globals.rename_environment("staging", "live", &store);
    assert!(
        matches!(err, Err(EnvError::ChangedOnDisk { .. })),
        "{err:?}"
    );
    assert_eq!(listing(home.path()), before);
}

// A folder that can't be listed can't say what its files are called.
#[cfg(unix)]
#[test]
fn nothing_is_deleted_from_an_environment_folder_that_cannot_be_listed() {
    let (dir, mut c, store) = staging();
    let at = dir.path().join("environments");
    let guard = crate::common::ModeGuard::set(&at, 0o300);
    if fs::read_dir(&at).is_ok() {
        return; // running as root: permissions do not block reads
    }
    let err = c
        .delete_environment("staging", &store)
        .expect_err("refused");
    assert!(
        matches!(&err, EnvError::Save(SaveError::Io { path, .. }) if *path == at),
        "{err:?}"
    );
    guard.restore();
    assert!(at.join("staging.yml").exists());
    c.delete_environment("staging", &store).expect("deletes");
}
