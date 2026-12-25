//! Names that differ only in case, in a store where they are one entry and in one where not.

use crate::common::caseless_store::{BOTH, CaselessStore, Spelling};
use crate::common::write_tree;

use apinata_core::{Collection, MemoryStore, SecretStore};
use tempfile::TempDir;

const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\n";

/// An environment file `name` marking each of `secrets` secret.
fn env(name: &str, secrets: &[&str]) -> String {
    let mut text = format!("name: {name}\nvariables:\n");
    for secret in secrets {
        text.push_str(&format!("  - name: {secret}\n    secret: true\n"));
    }
    text
}

/// A collection with `file` in `environments/`.
fn tree(file: &str, text: &str) -> TempDir {
    let rel = format!("environments/{file}");
    write_tree(&[("opencollection.yml", ROOT), (rel.as_str(), text)])
}

fn put(store: &dyn SecretStore, c: &Collection, env: &str, var: &str) {
    store.set(&c.secret_key(env, var), "s3cret").unwrap();
}

fn get(store: &dyn SecretStore, c: &Collection, env: &str, var: &str) -> Option<String> {
    store.get(&c.secret_key(env, var)).unwrap()
}

/// `dev`, holding a stored `token`, renamed to `Dev`.
fn renamed(store: &dyn SecretStore) -> (TempDir, Collection) {
    let dir = tree("dev.yml", &env("dev", &["token"]));
    let mut c = Collection::open(dir.path()).unwrap();
    put(store, &c, "dev", "token");
    let warnings = c.rename_environment("dev", "Dev", store).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    (dir, c)
}

#[test]
fn the_two_caseless_stores_differ_in_the_spelling_they_keep() {
    for (spelling, kept) in [(Spelling::KeepsOld, "dev"), (Spelling::TakesNew, "Dev")] {
        let dir = tree("dev.yml", &env("dev", &[]));
        let c = Collection::open(dir.path()).unwrap();
        let store = CaselessStore::new(spelling);
        put(&store, &c, "dev", "token");
        put(&store, &c, "Dev", "token");
        let root = c.secret_key("", "").collection;
        assert_eq!(store.list(&root).unwrap(), [c.secret_key(kept, "token")]);
    }
}

#[test]
fn renaming_an_environment_to_another_case_keeps_its_secret() {
    for spelling in BOTH {
        let store = CaselessStore::new(spelling);
        let (_dir, c) = renamed(&store);
        let kept = get(&store, &c, "Dev", "token");
        assert_eq!(kept.as_deref(), Some("s3cret"), "{spelling:?}");
    }
}

#[test]
fn where_case_makes_two_entries_the_old_one_is_still_deleted() {
    let store = MemoryStore::new();
    let (_dir, c) = renamed(&store);
    assert_eq!(get(&store, &c, "Dev", "token").as_deref(), Some("s3cret"));
    assert_eq!(get(&store, &c, "dev", "token"), None);
}
