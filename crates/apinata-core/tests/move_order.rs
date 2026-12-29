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
                "`{named}` cannot be put in order: its file is broken, missing or of an unknown \
                 type, so nothing was moved"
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

/// Every move of every item in one real folder, for five sets of seqs. What is expected comes
/// from the rows shown before the move, with the item taken out and put where the target says.
#[test]
fn every_move_on_disk_lands_where_it_was_put() {
    const ITEMS: [(&str, &str, &str); 5] = [
        ("d", "folder", "Zed"),
        ("e", "folder", "Ann"),
        ("a.yml", "http", "a"),
        ("b.yml", "grpc", "b"),
        ("c.yml", "http", "c"),
    ];
    let patterns: [[Option<u64>; 5]; 5] = [
        [Some(1), Some(2), Some(3), Some(4), Some(5)],
        [Some(1); 5],
        [None; 5],
        [None, Some(2), Some(0), Some(7), None],
        [Some(3), Some(0), Some(3), Some(1), None],
    ];
    let on_disk = |path: &str, kind: &str| match kind {
        "folder" => format!("{path}/folder.yml"),
        _ => path.to_owned(),
    };
    let is_folder = |path: &String| !path.ends_with(".yml");
    let mut moves = 0;
    for pattern in patterns {
        let mut files: Vec<(String, String)> = (ITEMS.iter().zip(pattern))
            .map(|(&(path, kind, name), seq)| (on_disk(path, kind), file(kind, name, seq)))
            .collect();
        files.push(("opencollection.yml".to_owned(), ROOT.to_owned()));
        files.push(("x/folder.yml".to_owned(), BROKEN.to_owned()));
        files.push(("s.yml".to_owned(), file("soap", "s", Some(2))));
        let files: Vec<(&str, &str)> = (files.iter())
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        for (item, ..) in ITEMS {
            let others = ITEMS.iter().map(|i| i.0).filter(|p| *p != item);
            let targets = others.flat_map(|t| [(Some(t), false), (Some(t), true)]);
            for (target, below) in targets.chain([(None, false)]) {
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
                let case = format!("{pattern:?} {item} {to:?}");
                let (was, before) = (shown(&c, &root()), listing(dir.path()));
                if let Err(err) = c.move_item(&ip(item), to) {
                    // Only a row without an order stands between the item and its place.
                    let TreeError::Unorderable { item: row } = &err else {
                        panic!("{case}: {err:?}")
                    };
                    assert!(["x", "s.yml"].contains(&row.as_str()), "{case}: {row:?}");
                    assert_eq!(was, want, "{case}: refused");
                    assert_eq!(listing(dir.path()), before, "{case}: refused");
                    moves += 1;
                    continue;
                }
                assert_eq!(shown(&c, &root()), want, "{case}");
                let again = Collection::open(dir.path()).expect("opens");
                assert_eq!(shown(&again, &root()), want, "{case}: reopened");
                // Nothing but a seq may differ, and the two items without an order not even that.
                for (path, kind, name) in ITEMS {
                    let stored = disk_seq(&dir, path);
                    let text = read(&dir, &on_disk(path, kind));
                    assert_eq!(text, file(kind, name, stored), "{case}: {path}");
                }
                assert_eq!(read(&dir, "x/folder.yml"), BROKEN, "{case}");
                assert_eq!(read(&dir, "s.yml"), file("soap", "s", Some(2)), "{case}");
                moves += 1;
            }
        }
    }
    assert_eq!(moves, 225);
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
fn a_drop_that_a_row_without_an_order_keeps_in_place_is_refused() {
    let cases = [
        ("z.yml", DropTarget::After(ip("a.yml"))),
        ("a.yml", DropTarget::Before(ip("z.yml"))),
    ];
    for (from, to) in cases {
        let (dir, mut c) = open_files(&[
            ("a.yml", file("http", "a", Some(1))),
            ("s.yml", file("soap", "s", Some(2))),
            ("z.yml", file("http", "z", Some(2))),
        ]);
        assert_eq!(rows(&c, &root()), ["a.yml", "s.yml", "z.yml"]);
        let before = listing(dir.path());
        let err = c.move_item(&ip(from), to.clone()).expect_err("cannot move");
        let TreeError::Unorderable { item } = &err else {
            panic!("{from} {to:?}: {err:?}")
        };
        assert_eq!(item, &ip("s.yml"), "{from} {to:?}");
        assert_eq!(listing(dir.path()), before, "{from} {to:?}");
    }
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
