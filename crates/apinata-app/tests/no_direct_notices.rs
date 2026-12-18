//! A notice may quote a name, a path or an error, so every one is built by a `ui` helper
//! that marks hidden characters; nothing else constructs the kit's notification directly.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

// The kit's constructors, each taking or leading to an unmarked message.
const CONSTRUCTORS: [&str; 6] = [
    "Notification::from(",
    "Notification::new(",
    "Notification::info(",
    "Notification::success(",
    "Notification::warning(",
    "Notification::error(",
];

// The file that may construct, with how many times: one per `ui` toast helper.
const ALLOWED: [(&str, usize); 1] = [("ui.rs", 3)];

// The kit's own push, which turns bare text into a toast; `ui::PushToast` takes only a built one.
const PUSH: [&str; 1] = ["push_notification("];

// Counts `needles` in each file under `dir`, by path relative to `root`; comment lines are
// skipped so prose may name one.
fn count(needles: &[&str], root: &Path, dir: &Path, out: &mut BTreeMap<String, usize>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            count(needles, root, &path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            let hits: usize = fs::read_to_string(&path)
                .unwrap()
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .map(|line| {
                    needles
                        .iter()
                        .map(|c| line.matches(c).count())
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
fn every_notice_is_built_by_a_ui_helper() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    count(&CONSTRUCTORS, &src, &src, &mut found);
    let allowed: BTreeMap<String, usize> = ALLOWED
        .iter()
        .map(|(file, hits)| ((*file).to_owned(), *hits))
        .collect();
    assert_eq!(
        found, allowed,
        "build notices with ui::info_toast, ui::warning_toast or ui::error_toast, which mark \
         hidden characters"
    );
}

#[test]
fn every_notice_is_shown_through_push_toast() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    count(&PUSH, &src, &src, &mut found);
    let allowed = BTreeMap::from([("ui.rs".to_owned(), 1)]);
    assert_eq!(
        found, allowed,
        "show notices with ui::PushToast::push_toast, which takes no bare text"
    );
}

// The kit keeps a toast's message to itself and draws it as plain text, so no test can read a
// drawn toast; the helpers are held to marking by their source instead.
#[test]
fn each_ui_helper_marks_the_message_it_is_given() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui.rs");
    let text = fs::read_to_string(ui).unwrap();
    let built: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .filter(|line| CONSTRUCTORS.iter().any(|c| line.contains(c)))
        .collect();
    assert_eq!(built.len(), 3, "{built:?}");
    for line in built {
        assert!(
            line.trim_end().ends_with("(display_safe_shared(message))"),
            "a toast built from an unmarked message: {line}"
        );
    }
}
