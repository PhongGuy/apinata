//! Removing the original of a cut once its copy is written: only what the copy holds goes, and a
//! source with anything else in it stays whole.

use crate::tree_support;

use apinata_core::watch::{Change, CollectionWatcher};
use apinata_core::{Collection, CopyReceipt, DropTarget, ItemPath, TreeError};
use std::fs;
use tempfile::TempDir;
use tree_support::{
    BROKEN, ROOT, changed_url, disk_seq, exists, folder, ip, item, open, read, request, write, yaml,
};

/// A target collection holding a copy of `rel` from `c`, and the receipt for it.
fn copied(c: &Collection, rel: &str) -> (TempDir, CopyReceipt) {
    let (dir, mut target) = open(&[("opencollection.yml", ROOT)]);
    let source = c.paste_source(&ip(rel)).expect("source");
    let (source, receipt) = source.for_cut();
    target.paste(&ItemPath::root(), &source).expect("pastes");
    (dir, receipt)
}

fn tree() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("f/folder.yml", &folder("f", 2)),
        ("f/x.yml", &request("x", 1)),
        ("f/soap.yml", &item("soap", "soap", 2)),
        ("f/g/folder.yml", &folder("g", 3)),
        ("f/g/y.yml", &request("y", 1)),
        ("z.yml", &request("z", 3)),
    ])
}

const TREE: [&str; 7] = [
    "a.yml",
    "f/folder.yml",
    "f/x.yml",
    "f/soap.yml",
    "f/g/folder.yml",
    "f/g/y.yml",
    "z.yml",
];

/// Every file of `tree`, as it reads now.
fn texts(dir: &TempDir) -> Vec<String> {
    TREE.iter().map(|rel| read(dir, rel)).collect()
}

/// The refusal's text, after checking that `f` lost and changed nothing.
#[track_caller]
fn kept(dir: &TempDir, c: &mut Collection, receipt: &CopyReceipt) -> String {
    let before = texts(dir);
    let err = c.remove_copied(&ip("f"), receipt).expect_err("kept");
    assert_eq!(texts(dir), before, "{err}");
    assert!(c.folder(&ip("f")).is_some(), "still in the tree");
    err.to_string()
}

#[test]
fn a_folder_with_files_that_were_not_copied_stays_whole_and_names_them() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("f", 1)),
        ("f/x.yml", &request("x", 1)),
        ("f/broken.yml", BROKEN),
        ("f/notes.txt", "keep me"),
    ]);
    let (target, receipt) = copied(&c, "f");
    let err = c.remove_copied(&ip("f"), &receipt).expect_err("kept");
    assert!(matches!(err, TreeError::NotCopied { .. }), "{err:?}");
    assert_eq!(
        err.to_string(),
        "\"broken.yml\" and \"notes.txt\" in it were not copied"
    );
    for rel in ["f/folder.yml", "f/x.yml", "f/broken.yml", "f/notes.txt"] {
        assert!(exists(&dir, rel), "{rel}");
    }
    assert!(exists(&target, "f/x.yml"));
}

#[test]
fn a_folder_that_was_copied_whole_goes_and_its_siblings_are_renumbered() {
    let (dir, mut c) = tree();
    let (target, receipt) = copied(&c, "f");
    c.remove_copied(&ip("f"), &receipt).expect("removes");
    assert!(!exists(&dir, "f") && c.folder(&ip("f")).is_none());
    assert_eq!(disk_seq(&dir, "z.yml"), Some(2));
    assert!(exists(&target, "f/g/y.yml") && exists(&target, "f/soap.yml"));
}

#[test]
fn a_single_request_goes_only_while_it_reads_as_it_was_copied() {
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "a.yml");
    write(&dir, "a.yml", &changed_url("a", 1));
    let err = c.remove_copied(&ip("a.yml"), &receipt).expect_err("kept");
    assert_eq!(err.to_string(), "it changed after it was copied");
    assert_eq!(read(&dir, "a.yml"), changed_url("a", 1));
    let (_target, receipt) = copied(&c, "a.yml");
    c.remove_copied(&ip("a.yml"), &receipt).expect("removes");
    assert!(!exists(&dir, "a.yml") && c.request(&ip("a.yml")).is_none());
}

#[test]
fn anything_the_copy_lacks_keeps_the_folder() {
    for (rel, named) in [
        ("f/.env", ".env"),
        ("f/.DS_Store", ".DS_Store"),
        ("f/.git/HEAD", ".git"),
        ("f/node_modules/p/index.js", "node_modules"),
        ("f/g/cert.pem", "g/cert.pem"),
        // The tree lists this directory as a folder, so the file in it is named.
        ("f/g/data/deep/rows.csv", "g/data/deep/rows.csv"),
        ("f/X.yml.bak", "X.yml.bak"),
    ] {
        let (dir, mut c) = tree();
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, "data").expect("write");
        c.reload();
        let (_target, receipt) = copied(&c, "f");
        let why = kept(&dir, &mut c, &receipt);
        assert_eq!(why, format!("\"{named}\" in it was not copied"));
        assert_eq!(fs::read_to_string(&path).expect("there"), "data");
    }
}

#[test]
fn a_file_or_folder_that_arrived_after_the_copy_keeps_the_source() {
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    write(&dir, "f/new.yml", &request("new", 9));
    fs::create_dir(dir.path().join("f/g/late")).expect("mkdir");
    assert_eq!(
        kept(&dir, &mut c, &receipt),
        "\"g/late\" and \"new.yml\" in it were not copied"
    );
}

#[test]
fn a_long_list_names_three_and_counts_the_rest() {
    let (dir, mut c) = tree();
    for name in ["1", "2", "3"] {
        write(&dir, &format!("f/{name}.txt"), "");
    }
    let (_target, receipt) = copied(&c, "f");
    let three = "\"1.txt\", \"2.txt\" and \"3.txt\" in it were not copied";
    assert_eq!(kept(&dir, &mut c, &receipt), three);
    for name in ["4", "5", "6", "7"] {
        write(&dir, &format!("f/{name}.txt"), "");
    }
    let more = "\"1.txt\", \"2.txt\", \"3.txt\" and 4 more in it were not copied";
    assert_eq!(kept(&dir, &mut c, &receipt), more);
}

#[test]
fn a_broken_folder_file_keeps_the_folder() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", BROKEN),
        ("f/x.yml", &request("x", 1)),
    ]);
    let (_target, receipt) = copied(&c, "f");
    let err = c.remove_copied(&ip("f"), &receipt).expect_err("kept");
    assert_eq!(err.to_string(), "\"folder.yml\" in it was not copied");
    assert_eq!(read(&dir, "f/folder.yml"), BROKEN);
    assert!(exists(&dir, "f/x.yml"));
}

// What counts as a change: anything but the app's own rewrite under another `seq`.
#[test]
fn every_rewrite_of_a_copied_file_but_a_renumbering_keeps_the_folder() {
    let read_as = request("x", 1);
    for (what, now) in [
        ("a value", changed_url("x", 1)),
        ("a comment", format!("# keep\n{read_as}")),
        (
            "a comment beside a new seq",
            format!("# keep\n{}", request("x", 7)),
        ),
        // Laid out as the app writes it, so only the `seq` is not one the app would give.
        (
            "a seq that is no number",
            "info:\n  name: x\n  type: http\n  seq: soon\n\nhttp:\n  method: GET\n  url: https://x.test/x\n".to_owned(),
        ),
        ("an unknown key", format!("{read_as}note: mine\n")),
        (
            "key order",
            read_as.replace("  name: x\n  type: http\n", "  type: http\n  name: x\n"),
        ),
        ("line endings", read_as.replace('\n', "\r\n")),
        ("no longer YAML", BROKEN.to_owned()),
        ("empty", String::new()),
    ] {
        assert_ne!(now, read_as, "{what}");
        let (dir, mut c) = tree();
        let (_target, receipt) = copied(&c, "f");
        write(&dir, "f/x.yml", &now);
        let why = kept(&dir, &mut c, &receipt);
        assert_eq!(why, "it changed after it was copied", "{what}");
    }
}

// Key order, line endings and flow style the source always had are no change, and the copy has
// them.
#[test]
fn an_untouched_source_goes_however_it_was_written() {
    let text = "http:\r\n  url: https://x.test/x\r\n  method: GET\r\nnote: {a: 1}\r\ninfo:\r\n  type: http\r\n  name: x\r\n";
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("f/x.yml", text)]);
    let (target, receipt) = copied(&c, "f");
    assert_eq!(read(&target, "f/x.yml"), text);
    c.remove_copied(&ip("f"), &receipt).expect("removes");
    assert!(!exists(&dir, "f"));
}

/// `request(name, seq)` with an auth block in each place that has a token: the current one and the
/// old one under `runtime`.
fn with_auth(name: &str, seq: u64, current: Option<&str>, old: Option<&str>) -> String {
    let auth = |token| format!("  auth:\n    type: bearer\n    token: {token}\n");
    let current = current.map(auth).unwrap_or_default();
    let old = old.map_or_else(String::new, |token| format!("runtime:\n{}", auth(token)));
    format!("{}{current}{old}", request(name, seq))
}

// Loading drops the old block when there is a current one, so the copy never had it.
#[test]
fn an_auth_block_that_loading_left_out_keeps_the_source() {
    let both = with_auth("x", 1, Some("new"), Some("old"));
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &both),
        ("f/folder.yml", &folder("f", 2)),
        ("f/g/x.yml", &both),
        ("f/y.yml", &request("y", 1)),
    ]);
    for (cut, file, why) in [
        ("a.yml", "a.yml", "it has settings that were not copied"),
        (
            "f",
            "f/g/x.yml",
            "\"g/x.yml\" in it has settings that were not copied",
        ),
    ] {
        let (_target, receipt) = copied(&c, cut);
        let err = c.remove_copied(&ip(cut), &receipt).expect_err(cut);
        assert!(matches!(err, TreeError::PartlyCopied { .. }), "{err:?}");
        assert_eq!(err.to_string(), why);
        assert_eq!(read(&dir, file), both, "{cut}");
    }
    assert!(exists(&dir, "f/y.yml") && exists(&dir, "f/folder.yml"));
}

#[test]
fn an_old_auth_block_the_copy_holds_keeps_nothing() {
    for (current, old) in [(None, "a"), (Some("a"), "a")] {
        let text = with_auth("x", 1, current, Some(old));
        let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("f/x.yml", &text)]);
        let (target, receipt) = copied(&c, "f");
        assert!(read(&target, "f/x.yml").contains("token: a"));
        c.remove_copied(&ip("f"), &receipt).expect("removes");
        assert!(!exists(&dir, "f"), "{current:?}");
    }
}

// Such an edit changes nothing the app shows, alone or beside a new `seq`.
#[test]
fn an_old_auth_block_added_from_outside_keeps_the_source_after_a_reload() {
    for seq in [1, 2] {
        let before = with_auth("x", 1, Some("new"), None);
        let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("x.yml", &before)]);
        let now = with_auth("x", seq, Some("new"), Some("old"));
        write(&dir, "x.yml", &now);
        c.reload();
        let (_target, receipt) = copied(&c, "x.yml");
        let err = c.remove_copied(&ip("x.yml"), &receipt).expect_err("kept");
        assert!(matches!(err, TreeError::PartlyCopied { .. }), "{err:?}");
        assert_eq!(read(&dir, "x.yml"), now, "{seq}");
    }
}

// Saving writes the file without the old block, so from then on the copy holds all of it.
#[test]
fn a_saved_request_no_longer_has_the_block_that_was_left_out() {
    let both = with_auth("x", 1, Some("new"), Some("old"));
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("x.yml", &both)]);
    let x = c.request_mut(&ip("x.yml")).expect("there");
    x.set_url("https://x.test/mine");
    x.save().expect("saves");
    assert!(!read(&dir, "x.yml").contains("old"));
    let (_target, receipt) = copied(&c, "x.yml");
    c.remove_copied(&ip("x.yml"), &receipt).expect("removes");
    assert!(!exists(&dir, "x.yml"));
}

/// `request("x", 1)` with a `note` set to `value`, given as it stands in the file.
fn noted(value: &str) -> String {
    format!("{}note: {value}\n", request("x", 1))
}

/// Cut a folder holding `text` deep in it and a request holding `text` itself. Each entry is the
/// cut item, the file with `text`, and how a refusal names that file.
fn alone_and_nested(text: &str) -> [(TempDir, Collection, &'static str, &'static str, String); 2] {
    let alone = open(&[("opencollection.yml", ROOT), ("x.yml", text)]);
    let nested = open(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("f", 1)),
        ("f/g/x.yml", text),
        ("f/y.yml", &request("y", 1)),
    ]);
    [
        (alone.0, alone.1, "x.yml", "x.yml", "it".to_owned()),
        (
            nested.0,
            nested.1,
            "f",
            "f/g/x.yml",
            "\"g/x.yml\" in it".to_owned(),
        ),
    ]
}

// Written plainly these would read as something else or not at all, so the copy needs the escapes
// and quotes of its original.
#[test]
fn text_that_needs_its_escapes_or_quotes_moves_with_a_cut() {
    for value in ["\"a\\u2028b\"", "\"a\\u0085b\"", "\"0b11\""] {
        let text = noted(value);
        for (dir, mut c, cut, file, _) in alone_and_nested(&text) {
            let (target, receipt) = copied(&c, cut);
            assert_eq!(yaml(&target, file)["note"], yaml(&dir, file)["note"]);
            c.remove_copied(&ip(cut), &receipt).expect(value);
            assert!(!exists(&dir, file), "{value}: {cut}");
        }
    }
}

// `1` and `1.0` are two keys that are both written `1`.
const TWO_KEYS: &str = "{1: a, 1.0: b}";

// The file changed on the disk since it was loaded, so the writer has to make the copy.
#[test]
fn a_copy_that_would_not_read_back_fails_the_paste_and_leaves_no_copy() {
    for (dir, c, cut, file, _) in alone_and_nested(&noted(TWO_KEYS)) {
        let now = noted("changed");
        write(&dir, file, &now);
        let (to, mut target) = open(&[("opencollection.yml", ROOT)]);
        for for_cut in [true, false] {
            let mut source = c.paste_source(&ip(cut)).expect("source");
            if for_cut {
                source = source.for_cut().0;
            }
            let err = (target.paste(&ItemPath::root(), &source)).expect_err("would not read back");
            let TreeError::Io { source: why, .. } = &err else {
                panic!("{err:?}")
            };
            assert_eq!(why.kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(
                why.to_string(),
                "not saved: the file would not read back correctly (note)"
            );
            let left = fs::read_dir(to.path()).expect("lists").count();
            assert_eq!(left, 1, "only opencollection.yml");
            assert!(target.folder(&ip("f")).is_none() && target.request(&ip("x.yml")).is_none());
        }
        assert_eq!(read(&dir, file), now);
    }
}

#[test]
fn what_the_writer_cannot_say_goes_along_as_it_is() {
    for value in [
        "0.12345678901234567890",
        "1.10",
        "3.0",
        "True",
        "Null",
        "!!binary aGk=",
        "!<tag:example.com,2026:x> x",
        "&a 1\nagain: *a",
        TWO_KEYS,
        // Read as a line break, which takes the spaces after it along.
        "\"a: x\u{2028}  b\"",
        "\"a\u{85}b\"",
    ] {
        let text = noted(value);
        for (dir, mut c, cut, file, _) in alone_and_nested(&text) {
            let (target, receipt) = copied(&c, cut);
            assert_eq!(read(&target, file), text, "{value}");
            c.remove_copied(&ip(cut), &receipt).expect(value);
            assert!(!exists(&dir, cut), "{value}");
        }
    }
}

// The paste gives the copy a name and a `seq` of its own, in place of whatever was there.
#[test]
fn a_name_or_seq_the_paste_replaces_keeps_the_source_unless_it_is_an_ordinary_one() {
    let x = request("x", 1);
    for text in [
        x.replace("name: x", "name: 404"),
        x.replace("name: x", "name: [x]"),
        x.replace("seq: 1", "seq: soon"),
        x.replace("seq: 1", "seq: -1"),
    ] {
        let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("x.yml", &text)]);
        let (_target, receipt) = copied(&c, "x.yml");
        let err = c.remove_copied(&ip("x.yml"), &receipt).expect_err(&text);
        assert_eq!(err.to_string(), "it has settings that were not copied");
        assert_eq!(read(&dir, "x.yml"), text);
    }
    for text in [
        "info:\n  name: 2024\n  type: folder\n",
        "info: mine\n",
        "info: [mine]\n",
    ] {
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("f/folder.yml", text),
            ("f/x.yml", &x),
        ]);
        let (_target, receipt) = copied(&c, "f");
        let err = c.remove_copied(&ip("f"), &receipt).expect_err(text);
        assert_eq!(
            err.to_string(),
            "\"folder.yml\" in it has settings that were not copied"
        );
        assert_eq!(read(&dir, "f/folder.yml"), text);
        assert!(exists(&dir, "f/x.yml"));
    }
    for info in ["", "info:\n", "info: ~\n", "info:\n  name: ~\n  seq: ~\n"] {
        let text = format!("{info}docs: mine\n");
        let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("f/folder.yml", &text)]);
        let (_target, receipt) = copied(&c, "f");
        c.remove_copied(&ip("f"), &receipt).expect(&text);
        assert!(!exists(&dir, "f"), "{text}");
    }
}

// Below the top the copy keeps these as they are.
#[test]
fn a_nested_name_that_is_no_text_goes_with_its_folder() {
    let numbered = request("x", 1).replace("name: x", "name: 404");
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/x.yml", &numbered),
        ("f/g/folder.yml", "info:\n  name: 2024\n  type: folder\n"),
    ]);
    let (target, receipt) = copied(&c, "f");
    assert!(read(&target, "f/x.yml").contains("name: 404\n"));
    c.remove_copied(&ip("f"), &receipt).expect("removes");
    assert!(!exists(&dir, "f"));
}

#[test]
fn a_file_that_only_looks_unlike_its_copy_goes() {
    let x = request("x", 1);
    for (what, text) in [
        ("quotes", noted("\"1.10\"")),
        ("single quotes", noted("'it''s'")),
        ("flow", noted("{a: [1, {b: 'x'}], c: []}")),
        ("null", noted("~")),
        ("nothing", noted("")),
        ("comments", format!("# one\n{}", noted("x # two"))),
        ("a literal block", noted("|\n  a: b\n\n    c\n")),
        ("a kept block", noted("|+\n  a\n\n")),
        ("a folded block", noted(">-\n  a\n  b\n\n  c")),
        ("a long quoted line", noted("\"a\\n b\\n and many more letters after it\"")),
        ("line endings", noted("|\n  a\n  b").replace('\n', "\r\n")),
        ("a byte order mark", format!("\u{feff}{x}")),
        ("document markers", format!("---\n{x}...\n")),
        ("a tab after a colon", noted("x").replace("note: ", "note:\t")),
        (
            "key order",
            "http:\n  url: https://x.test/x\n  method: GET\ninfo:\n  seq: 1\n  type: http\n  name: x\n".to_owned(),
        ),
        ("an old auth block", with_auth("x", 1, None, Some("a"))),
    ] {
        for (dir, mut c, cut, file, _) in alone_and_nested(&text) {
            let (_target, receipt) = copied(&c, cut);
            c.remove_copied(&ip(cut), &receipt)
                .unwrap_or_else(|e| panic!("{what}: {e}"));
            assert!(!exists(&dir, file), "{what}");
        }
    }
}

// A changed file can be cut again; what a copy cannot hold stays true, so that is said first.
#[test]
fn a_file_the_copy_cannot_hold_is_named_before_a_changed_one() {
    let (dir, mut c) = tree();
    for (rel, name) in [("f/soap.yml", "soap"), ("f/g/y.yml", "y")] {
        write(&dir, rel, &with_auth(name, 1, Some("new"), Some("old")));
    }
    c.reload();
    let (_target, receipt) = copied(&c, "f");
    write(&dir, "f/x.yml", &changed_url("x", 1));
    assert_eq!(
        kept(&dir, &mut c, &receipt),
        "\"g/y.yml\" and \"soap.yml\" in it have settings that were not copied"
    );
}

#[test]
fn files_copied_in_part_are_named_and_a_long_list_is_counted() {
    for (files, text) in [
        (&[][..], "it has settings that were not copied"),
        (&["x"], "\"x\" in it has settings that were not copied"),
        (
            &["a", "b"],
            "\"a\" and \"b\" in it have settings that were not copied",
        ),
        (
            &["a", "b", "c", "d", "e"],
            "\"a\", \"b\", \"c\" and 2 more in it have settings that were not copied",
        ),
    ] {
        let err = TreeError::PartlyCopied {
            item: ip("f"),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
        };
        assert_eq!(err.to_string(), text);
    }
}

/// Cut every item of `files` together, remove the originals one by one in the order of `items`,
/// and return what `watched` read just before its own turn.
fn remove_together(files: &[(&str, &str)], items: &[&str], watched: &str) -> String {
    let (dir, mut c) = open(files);
    let receipts: Vec<CopyReceipt> = items.iter().map(|rel| copied(&c, rel).1).collect();
    let mut seen = String::new();
    for (rel, receipt) in items.iter().zip(&receipts) {
        if watched.starts_with(rel) {
            seen = read(&dir, watched);
        }
        c.remove_copied(&ip(rel), receipt).expect(rel);
        assert!(!exists(&dir, rel), "{rel}");
    }
    seen
}

// Each removal renumbers the siblings still waiting for theirs, which rewrites their files.
#[test]
fn siblings_cut_together_all_go_though_each_removal_renumbers_the_rest() {
    let (a, b) = (request("a", 1), request("b", 2));
    let files = [
        ("opencollection.yml", ROOT),
        ("a.yml", a.as_str()),
        ("b.yml", b.as_str()),
        ("g/folder.yml", &folder("g", 3)),
    ];
    let b_then = remove_together(&files, &["a.yml", "b.yml", "g"], "b.yml");
    assert!(b_then.contains("seq: 1"), "{b_then}");
    let g_then = remove_together(&files, &["a.yml", "b.yml", "g"], "g/folder.yml");
    assert!(g_then.contains("seq: 1"), "{g_then}");
}

// Renumbering also gives a folder that had no `folder.yml` one, which the copy cannot hold.
#[test]
fn a_folder_renumbering_gave_a_folder_file_still_goes() {
    let x = request("x", 1);
    let files = [
        ("opencollection.yml", ROOT),
        ("h/x.yml", x.as_str()),
        ("i/x.yml", x.as_str()),
    ];
    let given = remove_together(&files, &["h", "i"], "i/folder.yml");
    assert_eq!(
        given,
        "info:\n  name: i\n  type: folder\n  seq: 1\n\nrequest: {}\n"
    );
}

#[test]
fn a_folder_file_someone_added_keeps_a_folder_that_had_none() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("h/x.yml", &request("x", 1))]);
    let (_target, receipt) = copied(&c, "h");
    let mine = "info:\n  name: h\n  type: folder\n  seq: 1\ndocs: mine\n";
    write(&dir, "h/folder.yml", mine);
    let err = c.remove_copied(&ip("h"), &receipt).expect_err("kept");
    assert_eq!(err.to_string(), "\"folder.yml\" in it was not copied");
    assert!(exists(&dir, "h/x.yml"));
}

#[test]
fn unsaved_edits_and_drafts_keep_the_source_and_stay() {
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    let x = c.request_mut(&ip("f/x.yml")).expect("there");
    x.set_url("https://x.test/mine");
    assert_eq!(kept(&dir, &mut c, &receipt), "it has unsaved edits");
    let x = c.request(&ip("f/x.yml")).expect("there");
    assert!(x.is_dirty() && x.url() == "https://x.test/mine");

    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    let draft = c.create_draft(&ip("f/g")).expect("draft");
    assert_eq!(kept(&dir, &mut c, &receipt), "it has unsaved edits");
    assert!(c.request(&draft).is_some(), "the draft stays");
}

// A `folder.yml` is read through a link, so its content is copied, and the link has not changed.
#[cfg(unix)]
#[test]
fn folder_files_that_always_were_links_are_named_as_links() {
    let (dir, _) = tree();
    for (rel, moved) in [("f/folder.yml", "f.txt"), ("f/g/folder.yml", "g.txt")] {
        let (at, moved) = (dir.path().join(rel), dir.path().join(moved));
        fs::rename(&at, &moved).expect("moves out");
        std::os::unix::fs::symlink(&moved, &at).expect("link");
    }
    let mut c = Collection::open(dir.path()).expect("opens");
    let (target, receipt) = copied(&c, "f");
    assert_eq!(disk_seq(&target, "f/g/folder.yml"), Some(3), "copied");
    let why = kept(&dir, &mut c, &receipt);
    assert_eq!(why, "\"folder.yml\" and \"g/folder.yml\" in it are links");
}

// The edits outlive their file, and the paste no longer reports them, so only this check does.
#[test]
fn edits_whose_file_vanished_keep_the_source_and_stay() {
    let (dir, mut c) = tree();
    let x = c.request_mut(&ip("f/x.yml")).expect("there");
    x.set_url("https://x.test/mine");
    fs::remove_file(dir.path().join("f/x.yml")).expect("rm");
    c.reload();
    let source = c.paste_source(&ip("f")).expect("source");
    assert!(!source.has_unsaved_edits(), "so the paste sends the cut");
    let (_, receipt) = source.for_cut();
    let err = c.remove_copied(&ip("f"), &receipt).expect_err("kept");
    assert_eq!(err.to_string(), "it has unsaved edits");
    let x = c.request(&ip("f/x.yml")).expect("still in the tree");
    assert!(x.is_dirty() && x.url() == "https://x.test/mine");
    assert!(exists(&dir, "f/soap.yml") && exists(&dir, "f/g/y.yml"));
}

#[test]
fn a_file_already_gone_does_not_stop_the_rest() {
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    fs::remove_file(dir.path().join("f/x.yml")).expect("rm");
    fs::remove_dir_all(dir.path().join("f/g")).expect("rm");
    c.remove_copied(&ip("f"), &receipt).expect("removes");
    assert!(!exists(&dir, "f"));
}

#[test]
fn a_second_removal_and_the_wrong_item_remove_nothing() {
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    let err = c.remove_copied(&ip("a.yml"), &receipt).expect_err("kind");
    assert!(matches!(err, TreeError::CopyChanged { .. }), "{err:?}");
    let err = c
        .remove_copied(&ItemPath::root(), &receipt)
        .expect_err("root");
    assert!(matches!(err, TreeError::InvalidMove { .. }), "{err:?}");
    c.remove_copied(&ip("f"), &receipt).expect("removes");
    let err = c.remove_copied(&ip("f"), &receipt).expect_err("gone");
    assert!(matches!(err, TreeError::NotFound { .. }), "{err:?}");
    assert!(exists(&dir, "a.yml") && exists(&dir, "z.yml"));
}

// The other collection lives inside the cut folder, so its copy does too.
#[test]
fn a_copy_written_inside_the_folder_survives() {
    let (dir, mut c) = tree();
    fs::create_dir(dir.path().join("f/inner")).expect("mkdir");
    write(&dir, "f/inner/opencollection.yml", ROOT);
    c.reload();
    let (source, receipt) = c.paste_source(&ip("f")).expect("source").for_cut();
    let mut inner = Collection::open(dir.path().join("f/inner")).expect("opens");
    inner.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(
        kept(&dir, &mut c, &receipt),
        "\"inner/f\" and \"inner/opencollection.yml\" in it were not copied"
    );
    assert!(exists(&dir, "f/inner/f/g/y.yml"));
}

// Staged on every system: on one where names differ only by case, the rename is all it takes.
#[test]
fn a_name_whose_case_changed_counts_as_not_copied() {
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    fs::rename(dir.path().join("f/soap.yml"), dir.path().join("f/Soap.yml")).expect("rename");
    let err = c.remove_copied(&ip("f"), &receipt).expect_err("kept");
    assert_eq!(err.to_string(), "\"Soap.yml\" in it was not copied");
    assert!(exists(&dir, "f/Soap.yml") && exists(&dir, "f/x.yml"));
}

#[test]
fn a_link_keeps_the_source_and_what_it_leads_to() {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};
    let out = TempDir::new().expect("tempdir");
    fs::write(out.path().join("y.yml"), request("y", 1)).expect("write");

    // An extra link, a copied file and a copied folder swapped for one, and the folder itself.
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    link_dir(out.path(), dir.path().join("f/shared")).expect("link");
    let why = kept(&dir, &mut c, &receipt);
    assert_eq!(why, "\"shared\" in it was not copied");

    for (rel, is_dir, why) in [
        ("f/x.yml", false, "\"x.yml\" in it is a link"),
        ("f/folder.yml", false, "\"folder.yml\" in it is a link"),
        ("f/g", true, "\"g\" in it is a link"),
        ("f", true, "it changed on disk, so nothing was deleted"),
        ("a.yml", false, "it is a link"),
    ] {
        let (dir, mut c) = tree();
        let cut = if rel == "a.yml" { "a.yml" } else { "f" };
        let (_target, receipt) = copied(&c, cut);
        let (at, moved) = (dir.path().join(rel), out.path().join(rel.replace('/', "-")));
        fs::rename(&at, &moved).expect("moves out");
        if is_dir {
            link_dir(&moved, &at).expect("link");
        } else {
            link_file(&moved, &at).expect("link");
        }
        let err = c.remove_copied(&ip(cut), &receipt).expect_err(rel);
        assert_eq!(err.to_string(), why, "{rel}");
        assert!(fs::symlink_metadata(&at).is_ok(), "{rel}: the link stays");
        assert!(moved.exists(), "{rel}: so does its target");
        assert!(!is_dir || fs::read_dir(&moved).expect("lists").count() > 0);
        let _ = fs::remove_dir_all(&moved);
        let _ = fs::remove_file(&moved);
    }
}

#[test]
fn a_read_only_file_never_costs_an_uncopied_one() {
    let (dir, mut c) = tree();
    let (target, receipt) = copied(&c, "f");
    let path = dir.path().join("f/x.yml");
    let mut mode = fs::metadata(&path).expect("stat").permissions();
    mode.set_readonly(true);
    fs::set_permissions(&path, mode).expect("chmod");
    // Some systems refuse to remove a read-only file; then the original is still there.
    match c.remove_copied(&ip("f"), &receipt) {
        Ok(()) => assert!(!exists(&dir, "f")),
        Err(e) => assert!(exists(&dir, "f/x.yml"), "{e}"),
    }
    assert!(exists(&target, "f/x.yml") && exists(&target, "f/g/y.yml"));
}

#[test]
fn a_receipt_does_not_print_what_was_copied() {
    let (_dir, c) = tree();
    let (_target, receipt) = copied(&c, "f");
    assert!(!format!("{receipt:?}").contains("x.test"));
}

#[cfg(unix)]
mod permissions {
    use super::*;
    use crate::common::ModeGuard;

    /// Whether this user ignores file modes, as root does; the failures below cannot be staged.
    fn unrestricted() -> bool {
        let dir = TempDir::new().expect("tempdir");
        let _locked = ModeGuard::set(dir.path(), 0o555);
        let free = fs::write(dir.path().join("probe"), "").is_ok();
        if free {
            eprintln!("skipped: permissions are not enforced for this user");
        }
        free
    }

    #[test]
    fn a_folder_that_cannot_be_read_keeps_the_source() {
        if unrestricted() {
            return;
        }
        let (dir, mut c) = tree();
        let (_target, receipt) = copied(&c, "f");
        let locked = ModeGuard::set(dir.path().join("f/g"), 0o000);
        let err = c.remove_copied(&ip("f"), &receipt).expect_err("kept");
        assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
        locked.restore();
        for rel in TREE {
            assert!(exists(&dir, rel), "{rel}");
        }
    }

    #[test]
    fn a_removal_that_stops_says_whether_anything_went() {
        if unrestricted() {
            return;
        }
        // Nothing in `f` can go, so nothing did.
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("f/folder.yml", &folder("f", 1)),
            ("f/x.yml", &request("x", 1)),
        ]);
        let (_target, receipt) = copied(&c, "f");
        let locked = ModeGuard::set(dir.path().join("f"), 0o555);
        let err = c.remove_copied(&ip("f"), &receipt).expect_err("stops");
        assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
        locked.restore();
        assert!(exists(&dir, "f/x.yml") && exists(&dir, "f/folder.yml"));

        // The files go, but the folder itself cannot leave its read-only parent.
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("p/folder.yml", &folder("p", 1)),
            ("p/f/folder.yml", &folder("f", 1)),
            ("p/f/x.yml", &request("x", 1)),
        ]);
        let (target, receipt) = copied(&c, "p/f");
        let _locked = ModeGuard::set(dir.path().join("p"), 0o555);
        let err = c.remove_copied(&ip("p/f"), &receipt).expect_err("stops");
        assert!(matches!(err, TreeError::PartlyDeleted { .. }), "{err:?}");
        let at = dir.path().join("p/f").display().to_string();
        let text = err.to_string();
        assert!(
            text.starts_with(&format!("only part of it was deleted: {at}: ")),
            "{text}"
        );
        assert!(exists(&target, "f/x.yml") && exists(&target, "f/folder.yml"));
    }
}

/// `request(name, seq)` with a comment on a line of its own and one after a value.
fn told(name: &str, seq: u64) -> String {
    format!("# ask {name} first\n{}", request(name, seq))
        .replace("method: GET", "method: GET # not POST")
}

#[test]
fn a_cut_takes_the_comments_along() {
    for (rel, file) in [("x.yml", "x.yml"), ("f", "f/x.yml")] {
        let (from, mut c) = open(&[("opencollection.yml", ROOT), (file, &told("x", 1))]);
        let (to, receipt) = copied(&c, rel);
        let removed = c.remove_copied(&ip(rel), &receipt);
        removed.expect("removes");
        assert!(!exists(&from, rel));
        assert_eq!(read(&to, file), told("x", 1));
    }
}

// Removing the first renumbers the second, whose file is then no longer the one that was copied.
#[test]
fn siblings_cut_together_keep_their_comments() {
    let (from, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &told("a", 1)),
        ("b.yml", &told("b", 2)),
        ("d/folder.yml", &format!("# c\n{}", folder("d", 3))),
    ]);
    let (to, mut other) = open(&[("opencollection.yml", ROOT)]);
    let items = ["a.yml", "b.yml", "d"];
    let taken = items.map(|rel| c.paste_source(&ip(rel)).expect("source").for_cut());
    for ((source, receipt), rel) in taken.iter().zip(items) {
        other.paste(&ItemPath::root(), source).expect("pastes");
        c.remove_copied(&ip(rel), receipt).expect(rel);
        assert!(!exists(&from, rel), "{rel}");
    }
    assert_eq!(read(&to, "a.yml"), told("a", 1));
    assert_eq!(read(&to, "b.yml"), told("b", 2));
    assert_eq!(
        read(&to, "d/folder.yml"),
        format!("# c\n{}", folder("d", 3))
    );
}

// Both are renumbered in their own text, so nothing is stripped that the copy would have to hold.
#[test]
fn a_sibling_cut_along_keeps_comments_beside_what_the_writer_cannot_say() {
    for note in ["note: 1.10 # c\n", "note: &a x # c\nagain: *a\n"] {
        let b = format!("{}{note}", request("b", 2));
        let (from, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", 1)),
            ("b.yml", &b),
        ]);
        let (to, mut other) = open(&[("opencollection.yml", ROOT)]);
        let items = ["a.yml", "b.yml"];
        let taken = items.map(|rel| c.paste_source(&ip(rel)).expect("source").for_cut());
        for ((source, receipt), rel) in taken.iter().zip(items) {
            other.paste(&ItemPath::root(), source).expect("pastes");
            c.remove_copied(&ip(rel), receipt).expect(rel);
            assert!(!exists(&from, rel), "{rel}");
        }
        assert_eq!(read(&to, "b.yml"), b);
    }
}

// Neither top file has a place for its new position, and one below is changed while it is copied.
#[test]
fn an_original_whose_comments_were_not_copied_stays_and_names_the_files() {
    let nowhere = told("x", 1).replace("seq: 1", "seq:");
    let (from, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &nowhere),
        ("f/folder.yml", "# c\ndocs: mine\n"),
        ("f/g/y.yml", &told("y", 1)),
        ("f/z.yml", &told("z", 1)),
    ]);
    for (rel, files, why) in [
        (
            "x.yml",
            &["x.yml"][..],
            "it has comments that were not copied",
        ),
        (
            "f",
            &["f/folder.yml", "f/g/y.yml", "f/z.yml"],
            "\"folder.yml\" and \"g/y.yml\" in it have comments that were not copied",
        ),
    ] {
        let before: Vec<String> = files.iter().map(|file| read(&from, file)).collect();
        write(&from, "f/g/y.yml", &request("y", 1));
        let (to, receipt) = copied(&c, rel);
        write(&from, "f/g/y.yml", &told("y", 1));
        let removed = c.remove_copied(&ip(rel), &receipt);
        let err = removed.expect_err(rel);
        assert!(
            matches!(err, TreeError::CommentsNotCopied { .. }),
            "{err:?}"
        );
        assert_eq!(err.to_string(), why);
        for (file, before) in files.iter().zip(before) {
            assert_eq!(read(&from, file), before);
            assert!(exists(&to, file));
        }
    }
}

// The same files without a comment lose nothing, so they go.
#[test]
fn a_file_the_writer_had_to_write_goes_when_it_has_no_comments() {
    let (from, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", "docs: \"a # b\"\n"),
    ]);
    let (_to, receipt) = copied(&c, "f");
    let removed = c.remove_copied(&ip("f"), &receipt);
    removed.expect("removes");
    assert!(!exists(&from, "f"));
}

#[test]
fn settings_that_were_not_copied_are_named_before_comments() {
    let (_from, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", "# c\ndocs: mine\n"),
        ("f/x.yml", &with_auth("x", 1, Some("new"), Some("old"))),
    ]);
    let (_to, receipt) = copied(&c, "f");
    let removed = c.remove_copied(&ip("f"), &receipt);
    assert_eq!(
        removed.expect_err("kept").to_string(),
        "\"x.yml\" in it has settings that were not copied"
    );
}

// The writer makes the copy of a file with both blocks, even of two that read alike.
#[test]
fn two_auth_blocks_that_read_alike_keep_an_original_with_more_to_lose() {
    let long = "1234567890123456789012345678901234567890123";
    let (current, old) = (format!("{long}456"), format!("{long}999"));
    let digits = with_auth("x", 1, Some(&current), Some(&old));
    let comment = format!("# c\n{}", with_auth("x", 1, Some("a"), Some("a")));
    for (text, why) in [
        (digits, "has settings that were not copied"),
        (comment, "has comments that were not copied"),
    ] {
        for (dir, mut c, cut, file, named) in alone_and_nested(&text) {
            let (target, receipt) = copied(&c, cut);
            let copy = read(&target, file);
            assert!(!copy.contains(&old) && !copy.contains("runtime"), "{copy}");
            let err = c.remove_copied(&ip(cut), &receipt).expect_err(why);
            assert_eq!(err.to_string(), format!("{named} {why}"));
            assert_eq!(read(&dir, file), text);
        }
    }
}

// Without a paste nothing says that the comments are anywhere else.
#[test]
fn a_receipt_that_was_never_pasted_keeps_an_original_with_comments() {
    let (from, mut c) = open(&[("opencollection.yml", ROOT), ("x.yml", &told("x", 1))]);
    let (_source, receipt) = c.paste_source(&ip("x.yml")).expect("source").for_cut();
    c.remove_copied(&ip("x.yml"), &receipt).expect_err("kept");
    assert_eq!(read(&from, "x.yml"), told("x", 1));
}

// A name over several lines cannot be replaced in place, so the writer makes a copy that needs
// another one.
#[test]
fn a_new_name_that_cost_the_comments_keeps_the_original() {
    let text = told("x", 1).replace("name: x", "name: x\n    y");
    let (from, mut c) = open(&[("opencollection.yml", ROOT), ("x.yml", &text)]);
    let (to, mut other) = open(&[("opencollection.yml", ROOT)]);
    let (source, receipt) = c.paste_source(&ip("x.yml")).expect("source").for_cut();
    other.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(read(&to, "x.yml"), text);
    let second = other.paste(&ItemPath::root(), &source).expect("pastes");
    assert!(!read(&to, second.as_str()).contains('#'));
    let removed = c.remove_copied(&ip("x.yml"), &receipt);
    assert_eq!(
        removed.expect_err("kept").to_string(),
        "it has comments that were not copied"
    );
    assert_eq!(read(&from, "x.yml"), text);
}

// The renumbering rewrites only the folder's own file, so the one in it still has its comment.
#[test]
fn a_folder_cut_after_a_sibling_stays_for_a_comment_in_it_that_was_not_copied() {
    let text = format!("# c\n{}", with_auth("x", 1, Some("a"), Some("a")));
    let (from, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("e/folder.yml", &folder("e", 1)),
        ("f/folder.yml", &folder("f", 2)),
        ("f/x.yml", &text),
    ]);
    let (_e, e) = copied(&c, "e");
    let (_f, f) = copied(&c, "f");
    c.remove_copied(&ip("e"), &e).expect("removes");
    assert_eq!(disk_seq(&from, "f/folder.yml"), Some(1));
    let removed = c.remove_copied(&ip("f"), &f);
    assert_eq!(
        removed.expect_err("kept").to_string(),
        "\"x.yml\" in it has comments that were not copied"
    );
    assert_eq!(read(&from, "f/x.yml"), text);
}

/// Cut `rel`, whose own file is `file`, together with a sibling before it whose original goes
/// first. The file has `at_copy` in it while it is copied, and `text` before and after. Returns
/// how the removal of `rel` ends, after checking that the sibling's removal rewrote the file.
fn cut_after_a_sibling(
    (rel, file): (&str, &str),
    text: &str,
    at_copy: &str,
) -> (TempDir, Collection, Result<(), TreeError>) {
    // The one that stays keeps the first position, so a file without a `seq` gets a new one too.
    let (first, siblings) = if rel == file {
        let [a, b] = ["a", "b"].map(|name| request(name, 1));
        ("a.yml", [("a.yml", a), ("b.yml", b)])
    } else {
        let [a, b] = ["a", "b"].map(|name| folder(name, 1));
        ("a", [("a/folder.yml", a), ("b/folder.yml", b)])
    };
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        (siblings[0].0, &siblings[0].1),
        (siblings[1].0, &siblings[1].1),
        (file, text),
    ]);
    let (_first, first_receipt) = copied(&c, first);
    write(&dir, file, at_copy);
    let (_target, receipt) = copied(&c, rel);
    write(&dir, file, text);
    c.remove_copied(&ip(first), &first_receipt)
        .expect("removes");
    let rewritten = read(&dir, file);
    assert_ne!(rewritten, text);
    // Only a file without a place for its new `seq` is written afresh, without its comments.
    let has_place = text.contains("seq: 3");
    assert_eq!(rewritten.contains('#'), has_place && text.contains('#'));
    let result = c.remove_copied(&ip(rel), &receipt);
    if result.is_err() {
        assert_eq!(read(&dir, file), rewritten);
    }
    (dir, c, result)
}

/// Asserts that the original stayed since its file is no longer the one that was copied.
#[track_caller]
fn changed_since(result: Result<(), TreeError>) {
    let err = result.expect_err("kept");
    assert!(matches!(err, TreeError::CopyChanged { .. }), "{err:?}");
}

// The writer made the copy of the changed file, so the comments are in the original only.
#[test]
fn an_original_restored_after_the_copy_and_then_renumbered_stays() {
    let f = format!("# c\n{}", folder("f", 3));
    for (rel, file, text, at_copy) in [
        ("x.yml", "x.yml", told("x", 3), changed_url("x", 3)),
        ("f", "f/folder.yml", f, folder("other", 3)),
    ] {
        let (_dir, _c, result) = cut_after_a_sibling((rel, file), &text, &at_copy);
        changed_since(result);
    }
}

// The new `seq` has no place in such a text, so the writer made the copy.
#[test]
fn a_renumbered_original_without_a_place_for_its_seq_stays_only_if_it_had_comments() {
    let plain = request("x", 3).replace("seq: 3", "seq:");
    let (dir, _c, result) = cut_after_a_sibling(("x.yml", "x.yml"), &plain, &plain);
    result.expect("removes");
    assert!(!exists(&dir, "x.yml"));
    let text = format!("# c\n{plain}");
    let (_dir, _c, result) = cut_after_a_sibling(("x.yml", "x.yml"), &text, &text);
    changed_since(result);
}

// No text of such a file is kept, so nothing shows what it had before it was renumbered. A second
// cut sees the file as it is, and then only a comment keeps it.
#[test]
fn renumbered_auth_blocks_that_read_alike_stay_until_they_are_cut_again() {
    let plain = with_auth("x", 3, Some("a"), Some("a"));
    for text in [format!("# c\n{plain}"), plain] {
        let (dir, mut c, result) = cut_after_a_sibling(("x.yml", "x.yml"), &text, &text);
        changed_since(result);
        let (_target, receipt) = copied(&c, "x.yml");
        let result = c.remove_copied(&ip("x.yml"), &receipt);
        if text.contains('#') {
            let err = result.expect_err("kept");
            assert!(
                matches!(err, TreeError::CommentsNotCopied { .. }),
                "{err:?}"
            );
            assert_eq!(read(&dir, "x.yml"), text.replace("seq: 3", "seq: 2"));
        } else {
            result.expect("removes");
            assert!(!exists(&dir, "x.yml"));
        }
    }
}

#[test]
fn a_renumbered_original_goes_whatever_form_its_seq_had() {
    for seq in ["3", "0x3", "3.0", "&s 3", "3 # c"] {
        let text = format!("# c\n{}note: 1.10\n", request("x", 3));
        let text = text.replace("seq: 3", &format!("seq: {seq}"));
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", 1)),
            ("b.yml", &request("b", 2)),
            ("x.yml", &text),
        ]);
        let (target, receipt) = copied(&c, "x.yml");
        c.move_item(&ip("x.yml"), DropTarget::Before(ip("a.yml")))
            .expect("moves");
        assert_eq!(disk_seq(&dir, "x.yml"), Some(1));
        c.move_item(&ip("x.yml"), DropTarget::After(ip("b.yml")))
            .expect("moves back");
        let plain = text.replace(seq.trim_start_matches("&s ").trim_end_matches(" # c"), "3");
        assert_eq!(read(&dir, "x.yml"), plain, "{seq}");
        c.remove_copied(&ip("x.yml"), &receipt).expect(seq);
        assert!(!exists(&dir, "x.yml"));
        assert!(read(&target, "x.yml").contains("note: 1.10"));
    }
}

// Both the paste and the renumbering put a number in its place, so the word is in neither.
#[test]
fn a_seq_that_is_no_number_keeps_a_renumbered_original() {
    let text = request("x", 3).replace("seq: 3", "seq: soon");
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("b.yml", &request("b", 1)),
        ("x.yml", &text),
    ]);
    let (_first, first) = copied(&c, "a.yml");
    let (_target, receipt) = copied(&c, "x.yml");
    c.remove_copied(&ip("a.yml"), &first).expect("removes");
    assert_ne!(read(&dir, "x.yml"), text);
    changed_since(c.remove_copied(&ip("x.yml"), &receipt));
    assert!(exists(&dir, "x.yml"));
}

// The app reads the comment only after it took the copy.
#[test]
fn a_comment_added_during_the_paste_stays_with_the_original() {
    for with_seq in [2, 5] {
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", 1)),
            ("x.yml", &request("x", 2)),
            ("z.yml", &request("z", 9)),
        ]);
        let items = ["a.yml", "x.yml"];
        let added = format!("# KEEP\n{}", request("x", with_seq));
        let taken = items.map(|rel| c.paste_source(&ip(rel)).expect("source").for_cut());
        write(&dir, "x.yml", &added);
        let (to, mut other) = open(&[("opencollection.yml", ROOT)]);
        for (source, _) in &taken {
            other.paste(&ItemPath::root(), source).expect("pastes");
        }
        c.reload();
        c.remove_copied(&ip("a.yml"), &taken[0].1).expect("removes");
        changed_since(c.remove_copied(&ip("x.yml"), &taken[1].1));
        assert_eq!(read(&dir, "x.yml"), format!("# KEEP\n{}", request("x", 1)));
        assert!(!read(&to, "x.yml").contains("KEEP"));
    }
}

// What a renumbering in the file's own text makes of it, written by hand.
#[test]
fn an_original_with_another_seq_goes_and_one_with_more_stays() {
    let text = format!("# c\n{}note: 1.10\n", request("x", 3));
    for (seq, goes) in [
        ("seq: 2", true),
        ("seq: 2 # new", false),
        ("seq: 2\n", false),
        ("seq: \"2\"", false),
        ("seq: 0x2", false),
    ] {
        let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("x.yml", &text)]);
        let (target, receipt) = copied(&c, "x.yml");
        write(&dir, "x.yml", &text.replace("seq: 3", seq));
        let result = c.remove_copied(&ip("x.yml"), &receipt);
        assert_eq!(exists(&dir, "x.yml"), !goes, "{seq}");
        if goes {
            result.expect("removes");
            assert_eq!(read(&target, "x.yml"), text.replace("seq: 3", "seq: 1"));
        } else {
            changed_since(result);
        }
    }
}

// The app watches every folder of an open collection. On Windows that keeps a handle on each,
// which may let a removed folder linger in the one above it.
#[test]
fn a_watched_folder_goes_with_the_folders_in_it() {
    for _ in 0..5 {
        let (dir, mut c) = tree();
        let (_target, receipt) = copied(&c, "f");
        let (tx, placed) = std::sync::mpsc::channel();
        let (root, dirs) = (dir.path().to_path_buf(), c.watch_dirs());
        let _watcher = CollectionWatcher::start(root, dirs.into_iter().collect(), move |change| {
            let _ = tx.send(change);
        })
        .expect("watches");
        // The first report comes once the watches are placed, and names what was there before.
        let first = placed.recv_timeout(std::time::Duration::from_secs(10));
        assert!(matches!(first, Ok(Change::Paths(_))), "{first:?}");
        c.remove_copied(&ip("f"), &receipt).expect("removes");
        assert!(!exists(&dir, "f"));
    }
}

#[cfg(windows)]
#[test]
fn a_read_only_folder_goes() {
    let (dir, mut c) = tree();
    let (_target, receipt) = copied(&c, "f");
    let folder = dir.path().join("f/g");
    let mut flags = fs::metadata(&folder).expect("stat").permissions();
    flags.set_readonly(true);
    fs::set_permissions(&folder, flags).expect("sets the flag");
    c.remove_copied(&ip("f"), &receipt).expect("removes");
    assert!(!exists(&dir, "f"));
}
