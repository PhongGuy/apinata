//! What a paste does with the comments of its files.

use crate::tree_support;

use apinata_core::{Collection, ItemPath};
use std::fs;
use tempfile::TempDir;
use tree_support::{ROOT, folder, ip, open, read, request, write};

/// `request(name, seq)` with a comment on a line of its own and one after a value.
fn told(name: &str, seq: u64) -> String {
    format!("# ask {name} first\n{}", request(name, seq))
        .replace("method: GET", "method: GET # not POST")
}

fn target() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("first.yml", &request("first", 1)),
    ])
}

#[test]
fn files_in_a_folder_are_copied_byte_for_byte() {
    let files = [
        (
            "f/x.yml",
            format!("\u{feff}{}", told("x", 4)).replace('\n', "\r\n"),
        ),
        ("f/g/folder.yml", format!("{}# end", folder("g", 9))),
        (
            "f/g/y.yml",
            "http: {url: 'https://x.test', method: GET} # c\n\n\ninfo: {type: http, name: y}"
                .to_owned(),
        ),
        (
            "f/app.yml",
            format!("# app\n{}", tree_support::item("app", "app", 2)),
        ),
    ];
    let mut all = vec![("opencollection.yml", ROOT)];
    all.extend(files.iter().map(|(rel, text)| (*rel, text.as_str())));
    let (_from, c) = open(&all);
    for for_cut in [false, true] {
        let (to, mut other) = target();
        let mut source = c.paste_source(&ip("f")).expect("source");
        if for_cut {
            source = source.for_cut().0;
        }
        other.paste(&ItemPath::root(), &source).expect("pastes");
        for (rel, text) in &files {
            assert_eq!(read(&to, rel), *text, "{rel}");
        }
        assert!(other.request(&ip("f/g/y.yml")).is_some());
    }
}

#[test]
fn the_pasted_item_keeps_all_but_its_name_and_seq() {
    let own = format!("# team\n{}docs: mine # why\n", folder("f", 5));
    let (_from, c) = open(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &told("x", 5)),
        ("f/folder.yml", &own),
    ]);
    let (to, mut other) = target();
    for _ in 0..2 {
        for rel in ["x.yml", "f"] {
            let source = c.paste_source(&ip(rel)).expect("source");
            other.paste(&ItemPath::root(), &source).expect("pastes");
        }
    }
    assert_eq!(read(&to, "x.yml"), told("x", 2));
    assert_eq!(read(&to, "f/folder.yml"), own.replace("seq: 5", "seq: 3"));
    let again = told("x", 4).replace("name: x\n", "name: x (copy)\n");
    assert_eq!(read(&to, "x (copy).yml"), again);
    let again = own.replace("name: f\n", "name: f (copy)\n");
    assert_eq!(read(&to, "f (copy)/folder.yml"), again);
    let x = other.request(&ip("x (copy).yml")).expect("in the tree");
    assert_eq!(
        (x.name(), x.seq(), x.is_dirty()),
        ("x (copy)", Some(4), false)
    );
}

// What someone wrote to the file since it was loaded is not the content that was copied.
#[test]
fn a_file_that_changed_since_it_was_loaded_is_written_from_what_was_loaded() {
    let (from, c) = open(&[("opencollection.yml", ROOT), ("f/x.yml", &request("x", 1))]);
    write(&from, "f/x.yml", &told("x", 1));
    let (to, mut other) = target();
    let source = c.paste_source(&ip("f")).expect("source");
    fs::remove_file(from.path().join("f/x.yml")).expect("rm");
    other.paste(&ItemPath::root(), &source).expect("pastes");
    assert!(!read(&to, "f/x.yml").contains('#'));
    assert!(!source.carried_comments());
}

#[test]
fn unsaved_edits_stay_out_and_the_saved_text_is_kept() {
    let (_from, mut c) = open(&[("opencollection.yml", ROOT), ("f/x.yml", &told("x", 1))]);
    let x = c.request_mut(&ip("f/x.yml")).expect("there");
    x.set_url("https://x.test/mine");
    let (to, mut other) = target();
    let source = c.paste_source(&ip("f")).expect("source");
    other.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(read(&to, "f/x.yml"), told("x", 1));
}

/// A current token and an old one. As numbers the last two read alike, but their digits differ.
const TOKENS: [(&str, &str); 2] = [
    ("new", "OLD"),
    (
        "1234567890123456789012345678901234567890123456",
        "1234567890123456789012345678901234567890123999",
    ),
];

/// A request with the token `current` and, above it, an `old` one that loading leaves out.
fn two_tokens(current: &str, old: &str) -> String {
    format!(
        "# c\nruntime:\n  auth:\n    type: bearer\n    token: {old}\n{}",
        one_token(current)
    )
}

fn one_token(current: &str) -> String {
    format!(
        "{}  auth:\n    type: bearer\n    token: {current}\n",
        request("x", 1)
    )
}

#[test]
fn a_token_that_loading_left_out_never_reaches_the_copy() {
    for (current, old) in TOKENS {
        for (cut, file) in [("x.yml", "x.yml"), ("f", "f/x.yml"), ("f", "f/g/x.yml")] {
            for added_later in [false, true] {
                let both = two_tokens(current, old);
                let first = if added_later {
                    &one_token(current)
                } else {
                    &both
                };
                let (from, mut c) = open(&[("opencollection.yml", ROOT), (file, first)]);
                write(&from, file, &both);
                c.reload();
                let (to, mut other) = target();
                for for_cut in [false, true] {
                    let mut source = c.paste_source(&ip(cut)).expect("source");
                    if for_cut {
                        source = source.for_cut().0;
                    }
                    let made = other.paste(&ItemPath::root(), &source).expect("pastes");
                    let at = file.replacen(cut, made.as_str(), 1);
                    let copy = read(&to, &at);
                    assert!(copy.contains("token: ") && !copy.contains(old), "{at}");
                    assert_eq!(copy.contains("token: new"), current == "new", "{at}");
                    assert!(!source.carried_comments(), "{at}");
                }
            }
        }
    }
}

#[test]
fn comments_are_reported_only_when_they_reach_another_collection() {
    let (_from, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &told("x", 1)),
        ("f/folder.yml", &format!("# c\n{}", folder("f", 2))),
        ("g/h/y.yml", &told("y", 1)),
        ("plain.yml", &request("plain", 4)),
        ("sign.yml", &request("a#b", 5)),
        (
            "alias.yml",
            &format!("{}note: &a x#y\nagain: *a # c\n", request("alias", 6)),
        ),
    ]);
    for (rel, comments) in [
        ("x.yml", true),
        ("f", true),
        ("g", true),
        ("plain.yml", false),
        ("sign.yml", false),
        ("alias.yml", true),
    ] {
        let source = c.paste_source(&ip(rel)).expect("source");
        assert!(!source.carried_comments(), "{rel}: nothing is pasted yet");
        let (_to, mut other) = target();
        other.paste(&ItemPath::root(), &source).expect("pastes");
        assert_eq!(source.carried_comments(), comments, "{rel}");
        c.paste(&ItemPath::root(), &source).expect("pastes");
        assert!(!source.carried_comments(), "{rel}: in its own collection");
    }
}

#[test]
fn a_file_that_changes_after_the_copy_is_pasted_as_it_was_copied() {
    let (from, mut c) = open(&[("opencollection.yml", ROOT), ("f/x.yml", &told("x", 1))]);
    let (to, mut other) = target();
    let (source, receipt) = c.paste_source(&ip("f")).expect("source").for_cut();
    let later = told("x", 1).replace("not POST", "or POST");
    write(&from, "f/x.yml", &later);
    other.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(read(&to, "f/x.yml"), told("x", 1));
    c.remove_copied(&ip("f"), &receipt).expect_err("kept");
    assert_eq!(read(&from, "f/x.yml"), later);
}

#[test]
fn a_paste_that_fails_reports_no_comments() {
    let (_from, c) = open(&[("opencollection.yml", ROOT), ("x.yml", &told("x", 1))]);
    let (_to, mut other) = target();
    let source = c.paste_source(&ip("x.yml")).expect("source");
    other.paste(&ItemPath::root(), &source).expect("pastes");
    assert!(source.carried_comments());
    other.paste(&ip("gone"), &source).expect_err("no folder");
    assert!(!source.carried_comments());
}

// Reading must take all of a text or none of it, or its own text would say more than was loaded.
#[test]
fn a_text_with_a_part_that_loading_would_pass_over_is_not_copied() {
    for text in [
        format!("{}http:\n  url: https://x.test/old\n", request("x", 1)),
        format!("{}---\ntoken: old\n", request("x", 1)),
        format!("{}...\ntoken: old\n", request("x", 1)),
    ] {
        let (_from, c) = open(&[
            ("opencollection.yml", ROOT),
            ("f/x.yml", &text),
            ("f/y.yml", &request("y", 2)),
        ]);
        c.paste_source(&ip("f/x.yml")).expect_err(&text);
        let source = c.paste_source(&ip("f")).expect("source");
        let (to, mut other) = target();
        other.paste(&ItemPath::root(), &source).expect("pastes");
        assert!(!tree_support::exists(&to, "f/x.yml"), "{text}");
        assert!(tree_support::exists(&to, "f/y.yml"));
    }
}

// The save wrote the file without its old block, so its text can be copied from then on.
#[test]
fn a_comment_added_after_a_save_that_dropped_the_old_block_is_copied() {
    for old in ["OLD", "new"] {
        let (from, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("f/x.yml", &two_tokens("new", old)),
        ]);
        let x = c.request_mut(&ip("f/x.yml")).expect("there");
        x.set_url("https://x.test/mine");
        x.save().expect("saves");
        let now = format!("# mine\n{}", read(&from, "f/x.yml"));
        write(&from, "f/x.yml", &now);
        c.reload();
        let (to, mut other) = target();
        let source = c.paste_source(&ip("f")).expect("source");
        other.paste(&ItemPath::root(), &source).expect("pastes");
        assert_eq!(read(&to, "f/x.yml"), now);
        assert!(source.carried_comments());
    }
}

// Loading only moves this block, so nothing is left out and the text can stay.
#[test]
fn an_old_auth_block_on_its_own_stays_where_it_is() {
    let old = |seq| {
        let auth = "runtime:\n  auth: # old\n    type: bearer\n    token: t\n";
        format!("{}{auth}", request("x", seq))
    };
    let (_from, c) = open(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &old(1)),
        ("f/x.yml", &old(1)),
    ]);
    let (to, mut other) = target();
    for (rel, file, seq) in [("x.yml", "x.yml", 2), ("f", "f/x.yml", 1)] {
        let source = c.paste_source(&ip(rel)).expect("source");
        other.paste(&ItemPath::root(), &source).expect("pastes");
        assert_eq!(read(&to, file), old(seq));
        assert!(source.carried_comments());
    }
}

#[test]
fn a_duplicate_has_no_token_that_loading_left_out() {
    for (current, old) in TOKENS {
        let text = two_tokens(current, old);
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("x.yml", &text),
            ("f/x.yml", &text),
        ]);
        c.clone_request(&ip("x.yml"), "x2").expect("duplicates");
        c.clone_folder(&ip("f"), "f2").expect("duplicates");
        for rel in ["x2.yml", "f2/x.yml"] {
            let copy = read(&dir, rel);
            assert!(copy.contains("token: ") && !copy.contains(old), "{rel}");
        }
    }
}

#[test]
fn a_duplicate_keeps_the_comments_of_every_file_without_unsaved_edits() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &told("x", 1)),
        ("f/folder.yml", &format!("# c\n{}", folder("f", 2))),
        ("f/y.yml", &told("y", 1)),
        ("f/z.yml", &told("z", 2)),
    ]);
    let z = c.request_mut(&ip("f/z.yml")).expect("there");
    z.set_url("https://x.test/mine");
    c.clone_request(&ip("x.yml"), "x2").expect("duplicates");
    c.clone_folder(&ip("f"), "f2").expect("duplicates");
    let x2 = told("x", 3).replace("name: x\n", "name: x2\n");
    assert_eq!(read(&dir, "x2.yml"), x2);
    let f2 = format!("# c\n{}", folder("f2", 4));
    assert_eq!(read(&dir, "f2/folder.yml"), f2);
    assert_eq!(read(&dir, "f2/y.yml"), told("y", 1));
    let z = read(&dir, "f2/z.yml");
    assert!(z.contains("x.test/mine") && !z.contains('#'), "{z}");
}

// The file or directory is taken but the display name is not, so both get a number.
#[test]
fn a_duplicate_with_a_numbered_name_keeps_its_comments() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &told("x", 1)),
        ("f/folder.yml", &format!("# c\n{}", folder("f", 2))),
    ]);
    write(&dir, "x2.yml", "taken");
    fs::create_dir(dir.path().join("f2")).expect("mkdir");
    let x = c.clone_request(&ip("x.yml"), "x2").expect("duplicates");
    let f = c.clone_folder(&ip("f"), "f2").expect("duplicates");
    let shown = c.request(&x).expect("in the tree").name().to_owned();
    assert_ne!(shown, "x2");
    let copy = told("x", 3).replace("name: x\n", &format!("name: {shown}\n"));
    assert_eq!(read(&dir, x.as_str()), copy);
    let shown = c.folder(&f).expect("in the tree").name().to_owned();
    assert_ne!(shown, "f2");
    let copy = format!("# c\n{}", folder(&shown, 4));
    assert_eq!(read(&dir, &format!("{f}/folder.yml")), copy);
    assert_eq!(read(&dir, "x2.yml"), "taken");
}

#[test]
fn a_duplicate_of_a_file_changed_or_gone_on_disk_is_what_was_loaded() {
    for gone in [false, true] {
        let text = request("x", 1);
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("x.yml", &text),
            ("f/x.yml", &text),
        ]);
        for rel in ["x.yml", "f/x.yml"] {
            write(&dir, rel, &format!("{text}docs: theirs # later\n"));
            if gone {
                fs::remove_file(dir.path().join(rel)).expect("rm");
            }
        }
        c.clone_request(&ip("x.yml"), "x2").expect("duplicates");
        c.clone_folder(&ip("f"), "f2").expect("duplicates");
        for rel in ["x2.yml", "f2/x.yml"] {
            let copy = read(&dir, rel);
            assert!(copy.contains("x.test") && !copy.contains("theirs"), "{rel}");
        }
    }
}

// An edit taken back leaves the content as it was saved, but the old block is still in the file.
#[test]
fn a_duplicate_with_an_edit_made_or_taken_back_has_no_old_token() {
    for (current, old) in TOKENS {
        for taken_back in [false, true] {
            let (dir, mut c) = open(&[
                ("opencollection.yml", ROOT),
                ("f/x.yml", &two_tokens(current, old)),
            ]);
            let x = c.request_mut(&ip("f/x.yml")).expect("there");
            let url = x.url().to_owned();
            x.set_url("https://x.test/mine");
            if taken_back {
                x.set_url(&url);
            }
            c.clone_request(&ip("f/x.yml"), "x2").expect("duplicates");
            c.clone_folder(&ip("f"), "f2").expect("duplicates");
            for rel in ["f/x2.yml", "f2/x.yml"] {
                let copy = read(&dir, rel);
                assert!(copy.contains("token: ") && !copy.contains(old), "{rel}");
                assert_eq!(copy.contains("x.test/mine"), !taken_back, "{rel}");
            }
        }
    }
}
