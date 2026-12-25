//! Names that differ only in case, in a store where they are one entry and in one where not.

use crate::common::caseless_store::CaselessStore;
use crate::common::write_tree;

use apinata_core::{
    Collection, EnvError, EnvWarning, GlobalEnvironments, MemoryStore, OrphanReport, SecretError,
    SecretKey, SecretStore,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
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
fn renaming_an_environment_to_another_case_keeps_its_secret() {
    let store = CaselessStore::new();
    let (_dir, c) = renamed(&store);
    let kept = get(&store, &c, "Dev", "token");
    assert_eq!(kept.as_deref(), Some("s3cret"));
}

#[test]
fn where_case_makes_two_entries_the_old_one_is_still_deleted() {
    let store = MemoryStore::new();
    let (_dir, c) = renamed(&store);
    assert_eq!(get(&store, &c, "Dev", "token").as_deref(), Some("s3cret"));
    assert_eq!(get(&store, &c, "dev", "token"), None);
}

#[test]
fn a_rename_that_cannot_ask_or_write_warns_and_keeps_the_value() {
    let dir = tree("dev.yml", &env("dev", &["token"]));
    let mut c = Collection::open(dir.path()).unwrap();
    let store = CaselessStore::new();
    put(&store, &c, "dev", "token");
    let warned = |warnings: Vec<EnvWarning>, environment: &str| {
        let error = SecretError::Unavailable {
            message: "locked".into(),
        };
        let expected = EnvWarning::Secret {
            environment: environment.into(),
            variable: "token".into(),
            error,
        };
        assert_eq!(warnings, [expected]);
    };
    store.refuse_names.store(true, Ordering::SeqCst);
    warned(c.rename_environment("dev", "one", &store).unwrap(), "one");
    assert!(get(&store, &c, "dev", "token").is_some());
    assert_eq!(get(&store, &c, "one", "token"), None);

    store.refuse_names.store(false, Ordering::SeqCst);
    put(&store, &c, "one", "token");
    store.refuse_writes.store(true, Ordering::SeqCst);
    warned(c.rename_environment("one", "two", &store).unwrap(), "two");
    assert!(get(&store, &c, "one", "token").is_some());
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn rows(report: &OrphanReport) -> Vec<(&str, &str, bool)> {
    (report.orphans.iter())
        .map(|o| (o.environment.as_str(), o.variable.as_str(), o.has_file))
        .collect()
}

fn not_orphaned<T: std::fmt::Debug>(got: Result<T, EnvError>) {
    assert!(matches!(got, Err(EnvError::NotOrphaned { .. })), "{got:?}");
}

fn unreadable<T: std::fmt::Debug>(got: Result<T, EnvError>, file: &str) {
    match got {
        Err(EnvError::Unreadable { environment, .. }) => assert_eq!(environment, file),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_renamed_environments_secret_is_no_leftover_under_either_spelling() {
    let store = CaselessStore::new();
    let (_dir, c) = renamed(&store);
    let report = c.all_orphaned_secrets(&store).unwrap();
    assert_eq!(report, OrphanReport::default());
    assert!(c.orphaned_secrets("Dev", &store).unwrap().is_empty());
    assert!(c.fileless_secrets("dev", &store).unwrap().is_empty());
    not_orphaned(c.remove_orphaned_secrets("Dev", &strings(&["token"]), &store));
    not_orphaned(c.remove_fileless_secrets("dev", &strings(&["token"]), &store));
    assert!(get(&store, &c, "Dev", "token").is_some());
}

#[test]
fn a_variable_declared_in_another_case_is_no_leftover() {
    let dir = tree("dev.yml", &env("dev", &["Token"]));
    let c = Collection::open(dir.path()).unwrap();
    let store = CaselessStore::new();
    put(&store, &c, "dev", "token");
    assert!(c.orphaned_secrets("dev", &store).unwrap().is_empty());
    let report = c.all_orphaned_secrets(&store).unwrap();
    assert_eq!(report, OrphanReport::default());
    not_orphaned(c.remove_orphaned_secrets("dev", &strings(&["token"]), &store));
    assert!(get(&store, &c, "dev", "token").is_some());
}

#[test]
fn a_file_in_another_case_that_cannot_be_read_protects_the_key() {
    // Broken after the load, or broken so that it never loaded.
    for reopen in [false, true] {
        let store = CaselessStore::new();
        let (dir, mut c) = renamed(&store);
        fs::write(dir.path().join("environments/Dev.yml"), "a: [\n").unwrap();
        if reopen {
            c = Collection::open(dir.path()).unwrap();
            assert!(c.environment("Dev").is_none());
        }
        // A second spelling of the environment still names the one file once.
        put(&store, &c, "DEV", "other");
        let report = c.all_orphaned_secrets(&store).unwrap();
        assert!(report.orphans.is_empty(), "{report:?}");
        assert_eq!(report.unreadable, ["Dev"]);
        unreadable(c.fileless_secrets("DEV", &store), "Dev");
        unreadable(
            c.remove_fileless_secrets("DEV", &strings(&["other"]), &store),
            "Dev",
        );
        assert!(
            c.remove_fileless_secrets("dev", &strings(&["token"]), &store)
                .is_err()
        );
        assert!(get(&store, &c, "Dev", "token").is_some());
        assert!(get(&store, &c, "DEV", "other").is_some());
    }
}

// Two files whose names differ only in case need a file system that tells them apart.
#[cfg(target_os = "linux")]
#[test]
fn a_broken_twin_file_makes_a_loaded_environments_answer_unknown() {
    let dir = tree("dev.yml", &env("dev", &["live"]));
    fs::write(dir.path().join("environments/DEV.yml"), "a: [\n").unwrap();
    let c = Collection::open(dir.path()).unwrap();
    let store = CaselessStore::new();
    assert!(c.orphaned_secrets("dev", &store).unwrap().is_empty());
    put(&store, &c, "dev", "token");
    unreadable(c.orphaned_secrets("dev", &store), "DEV");
    unreadable(
        c.remove_orphaned_secrets("dev", &strings(&["token"]), &store),
        "DEV",
    );
    assert!(get(&store, &c, "dev", "token").is_some());
}

/// An exact store. Listing it renames `dev.yml` to `Dev.yml`, as another program could between
/// the read of the file and the look at the folder.
struct RenamesOnList {
    inner: MemoryStore,
    environments: PathBuf,
}

impl SecretStore for RenamesOnList {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        self.inner.get(key)
    }
    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        self.inner.set(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
    fn list(&self, collection: &Path) -> Result<Vec<SecretKey>, SecretError> {
        let file = |name: &str| self.environments.join(name);
        fs::rename(file("dev.yml"), file("Dev.yml")).unwrap();
        self.inner.list(collection)
    }
}

#[test]
fn a_file_renamed_outside_the_app_still_protects_what_it_declares() {
    let start = || {
        let dir = tree("dev.yml", &env("dev", &["token"]));
        let c = Collection::open(dir.path()).unwrap();
        let store = RenamesOnList {
            inner: MemoryStore::new(),
            environments: dir.path().join("environments"),
        };
        put(&store, &c, "dev", "token");
        (dir, c, store)
    };
    let (_dir, c, store) = start();
    let listed = c.orphaned_secrets("dev", &store).unwrap();
    assert!(listed.is_empty(), "{listed:?}");
    let (_dir, c, store) = start();
    let got = c.remove_orphaned_secrets("dev", &strings(&["token"]), &store);
    assert!(get(&store, &c, "dev", "token").is_some());
    not_orphaned(got);
}

#[test]
fn a_real_leftover_under_the_other_spelling_is_listed_and_removed() {
    let dir = tree("Dev.yml", &env("Dev", &["token"]));
    let c = Collection::open(dir.path()).unwrap();
    let store = CaselessStore::new();
    put(&store, &c, "Dev", "token");
    put(&store, &c, "dev", "old");
    put(&store, &c, "Dev", "gone");
    let report = c.all_orphaned_secrets(&store).unwrap();
    assert_eq!(
        rows(&report),
        [("Dev", "gone", true), ("dev", "old", false)]
    );
    assert_eq!(c.fileless_secrets("dev", &store).unwrap(), ["old"]);
    assert_eq!(c.orphaned_secrets("Dev", &store).unwrap(), ["gone"]);
    c.remove_fileless_secrets("dev", &strings(&["old"]), &store)
        .unwrap();
    c.remove_orphaned_secrets("Dev", &strings(&["gone"]), &store)
        .unwrap();
    assert_eq!(get(&store, &c, "dev", "old"), None);
    assert_eq!(get(&store, &c, "Dev", "gone"), None);
    assert!(get(&store, &c, "Dev", "token").is_some());
}

#[test]
fn where_case_makes_two_entries_the_old_one_is_still_a_leftover() {
    let dir = tree("Dev.yml", &env("Dev", &["Token"]));
    let c = Collection::open(dir.path()).unwrap();
    let store = MemoryStore::new();
    for (env, var) in [("Dev", "Token"), ("Dev", "token"), ("dev", "Token")] {
        put(&store, &c, env, var);
    }
    let report = c.all_orphaned_secrets(&store).unwrap();
    assert_eq!(
        rows(&report),
        [("Dev", "token", true), ("dev", "Token", false)]
    );
    c.remove_fileless_secrets("dev", &strings(&["Token"]), &store)
        .unwrap();
    assert!(get(&store, &c, "Dev", "Token").is_some());
}

#[test]
fn the_global_environments_follow_the_same_rule() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("g.yml"), env("g", &["token"])).unwrap();
    let mut globals = GlobalEnvironments::open(dir.path()).unwrap();
    let store = CaselessStore::new();
    store
        .set(&globals.secret_key("g", "token"), "s3cret")
        .unwrap();
    globals.rename_environment("g", "G", &store).unwrap();
    let kept = store.get(&globals.secret_key("G", "token")).unwrap();
    assert_eq!(kept.as_deref(), Some("s3cret"));
    let report = globals.all_orphaned_secrets(&store).unwrap();
    assert_eq!(report, OrphanReport::default());
}

#[test]
fn a_store_that_does_not_say_which_entry_it_is_offers_nothing() {
    let store = CaselessStore::new();
    let (_dir, c) = renamed(&store);
    store.refuse_names.store(true, Ordering::SeqCst);
    let list = c.all_orphaned_secrets(&store);
    assert!(
        matches!(list, Err(EnvError::SecretListRoot { .. })),
        "{list:?}"
    );
    let list = c.fileless_secrets("dev", &store);
    assert!(matches!(list, Err(EnvError::SecretList { .. })), "{list:?}");
    c.remove_fileless_secrets("dev", &strings(&["token"]), &store)
        .unwrap_err();
    assert!(get(&store, &c, "Dev", "token").is_some());
}

/// Ten files of 30 secrets, every one stored under another case. The store is listed once and
/// asked once for each declared secret and once for each key without a declaration of its own.
#[test]
fn listing_many_secrets_asks_the_store_once_for_each_name() {
    let vars: Vec<String> = (0..30).map(|i| format!("v{i}")).collect();
    let vars: Vec<&str> = vars.iter().map(String::as_str).collect();
    let mut files = vec![("opencollection.yml".to_owned(), ROOT.to_owned())];
    for e in 0..10 {
        let name = format!("e{e}");
        files.push((format!("environments/{name}.yml"), env(&name, &vars)));
    }
    let files: Vec<(&str, &str)> = (files.iter())
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let dir = write_tree(&files);
    let c = Collection::open(dir.path()).unwrap();
    let store = CaselessStore::new();
    for e in 0..10 {
        for var in &vars {
            put(&store, &c, &format!("E{e}"), var);
        }
    }
    let report = c.all_orphaned_secrets(&store).unwrap();
    assert_eq!(report, OrphanReport::default());
    assert_eq!(store.lists.load(Ordering::SeqCst), 1);
    assert_eq!(store.asks.load(Ordering::SeqCst), 300 + 300);
}

#[test]
fn a_list_with_nothing_left_over_asks_for_no_entry() {
    let dir = tree("dev.yml", &env("dev", &["token"]));
    let c = Collection::open(dir.path()).unwrap();
    let store = CaselessStore::new();
    put(&store, &c, "dev", "token");
    let report = c.all_orphaned_secrets(&store).unwrap();
    assert_eq!(report, OrphanReport::default());
    assert!(c.orphaned_secrets("dev", &store).unwrap().is_empty());
    assert_eq!(store.asks.load(Ordering::SeqCst), 0);
}

/// `dev` marking `token` and `Token` secret, one of them stored.
fn two_names(store: &dyn SecretStore) -> (TempDir, Collection) {
    let dir = tree("dev.yml", &env("dev", &["token", "Token"]));
    let c = Collection::open(dir.path()).unwrap();
    put(store, &c, "dev", "token");
    (dir, c)
}

#[test]
fn a_removed_variable_leaves_the_value_that_another_case_still_uses() {
    let store = CaselessStore::new();
    let (_dir, mut c) = two_names(&store);
    let warnings = c.remove_variable("dev", "token", true, &store).unwrap();
    assert_eq!(warnings, []);
    assert!(get(&store, &c, "dev", "Token").is_some());
    // Nothing declares it any more, so now it goes.
    c.remove_variable("dev", "Token", true, &store).unwrap();
    assert_eq!(get(&store, &c, "dev", "Token"), None);

    let exact = MemoryStore::new();
    let (_dir, mut c) = two_names(&exact);
    put(&exact, &c, "dev", "Token");
    c.remove_variable("dev", "token", true, &exact).unwrap();
    assert_eq!(get(&exact, &c, "dev", "token"), None);
    assert!(get(&exact, &c, "dev", "Token").is_some());
}

#[test]
fn a_variable_made_plain_leaves_the_value_that_another_case_still_uses() {
    let store = CaselessStore::new();
    let (_dir, mut c) = two_names(&store);
    let warnings = c
        .set_variable_secret("dev", "token", false, &store)
        .unwrap();
    assert_eq!(warnings, []);
    assert!(get(&store, &c, "dev", "Token").is_some());
    c.set_variable_secret("dev", "Token", false, &store)
        .unwrap();
    assert_eq!(get(&store, &c, "dev", "Token"), None);
}

#[test]
fn a_removal_that_cannot_ask_warns_and_deletes_nothing() {
    let store = CaselessStore::new();
    let (_dir, mut c) = two_names(&store);
    store.refuse_names.store(true, Ordering::SeqCst);
    let warnings = c.remove_variable("dev", "token", true, &store).unwrap();
    assert!(
        matches!(&warnings[..], [EnvWarning::Secret { variable, .. }] if variable == "token"),
        "{warnings:?}"
    );
    assert!(get(&store, &c, "dev", "Token").is_some());
}

// Two files whose names differ only in case, which only some file systems can hold.
#[cfg(target_os = "linux")]
mod twins {
    use super::*;

    /// `dev` and `Dev`, each marking `token` secret.
    fn twins() -> (TempDir, Collection) {
        let dir = tree("dev.yml", &env("dev", &["token"]));
        let twin = dir.path().join("environments/Dev.yml");
        fs::write(twin, env("Dev", &["token"])).unwrap();
        let c = Collection::open(dir.path()).unwrap();
        (dir, c)
    }

    /// Runs `change`, after which `Dev` no longer holds `token`. It must leave `dev` its value where
    /// both are one entry, and still delete the value of `Dev` where they are two.
    fn spares_dev(change: impl Fn(&mut Collection, &dyn SecretStore) -> Vec<EnvWarning>) {
        let store = CaselessStore::new();
        let (_dir, mut c) = twins();
        put(&store, &c, "dev", "token");
        assert_eq!(change(&mut c, &store), []);
        assert!(get(&store, &c, "dev", "token").is_some());
        // Nothing else uses it any more, so now it goes.
        assert_eq!(c.delete_environment("dev", &store).unwrap(), []);
        assert_eq!(get(&store, &c, "dev", "token"), None);

        let exact = MemoryStore::new();
        let (_dir, mut c) = twins();
        put(&exact, &c, "dev", "token");
        put(&exact, &c, "Dev", "token");
        assert_eq!(change(&mut c, &exact), []);
        assert_eq!(get(&exact, &c, "Dev", "token"), None);
        assert!(get(&exact, &c, "dev", "token").is_some());
    }

    #[test]
    fn deleting_an_environment_leaves_the_value_that_another_still_uses() {
        spares_dev(|c, store| c.delete_environment("Dev", store).unwrap());
    }

    #[test]
    fn renaming_an_environment_leaves_the_value_that_another_still_uses() {
        spares_dev(|c, store| {
            let warnings = c.rename_environment("Dev", "Stage", store).unwrap();
            let moved = get(store, c, "Stage", "token");
            assert_eq!(moved.as_deref(), Some("s3cret"));
            warnings
        });
    }

    #[test]
    fn removing_a_variable_leaves_the_value_that_another_environment_still_uses() {
        spares_dev(|c, store| c.remove_variable("Dev", "token", true, store).unwrap());
    }

    #[test]
    fn making_a_variable_plain_leaves_the_value_that_another_environment_still_uses() {
        spares_dev(|c, store| c.set_variable_secret("Dev", "token", false, store).unwrap());
    }

    #[test]
    fn deleting_an_environment_that_cannot_ask_warns_and_deletes_nothing() {
        let store = CaselessStore::new();
        let (_dir, mut c) = twins();
        put(&store, &c, "dev", "token");
        store.refuse_names.store(true, Ordering::SeqCst);
        let warnings = c.delete_environment("Dev", &store).unwrap();
        assert!(
            matches!(&warnings[..], [EnvWarning::Secret { environment, variable, .. }]
                if environment == "Dev" && variable == "token"),
            "{warnings:?}"
        );
        assert!(get(&store, &c, "dev", "token").is_some());
    }

    #[test]
    fn deleting_a_global_environment_leaves_the_value_that_another_still_uses() {
        let dir = write_tree(&[
            ("dev.yml", env("dev", &["token"]).as_str()),
            ("Dev.yml", env("Dev", &["token"]).as_str()),
        ]);
        let mut globals = GlobalEnvironments::open(dir.path()).unwrap();
        let store = CaselessStore::new();
        let key = globals.secret_key("dev", "token");
        store.set(&key, "s3cret").unwrap();
        assert_eq!(globals.delete_environment("Dev", &store).unwrap(), []);
        assert!(store.get(&key).unwrap().is_some());
        assert_eq!(globals.delete_environment("dev", &store).unwrap(), []);
        assert_eq!(store.get(&key).unwrap(), None);
    }
}
