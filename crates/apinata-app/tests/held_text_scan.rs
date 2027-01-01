//! A box that sends its text when it is left goes through `held_text::watch`, so its typing
//! shows as unsaved and a prompt never sends it.

use std::fs;
use std::path::Path;

// How many times each other file names the blur of a box, and why it may: these boxes belong to
// no request or settings tab, or their blur sends nothing.
const OTHERS: [(&str, usize, &str); 10] = [
    ("held_text.rs", 2, "the watch itself"),
    ("broken_view.rs", 1, "a file rename, ended when left"),
    (
        "request_editor/title_rename.rs",
        1,
        "a rename, ended when left",
    ),
    ("sidebar/mod.rs", 1, "a rename, ended when left"),
    ("input_rest.rs", 1, "moves the caret, sends nothing"),
    (
        "network_section.rs",
        1,
        "a host's check, whose text is sent as it is typed",
    ),
    (
        "env_table.rs",
        1,
        "environment tabs hold their typing by their own rule",
    ),
    ("runtime_vars.rs", 2, "runtime values, in no file"),
    (
        "variables_overview.rs",
        1,
        "a value sent to its own place, in a dialog",
    ),
    ("team_join.rs", 1, "a dialog's check of an address"),
];
const PREFERENCES: (&str, usize, &str) = ("preferences.rs", 2, "app settings, in no collection");

fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, usize)>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            walk(&path, root, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let count = (fs::read_to_string(&path).unwrap())
                .matches("InputEvent::Blur")
                .count();
            if count > 0 {
                let rel = path.strip_prefix(root).unwrap();
                out.push((rel.to_str().unwrap().replace('\\', "/"), count));
            }
        }
    }
}

#[test]
fn every_box_that_holds_text_is_watched_the_one_way() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    walk(&src, &src, &mut found);
    found.sort();
    let mut known: Vec<(String, usize)> = (OTHERS.iter().chain([&PREFERENCES]))
        .map(|(file, count, _)| ((*file).to_owned(), *count))
        .collect();
    known.sort();
    assert_eq!(
        found, known,
        "watch a box of a request or settings tab with held_text::watch"
    );
}
