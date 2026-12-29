//! A moved item lands where the tree shows it was put, whatever seqs the files hold, and a move
//! that is refused or changes nothing writes no file.

use crate::tree_support;

use apinata_core::{Collection, DropTarget, ItemPath, TreeError};
use std::fs;
use tempfile::TempDir;
use tree_support::{
    BROKEN, ROOT, changed_url, disk_seq, folder, ip, item, listing, open, read, reload, request,
    write,
};

/// A file of `kind` with this seq, or with none.
fn file(kind: &str, name: &str, seq: Option<u64>) -> String {
    let text = match kind {
        "folder" => folder(name, 1),
        "http" => request(name, 1),
        other => item(other, name, 1),
    };
    let line = seq.map_or_else(String::new, |n| format!("  seq: {n}\n"));
    text.replace("  seq: 1\n", &line)
}

fn open_files(files: &[(&str, String)]) -> (TempDir, Collection) {
    let mut all = vec![("opencollection.yml", ROOT)];
    all.extend(files.iter().map(|(p, t)| (*p, t.as_str())));
    open(&all)
}

/// The rows of `dir` that take a place, in the order shown.
fn shown(c: &Collection, dir: &ItemPath) -> Vec<String> {
    let rows = c.folder(dir).expect("a folder").siblings();
    (rows.iter())
        .filter(|s| s.is_orderable())
        .map(|s| c.item_path(s.path()).expect("inside").to_string())
        .collect()
}

/// Every row of `dir` in the order shown, those that take no place too.
fn rows(c: &Collection, dir: &ItemPath) -> Vec<String> {
    let rows = c.folder(dir).expect("a folder").siblings();
    (rows.iter())
        .map(|s| c.item_path(s.path()).expect("inside").to_string())
        .collect()
}

fn root() -> ItemPath {
    ItemPath::root()
}

fn seqs(dir: &TempDir, paths: &[&str]) -> Vec<Option<u64>> {
    paths.iter().map(|p| disk_seq(dir, p)).collect()
}

#[test]
fn a_drop_among_requests_that_share_a_seq_lands_where_it_was_put() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "Mike", Some(1))),
        ("b.yml", file("http", "Zulu", Some(1))),
        ("c.yml", file("http", "Alpha", Some(1))),
    ]);
    c.move_item(&ip("a.yml"), DropTarget::After(ip("c.yml")))
        .expect("moves");
    assert_eq!(shown(&c, &root()), ["b.yml", "c.yml", "a.yml"]);
    let stored = seqs(&dir, &["a.yml", "b.yml", "c.yml"]);
    assert_eq!(stored, [Some(3), Some(1), Some(2)]);
}

#[test]
fn a_request_without_a_seq_gets_one_even_when_it_is_1() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", None)),
        ("b.yml", file("http", "b", Some(1))),
    ]);
    assert_eq!(shown(&c, &root()), ["b.yml", "a.yml"]);
    c.move_item(&ip("a.yml"), DropTarget::Before(ip("b.yml")))
        .expect("moves");
    assert_eq!(read(&dir, "a.yml"), file("http", "a", Some(1)));
    assert_eq!(read(&dir, "b.yml"), file("http", "b", Some(2)));
}

#[test]
fn folders_move_from_the_order_of_their_directories() {
    let (dir, mut c) = open_files(&[
        ("x/folder.yml", file("folder", "Charlie", None)),
        ("y/folder.yml", file("folder", "Bravo", None)),
        ("z/folder.yml", file("folder", "Alpha", None)),
    ]);
    assert_eq!(shown(&c, &root()), ["x", "y", "z"]);
    c.move_item(&ip("x"), DropTarget::After(ip("y")))
        .expect("moves");
    assert_eq!(shown(&c, &root()), ["y", "x", "z"]);
    assert_eq!(seqs(&dir, &["x", "y", "z"]), [Some(2), Some(1), Some(3)]);
}

#[test]
fn a_move_to_another_folder_numbers_both_places_from_the_order_shown() {
    let (dir, mut c) = open_files(&[
        ("f/folder.yml", file("folder", "F", None)),
        ("f/p.yml", file("http", "Q", Some(1))),
        ("f/q.yml", file("http", "P", Some(1))),
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(1))),
        ("c.yml", file("http", "c", None)),
    ]);
    let moved = c
        .move_item(&ip("a.yml"), DropTarget::After(ip("f/p.yml")))
        .expect("moves");
    assert_eq!(moved, ip("f/a.yml"));
    assert_eq!(shown(&c, &ip("f")), ["f/p.yml", "f/a.yml", "f/q.yml"]);
    assert_eq!(shown(&c, &root()), ["f", "b.yml", "c.yml"]);
    let inside = seqs(&dir, &["f/p.yml", "f/a.yml", "f/q.yml"]);
    assert_eq!(inside, [Some(1), Some(2), Some(3)]);
    let left = seqs(&dir, &["b.yml", "f", "c.yml"]);
    assert_eq!(left, [Some(1), Some(2), Some(3)]);
}

#[test]
fn a_move_that_changes_nothing_writes_nothing() {
    let moves = [
        ("b.yml", DropTarget::After(ip("a.yml"))),
        ("c.yml", DropTarget::End(root())),
        // Folders are shown above requests, so this is where it already is.
        ("a.yml", DropTarget::After(ip("f"))),
        ("a.yml", DropTarget::Inside(root())),
    ];
    for (from, to) in moves {
        let (dir, mut c) = open_files(&[
            ("f/folder.yml", file("folder", "f", Some(9))),
            ("a.yml", file("http", "a", Some(1))),
            ("b.yml", file("http", "b", Some(1))),
            ("c.yml", file("http", "c", None)),
        ]);
        // A write of any sibling would be refused, as they all changed on disk since.
        for name in ["a", "b", "c"]
            .iter()
            .filter(|n| format!("{n}.yml") != from)
        {
            write(&dir, &format!("{name}.yml"), &changed_url(name, 1));
        }
        let before = listing(dir.path());
        let moved = c.move_item(&ip(from), to.clone()).expect("nothing to do");
        assert_eq!(moved, ip(from), "{to:?}");
        assert_eq!(listing(dir.path()), before, "{from} {to:?}");
    }
}

#[test]
fn a_sibling_without_a_seq_that_changed_on_disk_stops_the_move() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", None)),
        ("c.yml", file("http", "c", Some(2))),
    ]);
    write(&dir, "b.yml", &changed_url("b", 1));
    let before = listing(dir.path());
    let err = c
        .move_item(&ip("a.yml"), DropTarget::After(ip("b.yml")))
        .expect_err("b.yml would be written");
    assert!(matches!(err, TreeError::Conflict { .. }), "{err:?}");
    assert_eq!(listing(dir.path()), before);
}

/// A move into `f` renumbers a sibling in each folder, and either may have changed since.
#[test]
fn a_sibling_changed_on_disk_in_either_folder_stops_a_move_between_them() {
    for (changed, name, seq) in [("f/q.yml", "q", 2), ("b.yml", "b", 2)] {
        let (dir, mut c) = open_files(&[
            ("a.yml", file("http", "a", Some(1))),
            ("b.yml", file("http", "b", Some(2))),
            ("f/folder.yml", file("folder", "f", Some(3))),
            ("f/p.yml", file("http", "p", Some(1))),
            ("f/q.yml", file("http", "q", Some(2))),
        ]);
        write(&dir, changed, &changed_url(name, seq));
        let before = listing(dir.path());
        let err = c
            .move_item(&ip("a.yml"), DropTarget::Before(ip("f/p.yml")))
            .expect_err(changed);
        assert!(
            matches!(err, TreeError::Conflict { .. }),
            "{changed}: {err:?}"
        );
        assert_eq!(listing(dir.path()), before, "{changed}");
    }
}

#[cfg(unix)]
#[test]
fn a_reorder_that_stops_halfway_says_so() {
    let (dir, mut c) = open_files(&[
        ("RO/folder.yml", file("folder", "RO", Some(9))),
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
    ]);
    let ro = dir.path().join("RO");
    let _g = crate::common::ModeGuard::set(&ro, 0o555);
    if fs::write(ro.join("probe"), "").is_ok() {
        return; // running as root: permissions do not block writes
    }
    let err = c
        .move_item(&ip("b.yml"), DropTarget::Before(ip("a.yml")))
        .expect_err("RO cannot be numbered");
    assert!(matches!(err, TreeError::OrderNotSaved { .. }), "{err:?}");
    assert_eq!(
        disk_seq(&dir, "a.yml"),
        Some(2),
        "written before it stopped"
    );
    assert_eq!(disk_seq(&dir, "RO"), Some(9));
}

fn with_unorderable() -> (TempDir, Collection) {
    open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
        ("f/folder.yml", file("folder", "f", Some(3))),
        ("f/p.yml", file("http", "p", Some(1))),
        ("f/odd.yml", file("soap", "odd", Some(2))),
        ("s.yml", file("soap", "s", Some(4))),
        ("x/folder.yml", BROKEN.to_owned()),
    ])
}

#[test]
fn a_place_beside_an_item_without_an_order_is_refused_before_any_write() {
    let cases = [
        ("a.yml", DropTarget::Before(ip("s.yml")), "s.yml"),
        ("a.yml", DropTarget::After(ip("x")), "x"),
        ("a.yml", DropTarget::After(ip("f/odd.yml")), "f/odd.yml"),
        ("s.yml", DropTarget::Before(ip("a.yml")), "s.yml"),
        ("s.yml", DropTarget::After(ip("f/p.yml")), "s.yml"),
        ("s.yml", DropTarget::End(root()), "s.yml"),
        ("x", DropTarget::After(ip("f")), "x"),
        ("x", DropTarget::End(root()), "x"),
    ];
    let (dir, mut c) = with_unorderable();
    let before = listing(dir.path());
    for (from, to, named) in cases {
        let err = c.move_item(&ip(from), to.clone()).expect_err("refused");
        let TreeError::Unorderable { item } = &err else {
            panic!("{from} {to:?}: {err:?}")
        };
        assert_eq!(item, &ip(named), "{from} {to:?}");
        assert_eq!(
            err.to_string(),
            format!(
                "`{named}` cannot be put in order or moved past: its file is broken, missing or of \
                 an unknown type, so nothing was moved"
            )
        );
        assert_eq!(listing(dir.path()), before, "{from} {to:?}");
    }
}

#[test]
fn an_item_without_an_order_moves_into_another_folder_as_it_is() {
    for to in [DropTarget::Inside(ip("f")), DropTarget::End(ip("f"))] {
        for (from, moved, file) in [
            ("s.yml", "f/s.yml", "f/s.yml"),
            ("x", "f/x", "f/x/folder.yml"),
        ] {
            let (dir, mut c) = with_unorderable();
            let text = match from {
                "x" => BROKEN.to_owned(),
                _ => read(&dir, from),
            };
            let at = c.move_item(&ip(from), to.clone()).expect("moves");
            assert_eq!(at, ip(moved), "{to:?}");
            assert_eq!(read(&dir, file), text, "{to:?}");
            assert_eq!(
                seqs(&dir, &["a.yml", "b.yml", "f/p.yml"]),
                [Some(1), Some(2), Some(1)]
            );
        }
    }
}

#[test]
fn a_place_beside_a_request_whose_file_is_gone_is_refused() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
        ("c.yml", file("http", "c", Some(3))),
    ]);
    c.request_mut(&ip("a.yml")).expect("a").set_method("POST");
    fs::remove_file(dir.path().join("a.yml")).expect("rm");
    reload(&dir, &mut c, "a.yml");
    let before = listing(dir.path());
    let err = c
        .move_item(&ip("c.yml"), DropTarget::Before(ip("a.yml")))
        .expect_err("a.yml is only a draft now");
    assert!(matches!(err, TreeError::Unorderable { .. }), "{err:?}");
    assert_eq!(listing(dir.path()), before);
}

#[test]
fn an_item_put_last_leaves_numbered_siblings_alone() {
    let (dir, mut c) = open_files(&[
        ("x/folder.yml", file("folder", "X", Some(2))),
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(1))),
        ("c.yml", file("http", "c", Some(6))),
    ]);
    c.move_item(&ip("a.yml"), DropTarget::End(root()))
        .expect("moves");
    assert_eq!(shown(&c, &root()), ["x", "b.yml", "c.yml", "a.yml"]);
    let stored = seqs(&dir, &["x", "a.yml", "b.yml", "c.yml"]);
    assert_eq!(stored, [Some(2), Some(7), Some(1), Some(6)]);
}

#[test]
fn an_item_put_last_goes_below_a_request_without_a_seq() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("f/folder.yml", file("folder", "f", Some(2))),
        ("f/p.yml", file("http", "p", Some(1))),
        ("f/q.yml", file("http", "q", None)),
    ]);
    c.move_item(&ip("a.yml"), DropTarget::End(ip("f")))
        .expect("moves");
    assert_eq!(shown(&c, &ip("f")), ["f/p.yml", "f/q.yml", "f/a.yml"]);
    let stored = seqs(&dir, &["f/p.yml", "f/q.yml", "f/a.yml"]);
    assert_eq!(stored, [Some(1), Some(2), Some(3)]);
}

#[test]
fn the_end_of_something_that_is_no_other_folder_is_refused() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
        ("f/folder.yml", file("folder", "f", Some(3))),
        ("f/g/folder.yml", file("folder", "g", Some(1))),
    ]);
    let before = listing(dir.path());
    for (from, to) in [("a.yml", "b.yml"), ("f", "f"), ("f", "f/g")] {
        let err = c
            .move_item(&ip(from), DropTarget::End(ip(to)))
            .expect_err("refused");
        assert!(
            matches!(err, TreeError::InvalidMove { .. }),
            "{from} {to}: {err:?}"
        );
    }
    assert_eq!(listing(dir.path()), before);
}

#[test]
fn putting_a_move_back_takes_first_seqs_out_again() {
    let files = [
        ("a.yml", file("http", "a", None)),
        ("b.yml", file("http", "b", Some(1))),
        ("d/folder.yml", file("folder", "D", None)),
        ("f/folder.yml", file("folder", "F", None)),
        ("f/p.yml", file("http", "p", None)),
    ];
    let moves = [
        ("a.yml", DropTarget::Before(ip("b.yml"))),
        ("a.yml", DropTarget::Before(ip("f/p.yml"))),
        ("a.yml", DropTarget::End(ip("f"))),
        ("d", DropTarget::After(ip("f"))),
    ];
    for (from, to) in moves {
        let (dir, mut c) = open_files(&files);
        let before = listing(dir.path());
        let record = c.seq_record(&[root(), ip("f")]);
        let moved = c.move_item(&ip(from), to.clone()).expect("moves");
        assert_ne!(listing(dir.path()), before, "{to:?}");
        c.place(&moved, &ip(from), &record).expect("goes back");
        assert_eq!(listing(dir.path()), before, "{from} {to:?}");
    }
}

const ITEMS: [(&str, &str, &str); 5] = [
    ("d", "folder", "Zed"),
    ("e", "folder", "Ann"),
    ("a.yml", "http", "a"),
    ("b.yml", "grpc", "b"),
    ("c.yml", "http", "c"),
];

fn on_disk(path: &str) -> String {
    if path.ends_with(".yml") {
        path.to_owned()
    } else {
        format!("{path}/folder.yml")
    }
}

fn is_folder(path: &str) -> bool {
    !path.ends_with(".yml")
}

/// The rows without an order that may not end up between `item` and its target, and that target.
/// They are the ones the line at `to` parts from the target. A target of the other kind stands for
/// the first request or the last folder.
fn parted(was: &[String], item: &str, to: &DropTarget) -> (Vec<String>, String) {
    let odd = |p: &String| ["x", "s.yml"].contains(&p.as_str());
    let others: Vec<String> = was.iter().filter(|p| *p != item).cloned().collect();
    let (target, below) = match to {
        DropTarget::Before(t) => (t.as_str(), false),
        DropTarget::After(t) => (t.as_str(), true),
        _ => panic!("no sibling"),
    };
    let mut same_kind = (others.iter()).filter(|p| !odd(p) && is_folder(p) == is_folder(item));
    let (target, below) = match (is_folder(target), is_folder(item)) {
        (a, b) if a == b => (target.to_owned(), below),
        (_, true) => (same_kind.next_back().expect("a folder").clone(), true),
        (_, false) => (same_kind.next().expect("a request").clone(), false),
    };
    let at = others.iter().position(|p| *p == target).expect("shown");
    let far = if below {
        &others[at + 1..]
    } else {
        &others[..at]
    };
    (far.iter().filter(|p| odd(p)).cloned().collect(), target)
}

/// The rows of `rows` between `a` and `b`.
fn between<'a>(rows: &'a [String], a: &str, b: &str) -> &'a [String] {
    let at = |p: &str| rows.iter().position(|r| r == p).expect("shown");
    let (a, b) = (at(a), at(b));
    &rows[a.min(b) + 1..a.max(b)]
}

/// The rows a folder shows when the move to `to` is made without the rows that take no order,
/// which then come back beside the new numbers.
fn rows_with_new_numbers(files: &[(&str, &str)], item: &str, to: &DropTarget) -> Vec<String> {
    let (odd, plain): (Vec<_>, Vec<_>) =
        (files.iter().copied()).partition(|(p, _)| ["x/folder.yml", "s.yml"].contains(p));
    let (dir, mut c) = open(&plain);
    let before = listing(dir.path());
    c.move_item(&ip(item), to.clone()).expect("moves");
    // An item already in its place gets no numbers, so it goes away and comes back.
    let same_kind = ITEMS.iter().map(|i| i.0).filter(|p| *p != item);
    for other in same_kind.filter(|p| is_folder(p) == is_folder(item)) {
        for away in [DropTarget::Before(ip(other)), DropTarget::After(ip(other))] {
            if listing(dir.path()) == before {
                c.move_item(&ip(item), away).expect("moves away");
                c.move_item(&ip(item), to.clone()).expect("moves back");
            }
        }
    }
    for (path, text) in odd {
        fs::create_dir_all(dir.path().join(path).parent().expect("a folder")).expect("mkdir");
        write(&dir, path, text);
    }
    rows(&Collection::open(dir.path()).expect("opens"), &root())
}

/// Every move of every item in one real folder, for five sets of seqs beside a broken folder and
/// an unknown type. What is expected comes from the rows shown before the move, with the item
/// taken out and put where the target says.
#[test]
fn every_move_on_disk_lands_where_it_was_put() {
    let patterns: [[Option<u64>; 5]; 5] = [
        [Some(1), Some(2), Some(3), Some(4), Some(5)],
        [Some(1); 5],
        [None; 5],
        [None, Some(2), Some(0), Some(7), None],
        [Some(3), Some(0), Some(3), Some(1), None],
    ];
    let odd_seqs = [Some(2), Some(4), Some(9), None];
    let (mut moves, mut refused) = (0, 0);
    for (pattern, odd) in patterns.iter().flat_map(|p| odd_seqs.map(|s| (*p, s))) {
        let soap = file("soap", "s", odd);
        let mut files: Vec<(String, String)> = (ITEMS.iter().zip(pattern))
            .map(|(&(path, kind, name), seq)| (on_disk(path), file(kind, name, seq)))
            .collect();
        files.push(("opencollection.yml".to_owned(), ROOT.to_owned()));
        files.push(("x/folder.yml".to_owned(), BROKEN.to_owned()));
        files.push(("s.yml".to_owned(), soap.clone()));
        let files: Vec<(&str, &str)> = (files.iter())
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        for (item, ..) in ITEMS {
            let others = ITEMS.iter().map(|i| i.0).filter(|p| *p != item);
            let targets = others.flat_map(|t| [(Some(t), false), (Some(t), true)]);
            for (target, below) in targets.chain([(None, false)]) {
                moves += 1;
                let (dir, mut c) = open(&files);
                let mut want = shown(&c, &root());
                want.retain(|p| p != item);
                let at = target.map_or(want.len(), |t| {
                    let t = want.iter().position(|p| p == t).expect("a sibling");
                    t + usize::from(below)
                });
                want.insert(at, item.to_owned());
                want.sort_by_key(|p| !is_folder(p));
                let to = match target {
                    None => DropTarget::End(root()),
                    Some(t) if below => DropTarget::After(ip(t)),
                    Some(t) => DropTarget::Before(ip(t)),
                };
                let case = format!("{pattern:?} s {odd:?} {item} {to:?}");
                let (was, before) = (rows(&c, &root()), listing(dir.path()));
                let result = c.move_item(&ip(item), to.clone());
                if target.is_none() {
                    result.as_ref().expect("the end is never refused");
                } else {
                    let (far, target) = parted(&was, item, &to);
                    let in_the_way = |rows: &[String], row: &str| {
                        let between = between(rows, item, &target);
                        far.iter().any(|p| p == row) && between.iter().any(|p| p == row)
                    };
                    if let Err(err) = result {
                        let TreeError::Unorderable { item: row } = &err else {
                            panic!("{case}: {err:?}")
                        };
                        assert_eq!(listing(dir.path()), before, "{case}: refused");
                        let after = rows_with_new_numbers(&files, item, &to);
                        assert!(
                            in_the_way(&after, row.as_str()),
                            "{case}: {row:?} is not in the way in {after:?}"
                        );
                        refused += 1;
                        continue;
                    }
                    let now = rows(&c, &root());
                    for row in ["x", "s.yml"] {
                        assert!(!in_the_way(&now, row), "{case}: {row} in {now:?}");
                    }
                }
                let again = Collection::open(dir.path()).expect("opens");
                for c in [&c, &again] {
                    assert_eq!(shown(c, &root()), want, "{case}");
                    let now = rows(c, &root());
                    let wrote = listing(dir.path()) != before;
                    assert_eq!(wrote, now != was, "{case}: {was:?} then {now:?}");
                    if target.is_none() {
                        let at = now.iter().position(|p| p == item).expect("shown");
                        let mut below = now[at + 1..].iter();
                        // Only the other kind and a row without a seq may be below the last item.
                        assert!(
                            below.all(|p| is_folder(p) != is_folder(item)
                                || p == "x"
                                || (p == "s.yml" && odd.is_none())),
                            "{case}: {now:?}"
                        );
                    }
                }
                // Nothing but a seq may differ, and the two items without an order not even that.
                for (path, kind, name) in ITEMS {
                    let stored = disk_seq(&dir, path);
                    let text = read(&dir, &on_disk(path));
                    assert_eq!(text, file(kind, name, stored), "{case}: {path}");
                }
                assert_eq!(read(&dir, "x/folder.yml"), BROKEN, "{case}");
                assert_eq!(read(&dir, "s.yml"), soap, "{case}");
            }
        }
    }
    assert_eq!(moves, 900);
    assert!((1..moves).contains(&refused), "{refused} refused");
}

/// `files` in the root and again in the folder `f`, with `extra` in the root.
fn in_both_places(files: &[(&str, String)], extra: (&str, String)) -> (TempDir, Collection) {
    let inside: Vec<(String, String)> = (files.iter())
        .map(|(p, t)| (format!("f/{p}"), t.clone()))
        .collect();
    let mut all: Vec<(&str, String)> = files.to_vec();
    all.extend(inside.iter().map(|(p, t)| (p.as_str(), t.clone())));
    all.push(("f/folder.yml", file("folder", "f", Some(9))));
    all.push(extra);
    open_files(&all)
}

fn refusal(c: &mut Collection, dir: &TempDir, from: &str, to: DropTarget) -> ItemPath {
    let before = listing(dir.path());
    let case = format!("{from} {to:?}");
    let err = c.move_item(&ip(from), to).expect_err("a row is in the way");
    assert_eq!(listing(dir.path()), before, "{case}");
    match err {
        TreeError::Unorderable { item } => item,
        other => panic!("{case}: {other:?}"),
    }
}

#[test]
fn an_item_goes_past_a_row_without_an_order_above_the_line() {
    let files = [
        ("a.yml", file("http", "a", Some(1))),
        ("m.yml", file("soap", "m", Some(2))),
        ("z.yml", file("http", "z", Some(3))),
    ];
    let (dir, mut c) = in_both_places(&files, ("q.yml", file("http", "q", Some(4))));
    c.move_item(&ip("a.yml"), DropTarget::Before(ip("z.yml")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["f", "m.yml", "a.yml", "z.yml", "q.yml"]);
    assert_eq!(read(&dir, "m.yml"), files[1].1);
    assert_eq!(seqs(&dir, &["a.yml", "z.yml"]), [Some(3), Some(4)]);

    c.move_item(&ip("q.yml"), DropTarget::Before(ip("f/z.yml")))
        .expect("moves");
    assert_eq!(
        rows(&c, &ip("f")),
        ["f/a.yml", "f/m.yml", "f/q.yml", "f/z.yml"]
    );
    assert_eq!(read(&dir, "f/m.yml"), files[1].1);
    assert_eq!(
        seqs(&dir, &["f/a.yml", "f/q.yml", "f/z.yml"]),
        [Some(1), Some(3), Some(4)]
    );
}

#[test]
fn a_row_without_an_order_that_would_stay_above_the_item_stops_the_move() {
    let files = [
        ("a.yml", file("http", "a", Some(1))),
        ("m.yml", file("soap", "m", Some(2))),
        ("z.yml", file("http", "z", Some(3))),
    ];
    let (dir, mut c) = in_both_places(&files, ("q.yml", file("http", "q", Some(4))));
    let to = DropTarget::After(ip("a.yml"));
    assert_eq!(refusal(&mut c, &dir, "z.yml", to), ip("m.yml"));
    let to = DropTarget::After(ip("f/a.yml"));
    assert_eq!(refusal(&mut c, &dir, "q.yml", to), ip("f/m.yml"));
}

#[test]
fn rows_without_an_order_that_have_no_seq_a_shared_one_or_company() {
    let soap = |name: &str, seq| file("soap", name, seq);
    let http = |name: &str, seq| file("http", name, seq);
    // One without a seq is always last, so it is never in the way.
    let files = [
        ("a.yml", http("a", Some(1))),
        ("m.yml", soap("m", None)),
        ("z.yml", http("z", None)),
    ];
    for (from, to) in [
        ("a.yml", DropTarget::Before(ip("z.yml"))),
        ("z.yml", DropTarget::After(ip("a.yml"))),
    ] {
        let (_dir, mut c) = open_files(&files);
        assert_eq!(rows(&c, &root()), ["a.yml", "m.yml", "z.yml"]);
        c.move_item(&ip(from), to).expect("moves");
        assert_eq!(rows(&c, &root()), ["a.yml", "z.yml", "m.yml"], "{from}");
    }

    let (dir, mut c) = open_files(&[
        ("a.yml", http("a", Some(1))),
        ("m.yml", soap("m", Some(1))),
        ("z.yml", http("z", Some(2))),
    ]);
    let to = DropTarget::After(ip("a.yml"));
    assert_eq!(refusal(&mut c, &dir, "z.yml", to), ip("m.yml"));
    c.move_item(&ip("a.yml"), DropTarget::Before(ip("z.yml")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["m.yml", "a.yml", "z.yml"]);

    let (dir, mut c) = open_files(&[
        ("a.yml", http("a", Some(1))),
        ("m.yml", soap("m", Some(2))),
        ("n.yml", soap("n", Some(4))),
        ("z.yml", http("z", Some(5))),
    ]);
    let to = DropTarget::After(ip("a.yml"));
    assert_eq!(refusal(&mut c, &dir, "z.yml", to), ip("m.yml"));
    c.move_item(&ip("a.yml"), DropTarget::Before(ip("z.yml")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["m.yml", "n.yml", "a.yml", "z.yml"]);
    assert_eq!(seqs(&dir, &["a.yml", "z.yml"]), [Some(5), Some(6)]);
}

#[test]
fn a_broken_folder_is_in_the_way_only_when_it_parts_the_item_from_its_place() {
    let files = [
        ("a/folder.yml", file("folder", "a", Some(1))),
        ("x/folder.yml", BROKEN.to_owned()),
        ("z/folder.yml", file("folder", "z", Some(3))),
    ];
    let (_dir, mut c) = open_files(&files);
    assert_eq!(rows(&c, &root()), ["a", "x", "z"]);
    c.move_item(&ip("a"), DropTarget::Before(ip("z")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["a", "z", "x"]);

    // In `f` no folder has a number, so the item is numbered around the request. Above it that
    // number would put the item before `x`, and below it after.
    let files = [
        ("d/folder.yml", file("folder", "d", Some(1))),
        ("f/folder.yml", file("folder", "f", Some(2))),
        ("f/x/folder.yml", BROKEN.to_owned()),
        ("f/r.yml", file("http", "r", Some(1))),
    ];
    let (dir, mut c) = open_files(&files);
    let to = DropTarget::Before(ip("f/r.yml"));
    assert_eq!(refusal(&mut c, &dir, "d", to), ip("f/x"));
    c.move_item(&ip("d"), DropTarget::After(ip("f/r.yml")))
        .expect("moves");
    assert_eq!(rows(&c, &ip("f")), ["f/x", "f/d", "f/r.yml"]);
}

#[test]
fn a_removed_request_is_a_row_without_an_order() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
        ("c.yml", file("http", "c", Some(3))),
    ]);
    c.request_mut(&ip("b.yml")).expect("b").set_method("POST");
    fs::remove_file(dir.path().join("b.yml")).expect("rm");
    reload(&dir, &mut c, "b.yml");
    assert_eq!(rows(&c, &root()), ["a.yml", "b.yml", "c.yml"]);
    let to = DropTarget::After(ip("a.yml"));
    assert_eq!(refusal(&mut c, &dir, "c.yml", to), ip("b.yml"));
    c.move_item(&ip("a.yml"), DropTarget::Before(ip("c.yml")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["b.yml", "a.yml", "c.yml"]);
}

#[test]
fn a_request_beside_a_folder_goes_above_the_first_request_with_a_number() {
    for to in [DropTarget::Before(ip("f")), DropTarget::After(ip("f"))] {
        let (dir, mut c) = open_files(&[
            ("f/folder.yml", file("folder", "f", Some(1))),
            ("s.yml", file("soap", "s", Some(2))),
            ("t.yml", file("http", "t", Some(3))),
            ("u.yml", file("http", "u", Some(4))),
        ]);
        c.move_item(&ip("u.yml"), to.clone()).expect("moves");
        assert_eq!(
            rows(&c, &root()),
            ["f", "s.yml", "u.yml", "t.yml"],
            "{to:?}"
        );
        let before = listing(dir.path());
        c.move_item(&ip("u.yml"), to.clone())
            .expect("nothing to do");
        assert_eq!(listing(dir.path()), before, "{to:?}");
    }
}

#[test]
fn an_item_put_last_goes_below_every_row_with_a_seq() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("s.yml", file("soap", "s", Some(3))),
        ("b.yml", file("http", "b", Some(5))),
        ("t.yml", file("soap", "t", Some(9))),
    ]);
    c.move_item(&ip("b.yml"), DropTarget::End(root()))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["a.yml", "s.yml", "t.yml", "b.yml"]);
    assert_eq!(disk_seq(&dir, "b.yml"), Some(10));

    let (_dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
        ("s.yml", file("soap", "s", Some(4))),
    ]);
    c.move_item(&ip("b.yml"), DropTarget::End(root()))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["a.yml", "s.yml", "b.yml"]);

    // A sibling without a seq gets one, and the item still goes past the unknown type.
    let (_dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", None)),
        ("s.yml", file("soap", "s", Some(9))),
        ("f/folder.yml", file("folder", "f", Some(2))),
        ("f/s.yml", file("soap", "s", Some(9))),
        ("f/p.yml", file("http", "p", Some(1))),
    ]);
    c.move_item(&ip("a.yml"), DropTarget::End(root()))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["f", "b.yml", "s.yml", "a.yml"]);
    c.move_item(&ip("a.yml"), DropTarget::End(ip("f")))
        .expect("moves");
    assert_eq!(rows(&c, &ip("f")), ["f/p.yml", "f/s.yml", "f/a.yml"]);
}

#[test]
fn an_item_put_last_stays_above_a_row_that_has_no_seq() {
    let (dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
        ("s.yml", file("soap", "s", None)),
    ]);
    let before = listing(dir.path());
    c.move_item(&ip("b.yml"), DropTarget::End(root()))
        .expect("nothing to do");
    assert_eq!(listing(dir.path()), before);
    c.move_item(&ip("a.yml"), DropTarget::End(root()))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["b.yml", "a.yml", "s.yml"]);
}

#[test]
fn a_drop_across_a_row_without_an_order_moves_the_item() {
    let (_dir, mut c) = open_files(&[
        ("a/folder.yml", file("folder", "a", Some(1))),
        ("b/folder.yml", BROKEN.to_owned()),
        ("c/folder.yml", file("folder", "c", Some(3))),
    ]);
    assert_eq!(rows(&c, &root()), ["a", "b", "c"]);
    c.move_item(&ip("c"), DropTarget::After(ip("a")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["a", "c", "b"]);

    let (_dir, mut c) = open_files(&[
        ("a.yml", file("http", "a", Some(1))),
        ("s.yml", file("soap", "s", Some(4))),
        ("z.yml", file("http", "z", Some(5))),
    ]);
    assert_eq!(rows(&c, &root()), ["a.yml", "s.yml", "z.yml"]);
    c.move_item(&ip("z.yml"), DropTarget::After(ip("a.yml")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["a.yml", "z.yml", "s.yml"]);
}

#[test]
fn a_row_without_an_order_that_shares_a_seq_with_the_item() {
    let files = [
        ("a.yml", file("http", "a", Some(1))),
        ("s.yml", file("soap", "s", Some(2))),
        ("z.yml", file("http", "z", Some(2))),
    ];
    let (dir, mut c) = open_files(&files);
    assert_eq!(rows(&c, &root()), ["a.yml", "s.yml", "z.yml"]);
    let to = DropTarget::After(ip("a.yml"));
    assert_eq!(refusal(&mut c, &dir, "z.yml", to), ip("s.yml"));
    c.move_item(&ip("a.yml"), DropTarget::Before(ip("z.yml")))
        .expect("moves");
    assert_eq!(rows(&c, &root()), ["s.yml", "a.yml", "z.yml"]);
}

/// Requests around a folder that gets a first number: in the folder of the drop, and in the one
/// the item leaves.
fn beside_a_plain_folder(o: &[(&str, String)]) -> (TempDir, Collection) {
    let mut files = vec![
        ("a.yml", file("http", "a", Some(1))),
        ("b.yml", file("http", "b", Some(2))),
        ("o/x.yml", request("x", 1)),
        ("f/folder.yml", file("folder", "f", Some(3))),
        ("f/p.yml", file("http", "p", Some(1))),
    ];
    files.extend(o.iter().cloned());
    open_files(&files)
}

/// Both moves write a number for the folder `o`, after some for the requests.
fn past_the_plain_folder() -> [DropTarget; 2] {
    [
        DropTarget::Before(ip("a.yml")),
        DropTarget::Before(ip("f/p.yml")),
    ]
}

#[test]
fn a_folder_to_number_that_changed_on_disk_stops_the_move() {
    for to in past_the_plain_folder() {
        for gone in [false, true] {
            let (dir, mut c) = beside_a_plain_folder(&[]);
            if gone {
                fs::remove_dir_all(dir.path().join("o")).expect("rm");
            } else {
                write(&dir, "o/folder.yml", &file("folder", "o", Some(4)));
            }
            let before = listing(dir.path());
            let err = c
                .move_item(&ip("b.yml"), to.clone())
                .expect_err("o cannot be numbered");
            assert!(
                matches!(err, TreeError::Conflict { .. }),
                "{to:?} gone {gone}: {err:?}"
            );
            assert_eq!(listing(dir.path()), before, "{to:?} gone {gone}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_folder_to_number_that_became_a_link_stops_the_move() {
    for to in past_the_plain_folder() {
        for own_file in [false, true] {
            let text = file("folder", "o", Some(9));
            let own = [("o/folder.yml", text.clone())];
            let (dir, mut c) = beside_a_plain_folder(if own_file { &own } else { &[] });
            let outside = TempDir::new().expect("temp dir");
            if own_file {
                fs::write(outside.path().join("folder.yml"), &text).expect("write");
            }
            tree_support::swap(&dir, "o", outside.path());
            let (before, theirs) = (listing(dir.path()), listing(outside.path()));
            let err = c
                .move_item(&ip("b.yml"), to.clone())
                .expect_err("o is a link");
            assert!(
                matches!(err, TreeError::Conflict { .. }),
                "{to:?} own {own_file}: {err:?}"
            );
            assert_eq!(listing(dir.path()), before, "{to:?} own {own_file}");
            assert_eq!(listing(outside.path()), theirs, "{to:?} own {own_file}");
        }
    }
}
