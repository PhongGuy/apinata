//! An environment is deleted, renamed or written only where it was read and under the name its
//! folder lists, and a rename settles the file before it writes the name or moves a secret.

#[cfg(windows)]
use crate::common::caseless_store::CaselessStore;
use crate::common::write_tree;
use crate::tree_support;

use apinata_core::import::{
    CollectionOptions, ImportedRequest, ImportedSecret, parse_collections, place_items,
    store_request_secrets,
};
use apinata_core::{
    ChangeKind, Collection, DiskState, EnvError, EnvWarning, GlobalEnvironments, IgnorePolicy,
    ItemPath, MemoryStore, OpenOptions, SaveError, SecretName, SecretStore,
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
    let key = globals.secret_key("staging", "token");
    store.set(&key, "s3cret").expect("sets");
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
    assert_eq!(store.get(&key).expect("gets").as_deref(), Some("s3cret"));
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

const TWO_KINDS: &str = "name: staging\nvariables:\n  - secret: true\n    name: token\n  - name: host\n    value: mine\n";
const SAVED: &str = "environment `staging` changed on disk, so nothing was saved";

/// `TWO_KINDS` as `staging`, beside a `base` it can extend, in the folder `at`.
fn two_kinds(at: &str) -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        (&format!("{at}/base.yml"), "name: base\n"),
        (&format!("{at}/staging.yml"), TWO_KINDS),
    ])
}

type Write<T> = fn(&mut T, &dyn SecretStore) -> Result<(), EnvError>;

/// Every call that writes the file of `staging` or stores a value for it, by name.
macro_rules! writes {
    ($ty:ty) => {{
        let all: [(&str, Write<$ty>); 7] = [
            ("a value", |e, s| {
                e.set_secret_value("staging", "token", "typed", s)
            }),
            ("a new secret", |e, s| {
                e.set_secret_value("staging", "extra", "typed", s)
            }),
            ("to plain", |e, s| {
                e.set_variable_secret("staging", "token", false, s)
                    .map(drop)
            }),
            ("to secret", |e, s| {
                e.set_variable_secret("staging", "host", true, s).map(drop)
            }),
            ("text", |e, _| {
                e.set_variable_text("staging", "host", "new").map(drop)
            }),
            ("removal", |e, s| {
                e.remove_variable("staging", "token", true, s).map(drop)
            }),
            ("extends", |e, _| {
                e.set_environment_extends("staging", Some("base"))
            }),
        ];
        all
    }};
}

/// What `store` holds for `c`, by environment and variable.
fn held(store: &MemoryStore, c: &Collection) -> Vec<(String, String, String)> {
    let root = c.secret_key("", "").collection;
    let mut found: Vec<_> = (store.list(&root).expect("lists").into_iter())
        .map(|key| {
            let value = store.get(&key).expect("gets").expect("listed");
            (key.environment, key.variable, value)
        })
        .collect();
    found.sort();
    found
}

fn names(c: &Collection) -> Vec<&str> {
    c.environments().iter().map(|e| e.name()).collect()
}

#[test]
fn nothing_is_stored_or_written_through_a_name_that_changed_its_case() {
    let mut accepted = Vec::new();
    for kept in [false, true] {
        for (what, write) in writes!(Collection) {
            let dir = two_kinds("environments");
            if !ignores_case(&dir) {
                return;
            }
            let mut c = Collection::open(dir.path()).expect("opens");
            let store = MemoryStore::new();
            put(&store, &c, "staging", "token");
            if kept {
                let env = c.environment_mut("staging").expect("loaded");
                env.set_color(Some("#ff0000".into()));
            }
            respell(&dir, "environments/staging.yml", "environments/Staging.yml");
            if kept {
                c.reload();
            }
            let before = (listing(dir.path()), held(&store, &c));
            let loaded = c.environment("staging").expect("listed").variables();
            let Err(err) = write(&mut c, &store) else {
                accepted.push(what);
                continue;
            };
            assert_eq!(err.to_string(), SAVED, "{what}");
            let after = (listing(dir.path()), held(&store, &c));
            assert_eq!(after, before, "{what}, kept: {kept}");
            if kept {
                assert_eq!(names(&c), ["base", "Staging", "staging"], "{what}");
                let env = c.environment("staging").expect("listed");
                assert_eq!(env.variables(), loaded, "{what}");
                assert_eq!(env.extends(), None, "{what}");
                assert_eq!(env.color().as_deref(), Some("#ff0000"), "{what}");
            } else {
                assert_eq!(names(&c), ["base", "Staging"], "{what}: read again");
            }
            let real = c.environment("Staging").expect("listed");
            assert_eq!((real.variables(), real.is_dirty()), (loaded, false));
        }
    }
    assert_eq!(accepted, [""; 0]);
}

#[test]
fn nothing_is_stored_or_written_for_a_global_environment_whose_name_changed_its_case() {
    let mut accepted = Vec::new();
    for (what, write) in writes!(GlobalEnvironments) {
        let dir = two_kinds("globals");
        if !ignores_case(&dir) {
            return;
        }
        let at = dir.path().join("globals");
        let mut globals = GlobalEnvironments::open(&at).expect("opens");
        let store = MemoryStore::new();
        let key = globals.secret_key("staging", "token");
        store.set(&key, "s3cret").expect("sets");
        respell(&dir, "globals/staging.yml", "globals/Staging.yml");
        let before = listing(dir.path());
        let loaded = globals.environment("staging").expect("listed").variables();
        let Err(err) = write(&mut globals, &store) else {
            accepted.push(what);
            continue;
        };
        assert_eq!(err.to_string(), SAVED, "{what}");
        assert_eq!(listing(dir.path()), before, "{what}");
        let keys = store.list(&key.collection).expect("lists");
        assert_eq!(keys, std::slice::from_ref(&key), "{what}");
        assert_eq!(store.get(&key).expect("gets").as_deref(), Some("s3cret"));
        let env = globals.environment("staging").expect("listed");
        assert_eq!((env.variables(), env.is_dirty()), (loaded, false), "{what}");
    }
    assert_eq!(accepted, [""; 0]);
}

// A file that is gone has no other name, so its draft takes values as it always did.
#[test]
fn an_environment_whose_file_is_gone_still_takes_values() {
    for noticed in [false, true] {
        for (what, write) in writes!(Collection) {
            let dir = two_kinds("environments");
            let mut c = Collection::open(dir.path()).expect("opens");
            let store = MemoryStore::new();
            put(&store, &c, "staging", "token");
            let at = dir.path().join("environments/staging.yml");
            if noticed {
                let env = c.environment_mut("staging").expect("loaded");
                env.set_color(Some("#ff0000".into()));
            }
            fs::remove_file(&at).expect("rm");
            if noticed {
                c.reload();
                let env = c.environment("staging").expect("kept");
                assert_eq!(env.disk_state(), DiskState::Removed);
            }
            let result = write(&mut c, &store);
            let mut values = vec![("staging", "token", "s3cret")];
            match (noticed, what) {
                // Only the store takes this one.
                (_, "a value") => values = vec![("staging", "token", "typed")],
                (false, _) => {
                    let err = result.expect_err(what);
                    let missing = matches!(&err, EnvError::Save(SaveError::Io { path, .. })
                        if *path == at);
                    assert!(missing, "{what}: {err:?}");
                    assert_eq!(held(&store, &c), owned(&values), "{what}");
                    assert!(!at.exists(), "{what}");
                    continue;
                }
                (true, "a new secret") => values.insert(0, ("staging", "extra", "typed")),
                (true, "to secret") => values.insert(0, ("staging", "host", "mine")),
                (true, "to plain" | "removal") => values.clear(),
                _ => {}
            }
            result.expect(what);
            assert_eq!(held(&store, &c), owned(&values), "{what}");
            assert_eq!(at.exists(), what != "a value", "{what}");
        }
    }
}

fn owned(values: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
    let all = values.iter();
    all.map(|&(env, var, value)| (env.into(), var.into(), value.into()))
        .collect()
}

#[test]
fn an_imported_secret_is_not_kept_under_a_name_that_changed_its_case() {
    for prefer in [None, Some("staging")] {
        let (dir, mut c, store) = staging();
        if !ignores_case(&dir) {
            return;
        }
        respell(&dir, "environments/staging.yml", "environments/Staging.yml");
        let before = (listing(dir.path()), held(&store, &c));
        let mut request = ImportedRequest::new("GET", "");
        request.secrets = vec![ImportedSecret::new("api_key", "typed", "auth")];
        let mut notes = Vec::new();
        store_request_secrets(&mut c, &request, prefer, &store, &mut notes);
        assert_eq!((listing(dir.path()), held(&store, &c)), before);
        let [note] = notes.as_slice() else {
            panic!("{notes:?}")
        };
        let text = format!("the secret `api_key` was not stored ({SAVED})");
        assert_eq!(note.detail, text);
        assert_eq!(names(&c), ["Staging"], "the list was read again");
    }
}

// The kept row sorts before the environment its file is now, which must not lose its value to it.
#[test]
fn an_import_leaves_a_kept_name_out_and_says_so() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/Prod.yml", "name: Prod\n"),
    ]);
    if !ignores_case(&dir) {
        return;
    }
    let mut c = Collection::open(dir.path()).expect("opens");
    let store = MemoryStore::new();
    let env = c.environment_mut("Prod").expect("loaded");
    env.set_color(Some("#ff0000".into()));
    respell(&dir, "environments/Prod.yml", "environments/prod.yml");
    let input = crate::import_secrets::postman(
        r#"{"name":"one","request":{"method":"GET","url":"https://x.test/1",
        "auth":{"type":"bearer","bearer":[{"key":"token","value":"tok-one-s3cret"}]}}}"#,
    );
    let options = CollectionOptions::default();
    let bundles = parse_collections(None, input.as_bytes(), &options).expect("parses");
    let placed = place_items(&mut c, &ItemPath::root(), &bundles[0], &store).expect("places");
    assert_eq!(names(&c), ["Prod", "prod"]);
    let missed = [("Prod".to_owned(), "one_token".to_owned())];
    assert_eq!(placed.report.secrets_to_enter, missed);
    let told = placed.report.notes.iter().map(|n| n.detail.as_str());
    let why = "environment `Prod` changed on disk, so nothing was saved";
    assert_eq!(told.filter(|text| text.contains(why)).count(), 1);
    let kept = owned(&[("prod", "one_token", "tok-one-s3cret")]);
    assert_eq!(held(&store, &c), kept);
    let row = c.environment("Prod").expect("kept");
    assert_eq!((row.variables().len(), row.is_dirty()), (0, true));
    assert_eq!(c.environment("prod").expect("read").variables().len(), 1);
    let preset = c.file().presets().default_environment().to_owned();
    assert_eq!(preset, "prod", "a name the folder lists");
}

#[test]
fn a_renamed_secret_is_not_moved_to_a_name_that_changed_its_case() {
    let (dir, mut c, store) = staging();
    if !ignores_case(&dir) {
        return;
    }
    store.delete(&c.secret_key("staging", "token")).expect("rm");
    put(&store, &c, "old", "token");
    respell(&dir, "environments/staging.yml", "environments/Staging.yml");
    let from = SecretName::new("old", "token");
    let moved = c.move_renamed_secret(&from, &SecretName::new("staging", "token"), &store);
    let err = moved.expect_err("refused");
    assert!(matches!(err, EnvError::RenameRefused { .. }), "{err:?}");
    assert!(stored(&store, &c, "old", "token"), "the value stays");
    c.reload();
    c.move_renamed_secret(&from, &SecretName::new("Staging", "token"), &store)
        .expect("moves");
    assert!(stored(&store, &c, "Staging", "token"));
}

const CHILD: &str = "name: child\nextends: staging\n";

// The child's file is written under the name it has now, not through the old one.
#[test]
fn a_rename_finds_a_child_whose_name_changed_its_case() {
    let (dir, _, store) = staging();
    if !ignores_case(&dir) {
        return;
    }
    fs::write(dir.path().join("environments/child.yml"), CHILD).expect("write");
    let mut c = Collection::open(dir.path()).expect("opens");
    respell(&dir, "environments/child.yml", "environments/Child.yml");
    let warnings = c.rename_environment("staging", "live", &store);
    assert_eq!(warnings.expect("renames"), []);
    assert_eq!(names(&c), ["Child", "live"]);
    let child = c.environment("Child").expect("listed");
    assert_eq!(child.extends().as_deref(), Some("live"));
    let text = fs::read_to_string(dir.path().join("environments/Child.yml")).expect("reads");
    assert_eq!(text, "name: Child\nextends: live\n");
}

#[test]
fn a_rename_leaves_a_global_child_whose_name_changed_its_case_and_says_so() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("globals/child.yml", CHILD),
        ("globals/staging.yml", STAGING),
    ]);
    if !ignores_case(&dir) {
        return;
    }
    let at = dir.path().join("globals");
    let mut globals = GlobalEnvironments::open(&at).expect("opens");
    respell(&dir, "globals/child.yml", "globals/Child.yml");
    let warnings = globals.rename_environment("staging", "live", &MemoryStore::new());
    let warnings = warnings.expect("renames");
    let [warning @ EnvWarning::Extends { .. }] = warnings.as_slice() else {
        panic!("{warnings:?}")
    };
    let text = "environment `child` keeps its old `extends`: it changed on disk";
    assert_eq!(warning.to_string(), text);
    let read = fs::read_to_string(at.join("Child.yml")).expect("reads");
    assert_eq!(read, CHILD);
}

/// Whether the root's environments folder is found under `name` here: always for its own name,
/// and for another case of it only where names ignore case.
fn finds_environments(name: &str) -> bool {
    name == "environments" || ignores_case(&write_tree(&[("opencollection.yml", ROOT)]))
}

// Both spellings hide the same: it is the environments folder with all that is in it.
#[test]
fn nothing_in_the_environments_folder_is_an_item_in_either_spelling() {
    let call =
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://x.test\n";
    let ignored = format!("{ROOT}extensions:\n  bruno:\n    ignore:\n      - environments/r.yml\n");
    for name in ["environments", "Environments"] {
        if !finds_environments(name) {
            return;
        }
        let at = |file: &str| format!("{name}/{file}");
        let (dev, r, sub, x) = (at("dev.yml"), at("r.yml"), at("sub"), at("sub/x.yml"));
        let dir = write_tree(&[
            ("opencollection.yml", &ignored),
            (&dev, "name: dev\n"),
            (&r, call),
            (&x, call),
        ]);
        let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
        let mut c = Collection::open_with(dir.path(), &options).expect("opens");
        for read in ["opened", "read again"] {
            assert!(c.tree().siblings().is_empty(), "{name}, {read}");
            let names: Vec<_> = c.environments().iter().map(|e| e.name()).collect();
            assert_eq!(names, ["dev"], "{name}, {read}");
            assert!(c.load_errors().is_empty(), "{name}, {read}");
            assert_eq!(c.reload(), [], "{name}");
            for event in [name, &dev, &r, &sub, &x] {
                assert_eq!(c.reload_path(&dir.path().join(event)), [], "{event}");
            }
        }
        assert!(dir.path().join(&x).exists() && dir.path().join(&r).exists());
    }
}

#[test]
fn an_empty_environments_folder_is_no_item_in_either_spelling() {
    for name in ["environments", "Environments"] {
        if !finds_environments(name) {
            return;
        }
        let dir = write_tree(&[("opencollection.yml", ROOT)]);
        fs::create_dir(dir.path().join(name)).expect("mkdir");
        let mut c = Collection::open(dir.path()).expect("opens");
        assert!(c.tree().siblings().is_empty(), "{name}");
        assert_eq!(c.reload(), [], "{name}");
        assert!(c.tree().siblings().is_empty(), "{name}");
    }
}

#[test]
fn an_environment_in_a_respelled_folder_is_renamed_and_deleted() {
    let (dir, _, store) = staging();
    if !ignores_case(&dir) {
        return;
    }
    respell(&dir, "environments", "Environments");
    let mut c = Collection::open(dir.path()).expect("opens");
    let renamed = c.rename_environment("staging", "live", &store);
    renamed.expect("renames");
    assert!(dir.path().join("Environments/live.yml").exists());
    assert!(stored(&store, &c, "live", "token"));
    c.delete_environment("live", &store).expect("deletes");
    let left: Vec<_> = listing(dir.path()).into_iter().map(|(p, _)| p).collect();
    assert_eq!(left, ["Environments", "opencollection.yml"]);
    assert!(c.tree().siblings().is_empty());
}

// Nothing in the environments folder is a folder's settings, so there `Folder.yml` is a name as
// any other.
#[test]
fn an_environment_called_folder_keeps_its_name() {
    for name in ["environments", "Environments"] {
        if !finds_environments(name) {
            return;
        }
        for whole in [true, false] {
            let what = format!("{name}, whole: {whole}");
            let file = format!("{name}/Folder.yml");
            let dir = write_tree(&[("opencollection.yml", ROOT), (&file, "name: Folder\n")]);
            let at = dir.path().join(&file);
            let read = |c: &mut Collection| match whole {
                true => c.reload(),
                false => c.reload_path(&at),
            };
            let mut c = Collection::open(dir.path()).expect("opens");
            assert_eq!(names(&c), ["Folder"], "{what}");
            assert_eq!(read(&mut c), [], "{what}");
            assert_eq!(names(&c), ["Folder"], "{what}");
            fs::write(&at, "name: Folder\ncolor: red\n").expect("write");
            let changes = read(&mut c);
            let kinds: Vec<_> = changes.iter().map(|change| change.kind).collect();
            assert_eq!(kinds, [ChangeKind::Modified], "{what}");
            assert_eq!(names(&c), ["Folder"], "{what}");
            let deleted = c.delete_environment("Folder", &MemoryStore::new());
            deleted.expect("deletes");
            assert!(!at.exists(), "{what}");
        }
    }
}

#[test]
fn another_case_of_an_environment_called_folder_replaces_it() {
    for name in ["environments", "Environments"] {
        for (old, new) in [("folder", "Folder"), ("Folder", "folder")] {
            for whole in [true, false] {
                let at = |env: &str| format!("{name}/{env}.yml");
                let dir = write_tree(&[("opencollection.yml", ROOT), (&at(old), "name: e\n")]);
                if !ignores_case(&dir) {
                    return;
                }
                let mut c = Collection::open(dir.path()).expect("opens");
                assert_eq!(names(&c), [old]);
                respell(&dir, &at(old), &at(new));
                match whole {
                    true => c.reload(),
                    false => c.reload_path(&dir.path().join(at(new))),
                };
                assert_eq!(names(&c), [new], "{name}, whole: {whole}");
            }
        }
    }
}

// Only the new name is reported by some systems, and only the old one until its event comes.
#[test]
fn an_event_in_a_respelled_folder_settles_an_environment_in_another_case() {
    let new = ["Environments/Staging.yml"];
    let both = ["Environments/staging.yml", "Environments/Staging.yml"];
    for events in [&new[..], &both[..]] {
        let (dir, _, _) = staging();
        if !ignores_case(&dir) {
            return;
        }
        respell(&dir, "environments", "Environments");
        let mut c = Collection::open(dir.path()).expect("opens");
        respell(&dir, "Environments/staging.yml", "Environments/Staging.yml");
        for event in events {
            c.reload_path(&dir.path().join(event));
            let now: &[&str] = match *event {
                "Environments/staging.yml" => &[],
                _ => &["Staging"],
            };
            assert_eq!(names(&c), now, "{event} of {events:?}");
        }
        assert_eq!(c.reload(), [], "{events:?}");
    }
}
