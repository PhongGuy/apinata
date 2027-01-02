//! A failed placement takes back what it wrote, and nothing behind a folder swapped meanwhile.

use super::*;
use crate::edit::VarValue;
use crate::env_file::EnvVariable;
use crate::import::{CollectionOptions, ImportedEnvironment, parse_collections};
use crate::secrets::{MemoryStore, SecretError, SecretKey};
use crate::yaml::checked::UNREADABLE;
use std::path::Path;
use tempfile::TempDir;

const SPEC: &str = r#"{"openapi":"3.0.0","info":{"title":"Shop","version":"1","description":"Docs"},
"servers":[{"url":"https://shop.test"}],
"paths":{"/a":{"get":{"operationId":"a","responses":{}}},
"/b":{"get":{"operationId":"b","tags":["t"],"responses":{}}}}}"#;

/// A store that, when it is first given a secret, puts a link to `outside` in the place of `dir`.
struct Swaps {
    store: MemoryStore,
    dir: PathBuf,
    outside: PathBuf,
}

impl SecretStore for Swaps {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        self.store.get(key)
    }
    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        if fs::symlink_metadata(&self.dir).is_ok_and(|m| m.is_dir()) {
            fs::rename(&self.dir, self.dir.with_extension("kept")).expect("set aside");
            #[cfg(unix)]
            std::os::unix::fs::symlink(&self.outside, &self.dir).expect("symlink");
            #[cfg(windows)]
            std::os::windows::fs::symlink_dir(&self.outside, &self.dir).expect("symlink");
        }
        self.store.set(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.store.delete(key)
    }
}

/// One environment that is written with its secret, and one whose file can't be.
fn failing_bundle() -> ImportBundle {
    let parsed = parse_collections(None, SPEC.as_bytes(), &CollectionOptions::default());
    let mut bundle = parsed.expect("parses").remove(0);
    let mut token = EnvVariable::new("token", VarValue::Text("s3cret".to_owned()));
    token.secret = true;
    let host = EnvVariable::new("host", VarValue::Text(UNREADABLE.to_owned()));
    bundle.environments = [("one", token), ("two", host)]
        .map(|(name, variable)| ImportedEnvironment {
            name: name.to_owned(),
            variables: vec![variable],
            notes: Vec::new(),
            sources: Vec::new(),
        })
        .into();
    bundle
}

fn collection() -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    let root = "opencollection: 1.0.0\ninfo:\n  name: C\n";
    fs::write(dir.path().join("opencollection.yml"), root).expect("write");
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}

fn names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).expect("lists");
    let name = |e: io::Result<fs::DirEntry>| e.expect("entry").file_name();
    let mut names: Vec<_> = entries
        .map(|e| name(e).to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Places the bundle with `place` while `Shop` is swapped, and checks that the folder outside,
/// which holds the very names a placement writes, is as it was.
fn keeps_the_outside(place: impl FnOnce(&mut Collection, &ImportBundle, &dyn SecretStore)) {
    let (dir, mut c) = collection();
    let bundle = failing_bundle();
    let outside = TempDir::new().expect("tempdir");
    let (_twin_dir, mut twin) = collection();
    let shop = twin
        .create_folder(&ItemPath::root(), "Shop")
        .expect("folder");
    let mut fine = failing_bundle();
    fine.environments.clear();
    place_items(&mut twin, &shop, &fine, &MemoryStore::new()).expect("places");
    copy_tree(&twin.root().join("Shop"), outside.path()).expect("copies");
    fs::write(outside.path().join("folder.yml"), "theirs").expect("write");
    // The folders that `place` makes inside `Shop` have namesakes here.
    for made in ["New", "Shop"] {
        fs::create_dir(outside.path().join(made)).expect("mkdir");
    }
    let before = names(outside.path());
    assert!(before.len() > 1, "{before:?}");
    let store = Swaps {
        store: MemoryStore::new(),
        dir: dir.path().join("Shop"),
        outside: outside.path().to_path_buf(),
    };
    place(&mut c, &bundle, &store);
    assert!(dir.path().join("Shop.kept").exists(), "it was swapped");
    assert_eq!(names(outside.path()), before);
    let settings = fs::read_to_string(outside.path().join("folder.yml"));
    assert_eq!(settings.expect("read"), "theirs");
}

#[test]
fn a_failed_placement_undoes_nothing_behind_a_swapped_folder() {
    keeps_the_outside(|c, bundle, store| {
        let shop = c.create_folder(&ItemPath::root(), "Shop").expect("folder");
        place_items(c, &shop, bundle, store).expect_err("the second environment");
    });
    keeps_the_outside(|c, bundle, store| {
        let into = ["Shop".to_owned()];
        place_bundles(c, &into, std::slice::from_ref(bundle), store).expect_err("the same");
    });
}

#[test]
fn a_failed_placement_takes_back_what_it_wrote() {
    let (dir, mut c) = collection();
    let shop = c.create_folder(&ItemPath::root(), "Shop").expect("folder");
    let settings = fs::read(dir.path().join("Shop/folder.yml")).expect("read");
    let store = MemoryStore::new();
    place_items(&mut c, &shop, &failing_bundle(), &store).expect_err("the second environment");
    assert_eq!(names(&dir.path().join("Shop")), ["folder.yml"]);
    let after = fs::read(dir.path().join("Shop/folder.yml")).expect("read");
    assert_eq!(after, settings);
}

#[test]
fn a_failed_import_into_new_folders_takes_back_the_topmost_one_it_made() {
    let segments = ["a", "b", "c"].map(str::to_owned);
    let store = MemoryStore::new();
    // Nothing of `a/b/c` is there, then `a` is, then all of it.
    for (made, left) in [(0, None), (1, Some("a")), (3, Some("a/b/c"))] {
        let (dir, mut c) = collection();
        ensure_folder(&mut c, &segments[..made]).expect("folders");
        place_in_folder(&mut c, &segments, &failing_bundle(), &store).expect_err("fails");
        match left {
            None => assert_eq!(names(dir.path()), ["environments", "opencollection.yml"]),
            Some(left) => assert_eq!(names(&dir.path().join(left)), ["folder.yml"], "{left}"),
        }
        let first = ItemPath::new("a").expect("path");
        assert_eq!(c.folder(&first).is_some(), left.is_some(), "read again");
    }
}

#[test]
fn a_failed_import_takes_back_the_folder_it_made_under_another_name() {
    let (dir, mut c) = collection();
    let segments = ["-a", "b"].map(str::to_owned);
    place_in_folder(&mut c, &segments, &failing_bundle(), &MemoryStore::new()).expect_err("fails");
    // The disk name of `-a` is `a`.
    assert_eq!(names(dir.path()), ["environments", "opencollection.yml"]);
}

#[test]
fn a_failed_import_into_new_folders_removes_nothing_behind_a_swapped_one() {
    keeps_the_outside(|c, bundle, store| {
        let segments = ["Shop", "New"].map(str::to_owned);
        ensure_folder(c, &segments[..1]).expect("folder");
        place_in_folder(c, &segments, bundle, store).expect_err("the second environment");
    });
}
