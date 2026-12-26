//! An environment is deleted or renamed only where it was read, and a rename settles the file
//! before it writes the name or moves a secret.

use crate::common::write_tree;
use crate::tree_support;

use apinata_core::{
    ChangeKind, Collection, EnvError, GlobalEnvironments, MemoryStore, SaveError, SecretStore,
};
use std::fs;
use std::path::Path;
use tempfile::TempDir;
use tree_support::{ROOT, link, listing};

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
