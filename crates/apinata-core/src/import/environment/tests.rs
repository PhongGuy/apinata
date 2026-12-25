//! An environment whose file cannot be written leaves nothing: no file, no entry, no directory.

use super::*;
use crate::secrets::MemoryStore;
use crate::yaml::checked::UNREADABLE;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// An environment to import, whose variable makes its file fail the check.
fn unwritable() -> ImportedEnvironment {
    let value = VarValue::Text(UNREADABLE.to_owned());
    ImportedEnvironment {
        name: "dev".to_owned(),
        variables: vec![EnvVariable::new("host", value)],
        notes: Vec::new(),
        sources: Vec::new(),
    }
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
    let mut names: Vec<String> = entries
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_failed_import_leaves_no_environment_and_no_directory_it_made() {
    let (dir, mut c) = collection();
    let store = MemoryStore::new();
    let error = add_environment(&mut c, &unwritable(), &store).expect_err("refused");
    assert!(error.to_string().contains("would not read back"), "{error}");
    assert!(c.environments().is_empty());
    assert_eq!(names(dir.path()), ["opencollection.yml"]);

    let globals_dir = dir.path().join("global-environments");
    let mut globals = GlobalEnvironments::open(&globals_dir).expect("opens");
    add_global_environment(&mut globals, &unwritable(), &store).expect_err("refused");
    assert!(globals.environments().is_empty());
    assert!(!globals_dir.exists());
}

#[test]
fn a_directory_that_was_there_stays_as_it_was() {
    for file in [None, Some("notes.txt"), Some("dev.yml")] {
        let (dir, _) = collection();
        let environments = dir.path().join("environments");
        fs::create_dir(&environments).expect("mkdir");
        if let Some(file) = file {
            fs::write(environments.join(file), "name: dev\n").expect("write");
        }
        let mut c = Collection::open(dir.path()).expect("opens");
        let before = c.environments().len();
        add_environment(&mut c, &unwritable(), &MemoryStore::new()).expect_err("refused");
        assert_eq!(c.environments().len(), before);
        assert_eq!(names(&environments), Vec::from_iter(file), "{file:?}");
    }
}
