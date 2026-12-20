//! A notice may quote a name, a path or an error, so every one is built by a `ui` helper
//! that marks hidden characters and draws the text as a live region a screen reader speaks;
//! nothing else constructs the kit's notification or holds its builder.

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

// The kit's message is plain text no screen reader reaches, so no helper sets one: each hands
// its message to `Notice::new`, the one place that marks it and keeps it for the live text.
#[test]
fn each_ui_helper_hands_its_message_to_the_notice() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui.rs");
    let text = fs::read_to_string(ui).unwrap();
    let code = || {
        text.lines()
            .filter(|line| !line.trim_start().starts_with("//"))
    };
    let built = code()
        .filter(|line| CONSTRUCTORS.iter().any(|c| line.contains(c)))
        .count();
    let wrapped: Vec<&str> = code().filter(|l| l.contains("Notice::new(")).collect();
    assert_eq!((built, wrapped.len()), (3, 3), "{wrapped:?}");
    for line in wrapped {
        assert!(
            line.contains(", message, "),
            "a toast without its text: {line}"
        );
    }
    let marks = "let text = display_safe_shared(message);";
    assert_eq!(code().filter(|l| l.trim() == marks).count(), 1);
}

// Calls of a method named `message` that pass something, by file. The ones allowed belong to
// other types; a toast has no such method, so its text cannot skip the live region.
const MESSAGE_SETTERS: [(&str, usize); 1] = [("changes_dialog.rs", 3)];

#[test]
fn no_notice_sets_the_kits_message() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    count(&[".message("], &src, &src, &mut found);
    let mut getters = BTreeMap::new();
    count(&[".message()"], &src, &src, &mut getters);
    for (file, hits) in getters {
        let left = found[&file] - hits;
        if left == 0 {
            found.remove(&file);
        } else {
            found.insert(file, left);
        }
    }
    let allowed: BTreeMap<String, usize> = MESSAGE_SETTERS
        .iter()
        .map(|(file, hits)| ((*file).to_owned(), *hits))
        .collect();
    assert_eq!(
        found, allowed,
        "a toast's text goes to a ui toast helper, which draws it as a live region"
    );
}

// Holding the kit's builder is what would let code set its content over the live text, and a
// drawn one is what an opaque button would need, so outside `ui` nothing names the type at all.
#[test]
fn only_ui_names_the_kits_notification() {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") && !path.ends_with("src/ui.rs") {
                for line in fs::read_to_string(&path).unwrap().lines() {
                    let held = line
                        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != ':')
                        .any(|word| {
                            word == "Notification" || word.ends_with("notification::Notification")
                        });
                    if held && !line.trim_start().starts_with("//") {
                        out.push(format!("{}: {}", path.display(), line.trim()));
                    }
                }
            }
        }
    }
    let mut held = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut held,
    );
    assert!(held.is_empty(), "use ui::Notice:\n{}", held.join("\n"));
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui.rs");
    let leaks: Vec<String> = fs::read_to_string(ui)
        .unwrap()
        .lines()
        .filter(|l| l.contains("-> Notification") || l.contains("pub note"))
        .map(str::to_owned)
        .collect();
    assert!(
        leaks.is_empty(),
        "ui hands out the kit's builder: {leaks:?}"
    );
}

// The one place a notice is recorded is the one place it is shown, so none bypasses the log,
// and its buttons are the log's actions: a closure handed the kit's toast could hide one.
#[test]
fn every_notice_is_recorded_where_it_is_shown() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = BTreeMap::new();
    count(&["notice_log::record("], &src, &src, &mut found);
    assert_eq!(found, BTreeMap::from([("ui.rs".to_owned(), 1)]));
    let ui = fs::read_to_string(src.join("ui.rs")).unwrap();
    let push = ui.find("fn push_toast(&mut self, toast: Notice, cx: &mut App) {");
    let body = &ui[push.expect("the push")..];
    let body = &body[..body.find("push_notification(").expect("the kit's push")];
    assert!(body.contains("crate::notice_log::record("), "{body}");
    assert!(
        !ui.contains("&mut Notification,"),
        "a notice hands out the kit's toast"
    );
}

// The text of every call of `name` in `source`, up to its closing bracket.
fn calls<'a>(source: &'a str, name: &str) -> Vec<&'a str> {
    let call = |at: usize| {
        let rest = &source[at..];
        let mut depth = 0;
        let end = rest.find(|c| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            c == ')' && depth == 0
        });
        &rest[..end.expect("a closed call")]
    };
    source.match_indices(name).map(|(at, _)| call(at)).collect()
}

// What a toast draws besides its text and its actions is a marker or a layer that watches the
// pointer: a button there would work in the toast and be missing from the log.
#[test]
fn a_notices_extra_content_holds_no_button() {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") {
                let text = fs::read_to_string(&path).unwrap();
                // Two ignored arguments tell a notice's content from a popover's or a dialog's.
                for name in [".content(move |_, _|", ".content(|_, _|", ".action_under("] {
                    out.extend(calls(&text, name).into_iter().map(str::to_owned));
                }
            }
        }
    }
    let mut drawn = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut drawn,
    );
    assert_eq!(drawn.len(), 7, "a new one needs a look: {drawn:#?}");
    for call in drawn {
        assert!(
            !call.contains("Button") && !call.contains("on_click"),
            "give the notice a NoticeAction: {call}"
        );
    }
}
