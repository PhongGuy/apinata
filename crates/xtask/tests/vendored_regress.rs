//! `vendor/regress` stays the published crate plus what its record declares, and every
//! workspace that builds core uses it.

use std::collections::BTreeSet;
use std::process::Command;

use sha2::{Digest, Sha256};
use toml::Value;

const DIR: &str = "vendor/regress";

fn read(path: &str) -> Vec<u8> {
    std::fs::read(xtask::workspace_root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn parse(path: &str) -> Value {
    toml::from_str(std::str::from_utf8(&read(path)).unwrap()).unwrap()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn names(list: &Value) -> BTreeSet<String> {
    let list = list.as_array().unwrap().iter();
    list.map(|v| v.as_str().unwrap().to_owned()).collect()
}

/// The files git tracks under `vendor/regress`, so a build's `target/` never counts.
fn tracked() -> BTreeSet<String> {
    let out = Command::new("git")
        .args(["ls-files", "-z", DIR])
        .current_dir(xtask::workspace_root())
        .output()
        .unwrap();
    assert!(out.status.success(), "git ls-files failed");
    let paths = String::from_utf8(out.stdout).unwrap();
    let paths = paths.split_terminator('\0');
    paths.map(|p| p[DIR.len() + 1..].to_owned()).collect()
}

#[test]
fn the_copy_differs_from_the_release_only_where_the_record_says() {
    let record = parse("vendor/regress/UPSTREAM.toml");
    let table = |key: &str| record[key].as_table().unwrap();
    let (released, changed, added) = (table("files"), table("changed"), table("added"));
    let left_out = names(&record["left_out"]);
    for name in left_out.iter().chain(changed.keys()) {
        assert!(released.contains_key(name), "{name} is not in the release");
    }
    let mut want: BTreeSet<String> = released.keys().chain(added.keys()).cloned().collect();
    want.retain(|name| !left_out.contains(name));
    let mut tracked = tracked();
    assert!(tracked.remove("UPSTREAM.toml"), "the record is not in git");
    assert_eq!(tracked, want, "the files git tracks against the record");

    for name in &want {
        let bytes = read(&format!("{DIR}/{name}"));
        let ours = changed.get(name).or_else(|| added.get(name));
        let recorded = ours.unwrap_or_else(|| &released[name]);
        assert_eq!(
            Some(sha256(&bytes).as_str()),
            recorded.as_str(),
            "{name} is not as vendor/regress/UPSTREAM.toml records it"
        );
        if ours.is_some() {
            assert_ne!(ours, released.get(name), "{name} is not changed");
            // The comment is how a version bump tells our lines from the release's.
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.contains("FUEL:"), "{name} has no FUEL: comment");
        }
    }
}

#[test]
fn every_changed_file_says_at_its_top_that_we_changed_it() {
    // Apache-2.0 section 4(b) asks for a prominent notice in each modified file.
    let record = parse("vendor/regress/UPSTREAM.toml");
    for name in record["changed"].as_table().unwrap().keys() {
        let text = String::from_utf8(read(&format!("{DIR}/{name}"))).unwrap();
        let first = text.lines().next().unwrap_or_default();
        assert!(
            first.contains("Modified by the Apinata project"),
            "{name} does not say we modified it: {first}"
        );
    }
}

#[test]
fn both_workspaces_build_the_vendored_copy() {
    let vendored = parse("vendor/regress/Cargo.toml");
    assert!(
        vendored.get("workspace").is_some_and(Value::is_table),
        "in a nested worktree cargo would take the crate for a member of the outer checkout"
    );
    let version = parse("vendor/regress/UPSTREAM.toml")["version"].clone();
    for (dir, path) in [
        ("", "vendor/regress"),
        ("tools/apinata-pilot/", "../../vendor/regress"),
    ] {
        let manifest = parse(&format!("{dir}Cargo.toml"));
        let patch = &manifest["patch"]["crates-io"]["regress"]["path"];
        assert_eq!(patch.as_str(), Some(path), "{dir}Cargo.toml");
        // A patch cargo cannot use is only a warning; the lock then names the registry again.
        let lock = parse(&format!("{dir}Cargo.lock"));
        let packages = lock["package"].as_array().unwrap().iter();
        let found: Vec<_> = packages
            .filter(|p| p["name"].as_str() == Some("regress"))
            .collect();
        assert_eq!(found.len(), 1, "{dir}Cargo.lock: {found:?}");
        assert_eq!(found[0]["version"], version, "{dir}Cargo.lock");
        assert!(
            found[0].get("source").is_none(),
            "{dir}Cargo.lock: {found:?}"
        );
    }
}
