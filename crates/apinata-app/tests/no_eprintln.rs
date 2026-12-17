//! The app's own messages go through `applog::report`, so each one reaches the log file
//! sanitized as well as stderr; nothing prints to stderr directly.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

// What prints straight to stderr, or is a debugging leftover.
const MACROS: [&str; 3] = ["eprintln!(", "eprint!(", "dbg!("];

// The files that may still print, with how many times: `report`'s own echo, and the modules
// not moved onto it yet.
const ALLOWED: [(&str, usize); 10] = [
    ("applog.rs", 1),
    ("draft_file.rs", 2),
    ("draft_store.rs", 9),
    ("executor.rs", 1),
    ("main.rs", 3),
    ("persisted.rs", 1),
    ("theme.rs", 2),
    ("update_install.rs", 2),
    ("updates.rs", 1),
    ("workspace.rs", 1),
];

// Counts the printing macros in each file under `dir`, by path relative to `root`; comment
// lines are skipped so prose may name a macro.
fn count(root: &Path, dir: &Path, out: &mut BTreeMap<String, usize>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            count(root, &path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let hits: usize = fs::read_to_string(&path)
                .unwrap()
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .map(|line| {
                    MACROS
                        .iter()
                        .map(|m| line.matches(m).count())
                        .sum::<usize>()
                })
                .sum();
            if hits > 0 {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                out.insert(name.replace('\\', "/"), hits);
            }
        }
    }
}

#[test]
fn the_app_reports_through_the_log_instead_of_printing() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    count(&src, &src, &mut found);
    let allowed: BTreeMap<String, usize> = ALLOWED
        .iter()
        .map(|(file, hits)| ((*file).to_owned(), *hits))
        .collect();
    assert_eq!(
        found, allowed,
        "call applog::report instead of printing; a file that stops printing leaves the list"
    );
}
