//! Postman globals imported as a new global environment, from a file or a data export.

use apinata_core::import::{
    EnvironmentFormat, NoteKind, add_global_environment, parse_environment, parse_postman_export,
};
use apinata_core::{GlobalEnvironments, MemoryStore, SecretError, SecretKey, SecretStore};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/postman")
        .join(path)
}

fn globals_file() -> Vec<u8> {
    fs::read(fixture("environments/postman-globals.json")).expect("fixture")
}

/// A store whose writes all fail, as a locked keychain does.
struct Locked;

impl SecretStore for Locked {
    fn get(&self, _: &SecretKey) -> Result<Option<String>, SecretError> {
        Ok(None)
    }
    fn set(&self, _: &SecretKey, _: &str) -> Result<(), SecretError> {
        Err(SecretError::Unavailable {
            message: "locked".into(),
        })
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        Ok(())
    }
}

#[test]
fn either_globals_scope_is_detected_as_postman() {
    for scope in ["globals", "global"] {
        let named = format!(r#"{{"name":"g","values":[],"_postman_variable_scope":"{scope}"}}"#);
        let unnamed = format!(r#"{{"values":[],"_postman_variable_scope":"{scope}"}}"#);
        for input in [named, unnamed] {
            assert_eq!(
                EnvironmentFormat::detect(input.as_bytes()),
                Some(EnvironmentFormat::Postman),
                "{input}"
            );
        }
    }
    let other = r#"{"name":"g","values":[],"_postman_variable_scope":"collection"}"#;
    assert_eq!(EnvironmentFormat::detect(other.as_bytes()), None);
}

#[test]
fn unnamed_globals_are_named_globals_and_keep_secret_and_disabled_entries() {
    let env = parse_environment(None, &globals_file()).expect("parses");
    assert_eq!(env.name, "Globals");
    let shape: Vec<(&str, bool, bool)> = env
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.secret, v.enabled))
        .collect();
    assert_eq!(
        shape,
        [
            ("host", false, true),
            ("token", true, true),
            ("legacy", false, false)
        ]
    );
    let named = br#"{"name":"Team","values":[],"_postman_variable_scope":"globals"}"#;
    assert_eq!(parse_environment(None, named).expect("parses").name, "Team");
}

#[test]
fn a_secret_goes_to_the_store_under_the_global_key_and_never_to_the_file() {
    let dir = TempDir::new().expect("tempdir");
    let mut globals = GlobalEnvironments::open(dir.path().join("g")).expect("opens");
    let store = MemoryStore::new();
    let env = parse_environment(None, &globals_file()).expect("parses");
    let (name, report) = add_global_environment(&mut globals, &env, &store).expect("adds");
    assert_eq!(name, "Globals");
    assert_eq!(report.environments, ["Globals"]);
    assert!(report.secrets_to_enter.is_empty(), "{report:?}");
    assert_eq!(
        store
            .get(&globals.secret_key("Globals", "token"))
            .expect("reads"),
        Some("globals-s3cret".into())
    );
    let text = fs::read_to_string(dir.path().join("g/Globals.yml")).expect("written");
    assert!(!text.contains("globals-s3cret"), "{text}");
    let reopened = GlobalEnvironments::open(dir.path().join("g")).expect("reopens");
    let saved = reopened.environment("Globals").expect("listed").variables();
    let shape: Vec<(&str, bool, bool)> = saved
        .iter()
        .map(|v| (v.name.as_str(), v.secret, v.enabled))
        .collect();
    assert_eq!(
        shape,
        [
            ("host", false, true),
            ("token", true, true),
            ("legacy", false, false)
        ]
    );
}

#[test]
fn a_taken_name_gets_a_suffix_and_a_renamed_note() {
    let dir = TempDir::new().expect("tempdir");
    let mut globals = GlobalEnvironments::open(dir.path()).expect("opens");
    let store = MemoryStore::new();
    let env = parse_environment(None, &globals_file()).expect("parses");
    add_global_environment(&mut globals, &env, &store).expect("adds");
    let (again, report) = add_global_environment(&mut globals, &env, &store).expect("adds again");
    assert_ne!(again, "Globals");
    assert!(again.starts_with("Globals"), "{again}");
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.kind == NoteKind::Renamed && n.detail.contains(&again)),
        "{:?}",
        report.notes
    );
    let listed: Vec<&str> = globals.environments().iter().map(|e| e.name()).collect();
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert_eq!(
        store
            .get(&globals.secret_key(&again, "token"))
            .expect("reads"),
        Some("globals-s3cret".into())
    );
}

#[test]
fn a_secret_the_store_refuses_or_without_a_value_needs_input() {
    let dir = TempDir::new().expect("tempdir");
    let mut globals = GlobalEnvironments::open(dir.path()).expect("opens");
    let env = parse_environment(None, &globals_file()).expect("parses");
    let (name, report) =
        add_global_environment(&mut globals, &env, &Locked).expect("the file is kept");
    assert!(dir.path().join(format!("{name}.yml")).is_file());
    assert_eq!(report.secrets_to_enter, [(name, "token".to_owned())]);
    assert!(
        report.notes.iter().any(|n| n.kind == NoteKind::NeedsInput),
        "{:?}",
        report.notes
    );
    let blank = br#"{"values":[{"key":"s","value":"","type":"secret"}],"_postman_variable_scope":"globals"}"#;
    let blank = parse_environment(None, blank).expect("parses");
    let store = MemoryStore::new();
    let (name, report) = add_global_environment(&mut globals, &blank, &store).expect("adds");
    assert_eq!(report.secrets_to_enter, [(name.clone(), "s".to_owned())]);
    assert_eq!(
        store.get(&globals.secret_key(&name, "s")).expect("reads"),
        None
    );
}

#[test]
fn an_exports_globals_stay_out_of_the_collection_environments() {
    let export = parse_postman_export(&fixture("own/export-with-globals")).expect("parses");
    let globals: Vec<&str> = export.globals.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(globals, ["Globals"]);
    assert!(export.skipped.is_empty(), "{:?}", export.skipped);
    assert_eq!(export.bundles.len(), 1);
    let envs: Vec<&str> = export.bundles[0]
        .environments
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(envs, ["dev"]);
}
