//! Helpers shared by the reload and tree operation tests.
#![allow(dead_code)] // each test binary uses a different subset

use apinata_core::{Change, ChangeKind, Collection, ItemKind, ItemPath};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

pub const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: c\n";
pub const BROKEN: &str = "info: [";

pub fn request(name: &str, seq: u64) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: https://x.test/{name}\n"
    )
}

/// An item of another type, such as `graphql` or `app`.
pub fn item(kind: &str, name: &str, seq: u64) -> String {
    format!(
        "info:\n  name: {name}\n  type: {kind}\n  seq: {seq}\n{kind}:\n  url: https://x.test/{name}\n"
    )
}

pub fn folder(name: &str, seq: u64) -> String {
    format!("info:\n  name: {name}\n  type: folder\n  seq: {seq}\n")
}

pub fn open(files: &[(&str, &str)]) -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    for (rel, text) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}

pub fn ip(rel: &str) -> ItemPath {
    ItemPath::new(rel).expect("valid item path")
}

pub fn write(dir: &TempDir, rel: &str, text: &str) {
    fs::write(dir.path().join(rel), text).expect("write");
}

/// `request(name, seq)` with another URL: a change that is not seq-only.
pub fn changed_url(name: &str, seq: u64) -> String {
    request(name, seq).replace(&format!("x.test/{name}"), "x.test/changed")
}

/// Reload `rel` and summarise what changed.
pub fn reload(dir: &TempDir, c: &mut Collection, rel: &str) -> Vec<(String, ChangeKind, ItemKind)> {
    let changes = c.reload_path(&dir.path().join(rel));
    summary(dir, &changes)
}

/// Each change as (path relative to the collection with `/` on every system, kind, item kind).
pub fn summary(dir: &TempDir, changes: &[Change]) -> Vec<(String, ChangeKind, ItemKind)> {
    changes
        .iter()
        .map(|c| {
            let rel = c
                .path
                .strip_prefix(dir.path())
                .expect("inside the collection");
            (rel.to_string_lossy().replace('\\', "/"), c.kind, c.item)
        })
        .collect()
}

/// One expected change, in `summary`'s form.
pub fn one(rel: &str, kind: ChangeKind, item: ItemKind) -> Vec<(String, ChangeKind, ItemKind)> {
    vec![(rel.to_owned(), kind, item)]
}

/// How many load errors name `rel`.
pub fn errors_for(dir: &TempDir, c: &Collection, rel: &str) -> usize {
    let path = dir.path().join(rel);
    c.load_errors().iter().filter(|e| e.path() == path).count()
}

pub fn read(dir: &TempDir, rel: &str) -> String {
    fs::read_to_string(dir.path().join(rel)).expect("read")
}

pub fn yaml(dir: &TempDir, rel: &str) -> yaml_serde::Value {
    yaml_serde::from_str(&read(dir, rel)).expect("parses")
}

pub fn exists(dir: &TempDir, rel: &str) -> bool {
    dir.path().join(rel).exists()
}

/// The `info.seq` on disk for a file, or for a directory in its `folder.yml`.
pub fn disk_seq(dir: &TempDir, rel: &str) -> Option<u64> {
    let file = if dir.path().join(rel).is_dir() {
        format!("{rel}/folder.yml")
    } else {
        rel.to_owned()
    };
    yaml(dir, &file)["info"]["seq"].as_u64()
}

/// The bytes a new request is written with: Bruno's, but with an inherited timeout.
pub fn new_request_bytes(id: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/reference/2026-10-17-new-request-timeout-inherit")
        .join(format!("{id}.yml"));
    fs::read_to_string(path).expect("new request case")
}

pub fn tree_parity(id: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/reference/2026-10-09-tree-parity/expected")
        .join(format!("{id}.yml"));
    fs::read_to_string(path).expect("tree parity case")
}

/// Makes a link to `target`, a file, a folder or nothing at all, at `at`.
pub fn link(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).expect("symlink");
    #[cfg(windows)]
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, at).expect("symlink");
    } else {
        std::os::windows::fs::symlink_file(target, at).expect("symlink");
    }
}

/// Replaces what is at `rel` in the collection with a link to `target`.
pub fn swap(dir: &TempDir, rel: &str, target: &Path) {
    let at = dir.path().join(rel);
    if fs::symlink_metadata(&at).expect("there").is_dir() {
        fs::remove_dir_all(&at).expect("rm");
    } else {
        fs::remove_file(&at).expect("rm");
    }
    link(target, &at);
}

/// Every file and link under `dir` with its text (a link's target), to see that nothing changed.
pub fn listing(dir: &Path) -> Vec<(String, String)> {
    let (mut found, mut open) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(at) = open.pop() {
        for entry in fs::read_dir(&at).expect("read_dir") {
            let path = entry.expect("entry").path();
            let meta = fs::symlink_metadata(&path).expect("meta");
            let text = if meta.is_dir() {
                open.push(path.clone());
                "folder".to_owned()
            } else if meta.is_symlink() {
                format!("-> {}", fs::read_link(&path).expect("link").display())
            } else {
                fs::read_to_string(&path).expect("text")
            };
            let rel = path.strip_prefix(dir).expect("under it");
            found.push((rel.to_string_lossy().replace('\\', "/"), text));
        }
    }
    found.sort();
    found
}

/// Whether a name leads to the same entry in any case in the collection `dir`. Tests about such
/// names have nothing to do elsewhere, but on Windows they must run.
pub fn ignores_case(dir: &TempDir) -> bool {
    let found = exists(dir, "OPENCOLLECTION.YML");
    assert!(found || !cfg!(windows), "names ignore case on Windows");
    found
}

/// Renames `from` to `to`, which differ only in case. It goes through a third name, as Linux
/// leaves the entry as it is otherwise.
pub fn respell(dir: &TempDir, from: &str, to: &str) {
    let (from, to) = (dir.path().join(from), dir.path().join(to));
    let aside = from.with_file_name("respelled");
    fs::rename(&from, &aside).expect("set aside");
    fs::rename(&aside, &to).expect("respelled");
}
