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
    c.restore_trashed(&trashed, &bin).expect("restores");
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
