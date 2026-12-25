//! Clippy reads only the `clippy.toml` nearest a crate, so a nested one that lacks an entry of
//! the root file switches that rule off for its crate without a word.

use std::process::Command;

use toml::{Table, Value};

/// The clippy configs git tracks under either name, the root one aside.
fn nested() -> Vec<String> {
    let out = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "*/clippy.toml",
            "*/.clippy.toml",
        ])
        .current_dir(xtask::workspace_root())
        .output()
        .unwrap();
    assert!(out.status.success(), "git ls-files failed");
    let paths = String::from_utf8(out.stdout).unwrap();
    paths.lines().map(str::to_owned).collect()
}

fn config(path: &str) -> Table {
    let text = std::fs::read_to_string(xtask::workspace_root().join(path));
    toml::from_str(&text.unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

/// What `nested` lacks of `root`: a list must hold every item, any other setting must be equal.
fn missing(root: &Table, nested: &Table) -> Vec<String> {
    let mut lacks = Vec::new();
    for (key, want) in root {
        match (want, nested.get(key)) {
            (Value::Array(want), Some(Value::Array(have))) => {
                let gone = want.iter().filter(|item| !have.contains(item));
                lacks.extend(gone.map(|item| format!("{key}: {item}")));
            }
            (want, have) if have == Some(want) => {}
            (want, _) => lacks.push(format!("{key} = {want}")),
        }
    }
    lacks
}

#[test]
fn every_nested_clippy_config_repeats_the_root_one() {
    let root = config("clippy.toml");
    let nested = nested();
    let app = "crates/apinata-app/clippy.toml";
    assert!(nested.iter().any(|path| path == app), "{app}: {nested:?}");
    for path in nested {
        let lacks = missing(&root, &config(&path));
        assert!(lacks.is_empty(), "{path} lacks {lacks:#?}");
    }
}

#[test]
fn a_missing_entry_and_a_changed_setting_are_both_found() {
    let table = |text: &str| toml::from_str::<Table>(text).unwrap();
    let root = table("a = true\nb = false\nlist = [{ path = \"x\" }, { path = \"y\" }]");
    let nested = table("a = false\nlist = [{ path = \"z\" }, { path = \"y\" }]");
    assert_eq!(
        missing(&root, &nested),
        ["a = true", "b = false", "list: { path = \"x\" }"]
    );
    assert!(missing(&root, &root).is_empty());
}
