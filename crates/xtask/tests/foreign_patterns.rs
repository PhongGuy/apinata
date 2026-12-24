//! In the sources under `crates/*/src`, only `apinata_core::regex`, which limits the work a
//! pattern can do, and the files listed here may compile a pattern with the `regress` engine.
//! Other engines and other places are not checked.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The one module that compiles a pattern from outside.
const HELPER: &str = "crates/apinata-core/src/regex.rs";

/// The files that compile only patterns written in this repository.
const FIXED: &[&str] = &[
    "crates/apinata-core/src/check/vars.rs",
    "crates/apinata-core/src/dotenv.rs",
    "crates/apinata-core/src/import/postman/mod.rs",
    "crates/apinata-core/src/interpolate.rs",
    "crates/apinata-core/src/legacy/bru/lex.rs",
    "crates/apinata-core/src/legacy/bru/request.rs",
    "crates/apinata-core/src/multipart.rs",
    "crates/apinata-core/src/prompt.rs",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Each source file of the workspace's crates: its path from the root, with `/`, and its text.
pub(crate) fn source_files() -> Vec<(String, String)> {
    let root = xtask::workspace_root();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let src = entry.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    let read = |path: PathBuf| {
        let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        (name.replace('\\', "/"), text)
    };
    files.into_iter().map(read).collect()
}

/// The source files of the workspace's crates that hold any of `needles`.
pub(crate) fn files_with(needles: &[&str]) -> BTreeSet<String> {
    let holds = |(_, text): &(String, String)| needles.iter().any(|n| text.contains(n));
    let files = source_files().into_iter().filter(holds);
    files.map(|(name, _)| name).collect()
}

#[test]
fn only_the_helper_and_listed_files_compile_a_pattern() {
    let listed = [&[HELPER], FIXED].concat();
    let listed: BTreeSet<String> = listed.into_iter().map(str::to_owned).collect();
    let found = files_with(&[
        "regress::Regex",
        "regress::backends",
        "regress::{",
        "regress::*",
        "regress as",
    ]);
    assert_eq!(found, listed);
}

// The limits a search runs under are set in one place, so none can ask for an unlimited stack.
#[test]
fn only_the_helper_runs_a_limited_search() {
    let found = files_with(&[
        "SearchLimits",
        "find_from_limited",
        "find_from_ucs2_limited",
    ]);
    assert_eq!(found, BTreeSet::from([HELPER.to_owned()]));
}
