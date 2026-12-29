//! Every push goes through the one function that looks for dropped commits first. A second place
//! that pushes would send them back.

use std::fs;
use std::path::{Path, PathBuf};

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

/// The source files of all crates that hold `text`, once for each time, `/`-separated.
fn holding(text: &str) -> Vec<String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in fs::read_dir(crates).unwrap() {
        let src = entry.unwrap().path().join("src");
        if src.is_dir() {
            sources(&src, &mut files);
        }
    }
    assert!(files.len() > 100, "the scan found only {}", files.len());
    let mut found = Vec::new();
    for file in files {
        let name = file.strip_prefix(crates).unwrap().to_string_lossy();
        let name = name.replace('\\', "/");
        let times = fs::read_to_string(&file).unwrap().matches(text).count();
        found.extend(std::iter::repeat_n(name, times));
    }
    found.sort();
    found
}

#[test]
fn only_one_place_pushes() {
    assert_eq!(holding("\"push\""), ["apinata-core/src/git/sync.rs"]);
    assert!(holding("send-pack").is_empty());
}

/// A git started elsewhere would pass the scan above by building its arguments in another way.
#[test]
fn git_is_started_in_known_places_only() {
    let mut files = holding("Command::new(\"git\")");
    files.dedup();
    assert_eq!(
        files,
        [
            "apinata-core/src/dotenv_names.rs",
            "apinata-core/src/git/run.rs",
            "apinata-core/src/git/testbed.rs",
        ]
    );
}

/// Git may tidy up right after a fetch, and would forget the tips that this one shows to be removed.
/// A second place that fetches would need the same setting.
#[test]
fn only_one_place_fetches_and_it_forgets_no_removed_tip() {
    let git = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git");
    let mut files = Vec::new();
    sources(&git, &mut files);
    let mut fetching = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        let code = text.split("\n#[cfg(test)]\nmod ").next().unwrap();
        for part in code.split("\"fetch\"").skip(1).zip(code.split("\"fetch\"")) {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let (_, before) = part;
            let near = before.lines().rev().take(4).collect::<String>();
            fetching.push((name, near.contains("reflogExpireUnreachable=never")));
        }
    }
    assert_eq!(fetching, [("branch.rs".to_owned(), true)]);
    for other in ["remote-update", "\"pull\", \"-", "fetch-pack"] {
        assert!(holding(other).is_empty(), "{other}");
    }
}
