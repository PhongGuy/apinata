//! Each crate under `vendor` stays the published crate plus what its record declares, and both
//! workspaces build that copy.

use std::collections::BTreeSet;
use std::process::Command;

use sha2::{Digest, Sha256};
use toml::Value;

/// A crate we ship our own copy of, at `vendor/<name>`.
struct Vendored {
    name: &'static str,
    /// The comment that tells our lines from the release's in every file we changed or added.
    marker: Option<&'static str>,
}

const CRATES: [Vendored; 2] = [
    Vendored {
        name: "regress",
        marker: Some("FUEL:"),
    },
    Vendored {
        name: "gpui_platform_linux",
        marker: None,
    },
];

impl Vendored {
    fn dir(&self) -> String {
        format!("vendor/{}", self.name)
    }

    fn record(&self) -> Value {
        parse(&format!("{}/UPSTREAM.toml", self.dir()))
    }
}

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

/// The files git tracks under `dir`, so a build's `target/` never counts.
fn tracked(dir: &str) -> BTreeSet<String> {
    let out = Command::new("git")
        .args(["ls-files", "-z", dir])
        .current_dir(xtask::workspace_root())
        .output()
        .unwrap();
    assert!(out.status.success(), "git ls-files failed");
    let paths = String::from_utf8(out.stdout).unwrap();
    let paths = paths.split_terminator('\0');
    paths.map(|p| p[dir.len() + 1..].to_owned()).collect()
}

#[test]
fn a_copy_differs_from_its_release_only_where_its_record_says() {
    for vendored in &CRATES {
        differs_only_as_recorded(vendored);
    }
}

fn differs_only_as_recorded(vendored: &Vendored) {
    let (dir, record) = (vendored.dir(), vendored.record());
    let table = |key: &str| record[key].as_table().unwrap();
    let (released, changed, added) = (table("files"), table("changed"), table("added"));
    let left_out = names(&record["left_out"]);
    for name in left_out.iter().chain(changed.keys()) {
        assert!(released.contains_key(name), "{name} is not in the release");
    }
    let mut want: BTreeSet<String> = released.keys().chain(added.keys()).cloned().collect();
    want.retain(|name| !left_out.contains(name));
    let mut tracked = tracked(&dir);
    assert!(
        tracked.remove("UPSTREAM.toml"),
        "{dir}: the record is not in git"
    );
    assert_eq!(
        tracked, want,
        "{dir}: the files git tracks against the record"
    );

    for name in &want {
        let bytes = read(&format!("{dir}/{name}"));
        let ours = changed.get(name).or_else(|| added.get(name));
        let recorded = ours.unwrap_or_else(|| &released[name]);
        assert_eq!(
            Some(sha256(&bytes).as_str()),
            recorded.as_str(),
            "{name} is not as {dir}/UPSTREAM.toml records it"
        );
        if ours.is_some() {
            assert_ne!(ours, released.get(name), "{name} is not changed");
            if let Some(marker) = vendored.marker {
                let text = String::from_utf8(bytes).unwrap();
                assert!(text.contains(marker), "{name} has no {marker} comment");
            }
        }
    }
}

#[test]
fn every_changed_file_says_at_its_top_that_we_changed_it() {
    // Apache-2.0 section 4(b) asks for a prominent notice in each modified file.
    for vendored in &CRATES {
        let dir = vendored.dir();
        for name in vendored.record()["changed"].as_table().unwrap().keys() {
            let text = String::from_utf8(read(&format!("{dir}/{name}"))).unwrap();
            let first = text.lines().next().unwrap_or_default();
            assert!(
                first.contains("Modified by the Apinata project"),
                "{dir}/{name} does not say we modified it: {first}"
            );
        }
    }
}

#[test]
fn both_workspaces_build_the_vendored_copies() {
    for vendored in &CRATES {
        let (name, dir) = (vendored.name, vendored.dir());
        assert!(
            parse(&format!("{dir}/Cargo.toml"))
                .get("workspace")
                .is_some_and(Value::is_table),
            "in a nested worktree cargo would take {name} for a member of the outer checkout"
        );
        let version = vendored.record()["version"].clone();
        for (root, path) in [
            ("", dir.clone()),
            ("tools/apinata-pilot/", format!("../../{dir}")),
        ] {
            let manifest = parse(&format!("{root}Cargo.toml"));
            let patch = manifest["patch"]["crates-io"]
                .get(name)
                .and_then(|p| p.get("path"));
            assert_eq!(
                patch.and_then(Value::as_str),
                Some(path.as_str()),
                "{root}Cargo.toml: {name}"
            );
            // A patch cargo cannot use is only a warning; the lock then names the registry again.
            let lock = parse(&format!("{root}Cargo.lock"));
            let packages = lock["package"].as_array().unwrap().iter();
            let found: Vec<_> = packages
                .filter(|p| p["name"].as_str() == Some(name))
                .collect();
            assert_eq!(found.len(), 1, "{root}Cargo.lock: {found:?}");
            assert_eq!(found[0]["version"], version, "{root}Cargo.lock: {name}");
            assert!(
                found[0].get("source").is_none(),
                "{root}Cargo.lock: {found:?}"
            );
        }
    }
}

/// A bump replaces the files and applies this patch, so a fix missing from it would be lost there.
#[cfg(unix)]
#[test]
fn the_patch_holds_every_line_we_changed_in_the_linux_toolkit() {
    let [_, toolkit] = &CRATES;
    let (dir, record) = (toolkit.dir(), toolkit.record());
    let work = tempfile::tempdir().unwrap();
    let changed = record["changed"].as_table().unwrap().keys();
    // The script that vendors a release writes this one's lines itself.
    let changed: Vec<_> = changed.filter(|name| *name != "Cargo.toml").collect();
    assert!(!changed.is_empty(), "the fix is gone");
    for name in &changed {
        let to = work.path().join(name);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, read(&format!("{dir}/{name}"))).unwrap();
    }
    let out = Command::new("patch")
        .args(["--reverse", "--strip=1", "--fuzz=0", "--input"])
        .arg(xtask::workspace_root().join(format!("{dir}.patch")))
        .current_dir(work.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{said}");
    for name in changed {
        let released = sha256(&std::fs::read(work.path().join(name)).unwrap());
        let recorded = record["files"][name.as_str()].as_str();
        assert_eq!(
            recorded,
            Some(released.as_str()),
            "{name} without the patch is not the release's"
        );
    }
}

#[test]
fn the_app_reads_x11_keys_through_our_copy_alone() {
    // Whatever talks to X11 input methods is what reads the keys, under any name it goes by. Only
    // `cargo tree` leaves out the toolkit's other Linux part, which the kit offers as a feature.
    let out = Command::new(env!("CARGO"))
        .args(["tree", "--locked", "-p", "apinata-app", "--edges=normal"])
        .args(["--target=x86_64-unknown-linux-gnu", "--invert=zed-xim"])
        .args(["--depth=1", "--prefix=none", "--format={p}"])
        .current_dir(xtask::workspace_root())
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cargo tree failed: {errors}");
    let tree = String::from_utf8(out.stdout).unwrap();
    let users: Vec<&str> = tree.lines().skip(1).collect();
    let ours = xtask::workspace_root().join("vendor/gpui_platform_linux");
    assert_eq!(users.len(), 1, "{tree}{errors}");
    assert!(
        users[0].contains(&format!("({})", ours.display())),
        "{tree}"
    );
}
