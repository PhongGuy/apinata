//! A new position or name changes that value in an item's file and no other byte.

use crate::tree_support;

use crate::import_update_support::FakeBin;
use apinata_core::{Collection, DropTarget, ItemPath};
use tempfile::TempDir;
use tree_support::{ROOT, disk_seq, folder, ip, open, read, request};

/// A file with all that a save would lose: comments, a number's last digit, an anchor and CRLF.
/// `seq` is the text after the colon.
fn rich(kind: &str, name: &str, seq: &str) -> String {
    let own = match kind {
        "folder" => String::new(),
        "http" => format!("http:\n  method: GET # c\n  url: https://x.test/{name}\n"),
        _ => format!("{kind}:\n  url: https://x.test/{name}\n"),
    };
    let info = format!("info: # c\n  name: {name} # c\n  type: {kind}\n  seq: {seq} # c\n");
    let rest = "\n\nnote: &n 1.10\nagain: *n # c";
    format!("# {name}\n{info}{own}{rest}").replace('\n', "\r\n")
}

/// The items of `siblings`: file, type and name.
const ITEMS: [(&str, &str, &str); 4] = [
    ("b.yml", "http", "b"),
    ("s.yml", "grpc", "s"),
    ("f/folder.yml", "folder", "f"),
    ("w.yml", "websocket", "w"),
];

/// A plain request `a.yml` at 1, then each of `ITEMS` in order, and a plain folder `t` at 6.
fn siblings() -> (TempDir, Collection) {
    let (a, t) = (request("a", 1), folder("t", 6));
    let texts: Vec<String> = (ITEMS.iter().zip(2..))
        .map(|((_, kind, name), seq)| rich(kind, name, &seq.to_string()))
        .collect();
    let mut files = vec![
        ("opencollection.yml", ROOT),
        ("a.yml", a.as_str()),
        ("t/folder.yml", t.as_str()),
    ];
    files.extend(
        ITEMS
            .iter()
            .zip(&texts)
            .map(|((file, ..), text)| (*file, text.as_str())),
    );
    open(&files)
}

/// Asserts that the files of `ITEMS` have these positions and are otherwise as `siblings` made
/// them, and that the tree says the same.
#[track_caller]
fn assert_seqs(dir: &TempDir, c: &Collection, seqs: [u64; 4]) {
    for ((file, kind, name), seq) in ITEMS.iter().zip(seqs) {
        assert_eq!(
            read(dir, file),
            rich(kind, name, &seq.to_string()),
            "{file}"
        );
    }
    let again = Collection::open(dir.path()).expect("opens");
    let root = [ItemPath::root()];
    assert_eq!(c.seq_record(&root), again.seq_record(&root));
}

#[test]
fn a_delete_and_its_undo_renumber_in_the_text() {
    let (dir, mut c) = siblings();
    let bin = FakeBin::new(true);
    let trashed = c.trash(&ip("a.yml"), &bin).expect("trashes");
    assert_seqs(&dir, &c, [1, 2, 3, 4]);
    let back = c.restore_trashed(&trashed, &bin).expect("restores");
    assert_eq!(back.renumber_failure(), None);
    assert_seqs(&dir, &c, [2, 3, 4, 5]);
    c.delete(&ip("a.yml")).expect("deletes");
    assert_seqs(&dir, &c, [1, 2, 3, 4]);
}

#[test]
fn a_move_in_the_folder_and_its_undo_renumber_in_the_text() {
    let (dir, mut c) = siblings();
    let before = c.seq_record(&[ItemPath::root()]);
    let to = DropTarget::Before(ip("a.yml"));
    c.move_item(&ip("w.yml"), to).expect("moves");
    assert_seqs(&dir, &c, [3, 4, 5, 1]);
    c.place(&ip("w.yml"), &ip("w.yml"), &before)
        .expect("puts back");
    assert_seqs(&dir, &c, [2, 3, 4, 5]);
}

#[test]
fn a_move_to_another_folder_renumbers_both_in_the_text() {
    for item in ["b.yml", "s.yml", "f"] {
        let (dir, mut c) = siblings();
        let before = c.seq_record(&[ItemPath::root(), ip("t")]);
        let moved = (c.move_item(&ip(item), DropTarget::Inside(ip("t")))).expect("moves");
        let (at, kind, name) = (ITEMS.iter())
            .find(|(file, ..)| file.starts_with(item))
            .expect("one of them");
        assert_eq!(read(&dir, &format!("t/{at}")), rich(kind, name, "1"));
        assert_eq!(disk_seq(&dir, "w.yml"), Some(4));
        assert_eq!(read(&dir, "w.yml"), rich("websocket", "w", "4"));
        c.place(&moved, &ip(item), &before).expect("puts back");
        assert_seqs(&dir, &c, [2, 3, 4, 5]);
    }
}

#[test]
fn a_sort_renumbers_in_the_text() {
    let (dir, mut c) = siblings();
    c.sort_by_name(&ItemPath::root()).expect("sorts");
    // `a`, `b`, `f`, `s`, `t`, `w`.
    assert_seqs(&dir, &c, [2, 4, 3, 6]);
}

#[test]
fn an_unsaved_edit_stays_unsaved_through_a_renumbering() {
    let (dir, mut c) = siblings();
    let b = c.request_mut(&ip("b.yml")).expect("there");
    b.set_url("https://x.test/mine");
    c.delete(&ip("a.yml")).expect("deletes");
    assert_seqs(&dir, &c, [1, 2, 3, 4]);
    let b = c.request_mut(&ip("b.yml")).expect("there");
    assert!(b.is_dirty() && b.url() == "https://x.test/mine");
    assert_eq!(b.seq(), Some(1));
    b.save().expect("saves");
    let text = read(&dir, "b.yml");
    assert!(
        text.contains("seq: 1\n") && text.contains("x.test/mine"),
        "{text}"
    );
}

#[test]
fn an_item_of_an_unknown_shape_is_renumbered_in_its_own_text() {
    // An app, and a GraphQL request without its `graphql` part, load as no request.
    let bare = |seq: &str| rich("folder", "z", seq).replace("type: folder", "type: graphql");
    let app = |seq: &str| rich("app", "z", seq);
    let texts: [&dyn Fn(&str) -> String; 2] = [&bare, &app];
    for text in texts {
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("z.yml", &text("1")),
            ("a.yml", &request("a", 2)),
        ]);
        let z = ip("z.yml");
        assert!(c.opaque_item(&z).is_some());
        c.sort_by_name(&ItemPath::root()).expect("sorts");
        assert_eq!(read(&dir, "z.yml"), text("2"));
        let before = c.seq_record(&[ItemPath::root()]);
        c.move_item(&z, DropTarget::Before(ip("a.yml")))
            .expect("moves");
        assert_eq!(read(&dir, "z.yml"), text("1"));
        c.place(&z, &z, &before).expect("puts back");
        assert_eq!(read(&dir, "z.yml"), text("2"));
    }
}

#[test]
fn a_first_seq_goes_in_before_the_tags_on_a_line_of_its_own() {
    for (kind, file) in [
        ("http", "b.yml"),
        ("app", "b.yml"),
        ("folder", "b/folder.yml"),
    ] {
        let text = rich(kind, "b", "1").replace("  seq: 1 # c", "  tags: [a] # c");
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", 1)),
            (file, &text),
        ]);
        c.sort_by_name(&ItemPath::root()).expect("sorts");
        let numbered = text.replace("  tags:", "  seq: 2\r\n  tags:");
        assert_eq!(read(&dir, file), numbered, "{kind}");
    }
}

/// `rich(kind, name, "1")`, where `name: <name>` is written as `line` instead.
fn named(kind: &str, name: &str, line: &str) -> String {
    rich(kind, name, "1").replace(&format!("name: {name} #"), &format!("name: {line} #"))
}

#[test]
fn a_rename_changes_the_name_in_the_text_and_so_does_its_undo() {
    for (kind, file, item, new) in [
        ("http", "b.yml", "b.yml", "new.yml"),
        ("graphql", "b.yml", "b.yml", "new.yml"),
        ("websocket", "b.yml", "b.yml", "new.yml"),
        ("folder", "b/folder.yml", "b", "new"),
    ] {
        for quoted in ["b", "'b'", "\"b\""] {
            let (dir, mut c) = open(&[
                ("opencollection.yml", ROOT),
                (file, &named(kind, "b", quoted)),
            ]);
            let before = c.seq_record(&[ItemPath::root()]);
            let renamed = c.rename(&ip(item), "new", true).expect("renames");
            assert_eq!(renamed, ip(new));
            let at = file.replacen(item, new, 1);
            assert_eq!(read(&dir, &at), named(kind, "b", "new"), "{kind}");
            c.place(&renamed, &ip(item), &before).expect("puts back");
            // The old name comes back as a save would spell it.
            assert_eq!(read(&dir, file), named(kind, "b", "b"), "{kind}");
        }
    }
}

#[test]
fn a_new_name_is_spelled_as_a_save_spells_it() {
    for (name, block, flow) in [
        ("404", "\"404\"", "\"404\""),
        ("a: b # c", "\"a: b # c\"", "\"a: b # c\""),
        ("it's", "it's", "\"it's\""),
    ] {
        for (text, spelled) in [
            ("info:\n  name: b # mine\n  type: http\n", block),
            ("info: {name: b, type: http} # mine\n", flow),
        ] {
            let text = format!("{text}http: {{url: u}} # c\n");
            let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("b.yml", &text)]);
            c.rename(&ip("b.yml"), name, false).expect("renames");
            let expected = text.replace("name: b", &format!("name: {spelled}"));
            assert_eq!(read(&dir, "b.yml"), expected);
            assert_eq!(c.request(&ip("b.yml")).expect("there").name(), name);
        }
    }
}

// No line can hold such a name, so the file is written afresh, and its comments go.
#[test]
fn a_name_over_several_lines_is_left_to_the_writer() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("b.yml", &rich("http", "b", "1")),
    ]);
    let b = ip("b.yml");
    c.rename(&b, "two\nlines", false).expect("renames");
    assert!(!read(&dir, "b.yml").contains('#'));
    assert_eq!(c.request(&b).expect("there").name(), "two\nlines");
    let text = "info:\n  name: |-\n    b\n  type: http\n# c\nhttp: {url: u}\n";
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("b.yml", text)]);
    c.rename(&b, "new", false).expect("renames");
    let afresh = "info:\n  name: new\n  type: http\n\nhttp:\n  url: u\n";
    assert_eq!(read(&dir, "b.yml"), afresh);
}

#[test]
fn an_unsaved_edit_stays_unsaved_through_a_rename_and_its_undo() {
    let (dir, mut c) = siblings();
    let before = c.seq_record(&[ItemPath::root()]);
    let b = c.request_mut(&ip("b.yml")).expect("there");
    b.set_url("https://x.test/mine");
    let renamed = c.rename(&ip("b.yml"), "new", true).expect("renames");
    let new = rich("http", "b", "2").replace("name: b", "name: new");
    assert_eq!(read(&dir, renamed.as_str()), new);
    assert!(c.request(&renamed).expect("there").is_dirty());
    c.place(&renamed, &ip("b.yml"), &before).expect("puts back");
    assert_seqs(&dir, &c, [2, 3, 4, 5]);
    let b = c.request_mut(&ip("b.yml")).expect("there");
    assert!(b.is_dirty() && b.url() == "https://x.test/mine");
    b.save().expect("saves");
    assert!(read(&dir, "b.yml").contains("x.test/mine"));
}

// Loading leaves the old block out, but it is still in a file that was only edited in place.
#[test]
fn an_old_token_stays_where_it_is_after_a_new_position_or_name() {
    type Step = fn(&mut Collection);
    let steps: [(&str, Step); 2] = [
        ("a delete", |c| c.delete(&ip("a.yml")).expect("deletes")),
        ("a rename", |c| {
            let renamed = c.rename(&ip("b.yml"), "new", false);
            assert_eq!(renamed.expect("renames"), ip("b.yml"));
        }),
    ];
    let auth = |token: &str| format!("  auth:\n    type: bearer\n    token: {token}\n");
    let text = format!(
        "# c\n{}{}runtime:\n{}",
        request("b", 2),
        auth("new"),
        auth("OLD")
    );
    for (what, step) in steps {
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", 1)),
            ("b.yml", &text),
        ]);
        step(&mut c);
        let now = read(&dir, "b.yml");
        assert!(
            now != text && now.contains("# c") && now.contains("OLD"),
            "{what}: {now}"
        );
        let (to, mut other) = open(&[("opencollection.yml", ROOT)]);
        let source = c.paste_source(&ip("b.yml")).expect("source");
        let pasted = other.paste(&ItemPath::root(), &source).expect("pastes");
        let (source, receipt) = source.for_cut();
        let cut = other.paste(&ItemPath::root(), &source).expect("pastes");
        let twin = c.clone_request(&ip("b.yml"), "twin").expect("duplicates");
        for copy in [
            read(&to, pasted.as_str()),
            read(&to, cut.as_str()),
            read(&dir, twin.as_str()),
        ] {
            assert!(
                copy.contains("token: new") && !copy.contains("OLD"),
                "{what}: {copy}"
            );
        }
        let err = c.remove_copied(&ip("b.yml"), &receipt).expect_err("kept");
        assert_eq!(err.to_string(), "it has settings that were not copied");
        assert_eq!(read(&dir, "b.yml"), now, "{what}");
    }
}

/// `rich(kind, name, ..)` without its `seq` line.
fn unnumbered(kind: &str, name: &str) -> String {
    rich(kind, name, "1").replace("  seq: 1 # c\r\n", "")
}

#[test]
fn an_undone_move_takes_out_each_seq_it_put_in() {
    let (a, texts) = (
        request("a", 1),
        ITEMS.map(|(_, kind, name)| unnumbered(kind, name)),
    );
    let mut files = vec![("opencollection.yml", ROOT), ("t/a.yml", a.as_str())];
    let own = ITEMS.iter().zip(&texts);
    files.extend(own.clone().map(|((file, ..), text)| (*file, text.as_str())));
    for (item, to) in [
        ("w.yml", DropTarget::Before(ip("b.yml"))),
        ("f", DropTarget::Before(ip("t/a.yml"))),
        ("s.yml", DropTarget::Inside(ip("t"))),
        ("b.yml", DropTarget::Inside(ip("t"))),
    ] {
        let (dir, mut c) = open(&files);
        let before = c.seq_record(&[ItemPath::root(), ip("t")]);
        let moved = c.move_item(&ip(item), to).expect("moves");
        assert_ne!(c.seq_record(&[ItemPath::root(), ip("t")]), before);
        c.place(&moved, &ip(item), &before).expect("puts back");
        for ((file, ..), text) in own.clone() {
            assert_eq!(read(&dir, file), *text, "{item}: {file}");
        }
        assert_eq!(read(&dir, "t/a.yml"), a);
        assert_eq!(c.seq_record(&[ItemPath::root(), ip("t")]), before);
    }
}

#[test]
fn an_undone_move_keeps_an_unsaved_edit_unsaved() {
    let text = unnumbered("http", "b");
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("b.yml", &text),
        ("t/folder.yml", &folder("t", 1)),
        ("t/x.yml", &request("x", 1)),
    ]);
    let before = c.seq_record(&[ItemPath::root(), ip("t")]);
    let b = c.request_mut(&ip("b.yml")).expect("there");
    b.set_url("https://x.test/mine");
    let moved = (c.move_item(&ip("b.yml"), DropTarget::Inside(ip("t")))).expect("moves");
    assert_eq!(disk_seq(&dir, "t/b.yml"), Some(2));
    c.place(&moved, &ip("b.yml"), &before).expect("puts back");
    assert_eq!(read(&dir, "b.yml"), text);
    let b = c.request_mut(&ip("b.yml")).expect("there");
    assert!(b.is_dirty() && b.seq().is_none());
    b.save().expect("saves");
    assert!(read(&dir, "b.yml").contains("x.test/mine"));
}

// The braces take a `seq` in but give none back, so the undo writes the file afresh.
#[test]
fn an_undone_move_of_an_item_in_braces_is_left_to_the_writer() {
    let text = "info: {name: b, type: http} # c\nhttp: {url: u}\n";
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("b.yml", text),
        ("t/x.yml", &request("x", 1)),
    ]);
    let before = c.seq_record(&[ItemPath::root(), ip("t")]);
    let moved = (c.move_item(&ip("b.yml"), DropTarget::Inside(ip("t")))).expect("moves");
    let numbered = text.replace("type: http}", "type: http, seq: 2}");
    assert_eq!(read(&dir, "t/b.yml"), numbered);
    c.place(&moved, &ip("b.yml"), &before).expect("puts back");
    let afresh = "info:\n  name: b\n  type: http\n\nhttp:\n  url: u\n";
    assert_eq!(read(&dir, "b.yml"), afresh);
}

#[test]
fn an_undone_move_takes_the_seq_out_of_an_item_of_an_unknown_shape() {
    let text = unnumbered("app", "b");
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("b.yml", &text),
        ("t/x.yml", &request("x", 1)),
    ]);
    let before = c.seq_record(&[ItemPath::root(), ip("t")]);
    let moved = (c.move_item(&ip("b.yml"), DropTarget::Inside(ip("t")))).expect("moves");
    assert!(c.opaque_item(&moved).is_some());
    assert_eq!(disk_seq(&dir, "t/b.yml"), Some(2));
    c.place(&moved, &ip("b.yml"), &before).expect("puts back");
    assert_eq!(read(&dir, "b.yml"), text);
}

#[test]
fn a_first_name_goes_in_before_the_type_on_a_line_of_its_own() {
    for (kind, file, item, to) in [
        ("http", "b.yml", "b.yml", "c.yml"),
        ("folder", "b/folder.yml", "b", "c"),
    ] {
        let text = rich(kind, "b", "1").replace("  name: b # c\r\n", "");
        let named = text.replace("  type:", "  name: new\r\n  type:");
        let files = [("opencollection.yml", ROOT), (file, text.as_str())];
        let (dir, mut c) = open(&files);
        c.rename(&ip(item), "new", false).expect("renames");
        assert_eq!(read(&dir, file), named, "{kind}");

        // An undo finds no name when another program took it out meanwhile.
        let at = file.replacen(item, to, 1);
        let (_other, recorded) = open(&[("opencollection.yml", ROOT), (&at, &named)]);
        let before = recorded.seq_record(&[ItemPath::root()]);
        let (dir, mut c) = open(&files);
        c.place(&ip(item), &ip(to), &before).expect("puts back");
        assert_eq!(read(&dir, &at), named, "{kind}");
    }
}
