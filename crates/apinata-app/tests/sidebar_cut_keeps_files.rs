//! A cut into another collection removes only what its copy holds: anything else in the original
//! keeps it in place, and one notice names what was not copied.

use crate::support;

use apinata_app::actor::Faults;
use apinata_app::command::{Command, TreeOp};
use apinata_app::sidebar::Sidebar;
use apinata_app::sidebar::model::node_id;
use apinata_app::sidebar::paste::ClipMode;
use apinata_core::ItemPath;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::Path;
use support::*;

const BROKEN: &str = "info: [";

fn sidebar(cx: &mut TestAppContext, s: &Started) -> Entity<Sidebar> {
    s.shell.read_with(cx, |sh, _| sh.sidebar().clone())
}

fn other(cx: &mut TestAppContext, s: &Started, root: &Path) {
    s.ws.update(cx, |w, cx| w.open(root.to_path_buf(), cx));
    cx.run_until_parked();
    frame(cx, s.win);
}

/// Cut the rows `paths` of the first collection together.
fn cut(cx: &mut TestAppContext, s: &Started, paths: &[&str]) {
    cut_from(cx, s, 0, paths);
}

/// Cut the rows `paths` of the collection listed at `at` together.
fn cut_from(cx: &mut TestAppContext, s: &Started, at: usize, paths: &[&str]) {
    let (first, rest) = paths.split_first().unwrap();
    cx.update_window(s.win, |_, w, cx| w.click(node_id(at, &ip(first)), cx))
        .unwrap();
    for path in rest {
        secondary_click(cx, s.win, node_id(at, &ip(path)));
    }
    frame(cx, s.win);
    let sb = sidebar(cx, s);
    cx.update_window(s.win, |_, w, cx| {
        sb.update(cx, |sb, cx| sb.cut_selection(w, cx))
    })
    .unwrap();
}

/// Paste into the root of the collection at `root`, `times` in one go.
fn paste(cx: &mut TestAppContext, s: &Started, root: &Path, times: usize) {
    start_paste(cx, s, root, times);
    cx.run_until_parked();
    frame(cx, s.win);
}

/// `paste`, returning before any of it has run.
fn start_paste(cx: &mut TestAppContext, s: &Started, root: &Path, times: usize) {
    let sb = sidebar(cx, s);
    cx.update_window(s.win, |_, w, cx| {
        for _ in 0..times {
            sb.update(cx, |sb, cx| sb.paste(root, ItemPath::root(), w, cx));
        }
    })
    .unwrap();
}

/// `start_paste`, run until the copy is asked of the target, which has not begun to write it.
fn paste_until_sent(cx: &mut TestAppContext, s: &Started, root: &Path) {
    start_paste(cx, s, root, 1);
    let sb = sidebar(cx, s);
    while sb.read_with(cx, |sb, _| sb.batch_roots().is_empty()) {
        assert!(cx.executor().tick(), "the paste is sent");
    }
}

/// The notices about a paste raised so far.
fn paste_notices(cx: &mut TestAppContext) -> Vec<String> {
    let mut told = notices(cx);
    told.retain(|t| t.contains("Pasted"));
    told
}

fn clipboard_len(cx: &mut TestAppContext, s: &Started) -> usize {
    sidebar(cx, s).read_with(cx, |sb, _| sb.clipboard_len())
}

/// The notices raised so far, oldest first.
fn notices(cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        let log = apinata_app::notice_log::log(cx);
        let mut texts: Vec<String> = log.read(cx).records().map(|r| r.text.to_string()).collect();
        texts.reverse();
        texts
    })
}

fn toast_marks(cx: &mut TestAppContext, s: &Started) -> (bool, bool, usize) {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        (
            w.try_find("toast-error").is_some(),
            w.try_find("toast-warning").is_some(),
            w.notifications(cx).len(),
        )
    })
    .unwrap()
}

fn tree_of(dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let rel = format!("{rel}{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                walk(&entry.path(), &format!("{rel}/"), out);
            } else {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    out.sort();
    out
}

fn target() -> tempfile::TempDir {
    write_tree(&[("opencollection.yml", ROOT)])
}

#[gpui_kit::test]
fn a_cut_folder_with_files_that_were_not_copied_stays_and_says_so(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
        ("f/broken.yml", BROKEN),
        ("f/notes.txt", "keep me"),
    ]);
    let before = tree_of(col.path());
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(tree_of(col.path()), before, "nothing left the original");
    assert_eq!(
        tree_of(to.path()),
        ["f/folder.yml", "f/x.yml", "opencollection.yml"]
    );
    assert_eq!(
        notices(cx),
        ["Pasted a copy, but the original was left in place: f \
          (\"broken.yml\" and \"notes.txt\" in it were not copied)"]
    );
    assert_eq!(toast_marks(cx, &s), (false, true, 1), "one warning");
    assert_eq!(clipboard_len(cx, &s), 0, "another paste adds no copy");
}

#[gpui_kit::test]
fn a_disguised_name_is_marked_in_the_notice(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/x.yml", &request("X", "http://x/x")),
        ("f/in\u{202e}voice.txt", "keep me"),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(
        notices(cx),
        ["Pasted a copy, but the original was left in place: f \
          (\"in\u{fffd}voice.txt\" in it was not copied)"]
    );
}

#[gpui_kit::test]
fn items_cut_together_go_or_stay_each_on_its_own(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("A", "http://x/a")),
        ("f/x.yml", &request("X", "http://x/x")),
        ("f/notes.txt", "keep me"),
        ("g/x.yml", &request("X", "http://x/x")),
        ("g/cert.pem", "keep me"),
        ("h/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["a.yml", "f", "g", "h"]);
    paste(cx, &s, to.path(), 1);
    let left = tree_of(col.path());
    for gone in ["a.yml", "h/x.yml"] {
        assert!(!left.contains(&gone.to_owned()), "{left:?}");
    }
    for kept in ["f/x.yml", "f/notes.txt", "g/x.yml", "g/cert.pem"] {
        assert!(left.contains(&kept.to_owned()), "{left:?}");
    }
    let told = notices(cx);
    let [told] = told.as_slice() else {
        panic!("{told:?}")
    };
    assert!(
        told.starts_with("Pasted copies, but 2 of 4 originals were left in place: "),
        "{told}"
    );
    for part in [
        "f (\"notes.txt\" in it was not copied)",
        "g (\"cert.pem\" in it was not copied)",
    ] {
        assert!(told.contains(part), "{told}");
    }
}

#[gpui_kit::test]
fn clean_siblings_cut_together_all_move_in_silence(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("A", "http://x/a")),
        ("b.yml", &request("B", "http://x/b")),
        ("f/x.yml", &request("X", "http://x/x")),
        ("g/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["a.yml", "b.yml", "f", "g"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(tree_of(col.path()), ["opencollection.yml"]);
    assert_eq!(notices(cx), Vec::<String>::new());
}

// The target is a collection of its own inside the cut folder, so the fresh copy is in there too.
#[gpui_kit::test]
fn a_cut_into_a_collection_inside_the_folder_loses_nothing(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
        ("f/inner/opencollection.yml", ROOT),
    ]);
    let s = started(cx, &col);
    let inner = col.path().join("f/inner");
    other(cx, &s, &inner);
    cut(cx, &s, &["f"]);
    paste(cx, &s, &inner, 1);
    for rel in ["f/x.yml", "f/inner/opencollection.yml", "f/inner/f/x.yml"] {
        assert!(col.path().join(rel).exists(), "{rel}");
    }
    assert_eq!(
        notices(cx),
        ["Pasted a copy, but the original was left in place: f \
          (\"inner/f\" and \"inner/opencollection.yml\" in it were not copied)"]
    );
}

// Both pastes take their copies before the first removal, so the second finds nothing to remove.
#[gpui_kit::test]
fn a_cut_pasted_twice_at_once_makes_two_copies_and_no_failure(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste(cx, &s, to.path(), 2);
    assert_eq!(tree_of(col.path()), ["opencollection.yml"]);
    assert!(to.path().join("f/x.yml").exists());
    assert!(to.path().join("f (copy)/x.yml").exists());
    assert_eq!(notices(cx), Vec::<String>::new());
}

// The target refuses the copy by its ignore rule, so there is nothing to finish.
#[gpui_kit::test]
fn a_cut_whose_copy_is_refused_keeps_the_original_and_the_clipboard(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
    ]);
    let before = tree_of(col.path());
    let s = started(cx, &col);
    let ignoring = format!("{ROOT}extensions:\n  bruno:\n    ignore:\n      - 'f'\n");
    let to = write_tree(&[("opencollection.yml", &ignoring)]);
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(tree_of(col.path()), before);
    assert_eq!(tree_of(to.path()), ["opencollection.yml"]);
    assert_eq!(clipboard_len(cx, &s), 1);
}

// The copy takes a free name, which is no reason to keep the original.
#[gpui_kit::test]
fn a_copy_that_was_renamed_still_finishes_the_cut(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = write_tree(&[("opencollection.yml", ROOT), ("f/folder.yml", &folder("F"))]);
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(tree_of(col.path()), ["opencollection.yml"]);
    assert!(to.path().join("f (copy)/x.yml").exists());
}

/// Run `change` once `landed` exists: after the copy is written and before the sidebar hears of it.
fn when_it_lands(
    cx: &mut TestAppContext,
    s: &Started,
    landed: std::path::PathBuf,
    change: impl Fn(
        &mut apinata_app::workspace::Workspace,
        &mut gpui_kit::Context<apinata_app::workspace::Workspace>,
    ) + 'static,
) -> gpui_kit::Subscription {
    let done = std::cell::Cell::new(false);
    cx.update(|cx| {
        cx.observe(&s.ws, move |ws, cx| {
            if !done.get() && landed.exists() {
                done.set(true);
                ws.update(cx, |ws, cx| change(ws, cx));
            }
        })
    })
}

#[gpui_kit::test]
fn a_source_saved_while_the_copy_lands_stays(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    let file = col.path().join("f/x.yml");
    let newer = request("X", "http://x/newer");
    let text = newer.clone();
    let _saved = when_it_lands(cx, &s, to.path().join("f/x.yml"), move |_, _| {
        std::fs::write(&file, &text).unwrap();
    });
    paste(cx, &s, to.path(), 1);
    let now = std::fs::read_to_string(col.path().join("f/x.yml")).unwrap();
    assert_eq!(now, newer);
    assert_eq!(
        notices(cx),
        ["Pasted a copy, but the original was left in place: f (it changed after it was copied)"]
    );
}

#[gpui_kit::test]
fn a_source_moved_while_the_copy_lands_goes_from_its_new_place(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("A", "http://x/a")),
        ("t/folder.yml", &folder("T")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["a.yml"]);
    let root = s.root.clone();
    let _moved = when_it_lands(cx, &s, to.path().join("a.yml"), move |ws, cx| {
        let op = TreeOp::Move {
            item: ip("a.yml"),
            to: apinata_core::DropTarget::Inside(ip("t")),
        };
        ws.send(&root, Command::Tree(op), cx);
    });
    paste(cx, &s, to.path(), 1);
    assert_eq!(tree_of(col.path()), ["opencollection.yml", "t/folder.yml"]);
    assert_eq!(notices(cx), Vec::<String>::new());
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_removal_that_stops_halfway_says_the_copy_is_complete(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("p/folder.yml", &folder("P")),
        ("p/f/folder.yml", &folder("F")),
        ("p/f/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    // The files in `f` can go, but `f` itself cannot leave its read-only parent.
    let _lock = ModeGuard::set(col.path().join("p"), 0o555);
    let free = std::fs::write(col.path().join("p/probe"), "").is_ok();
    if free {
        eprintln!("skipped: permissions are not enforced for this user");
        return;
    }
    // A click opens the folder, so the row inside it can be cut.
    cx.update_window(s.win, |_, w, cx| w.click(row("p"), cx))
        .unwrap();
    frame(cx, s.win);
    cut(cx, &s, &["p/f"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(
        tree_of(to.path()),
        ["f/folder.yml", "f/x.yml", "opencollection.yml"]
    );
    let told = notices(cx);
    let [told] = told.as_slice() else {
        panic!("{told:?}")
    };
    let start = "Pasted a complete copy, but only part of the original was deleted: f (p/f: ";
    assert!(told.starts_with(start), "{told}");
}

fn one_folder() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
    ])
}

#[gpui_kit::test]
fn an_original_held_by_a_switch_stays_and_says_so(cx: &mut TestAppContext) {
    let col = one_folder();
    let before = tree_of(col.path());
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    let root = s.root.clone();
    let _held = when_it_lands(cx, &s, to.path().join("f/x.yml"), move |ws, cx| {
        ws.begin_switch(&root, cx)
    });
    paste(cx, &s, to.path(), 1);
    assert_eq!(tree_of(col.path()), before);
    assert_eq!(
        notices(cx),
        ["Pasted a copy, but the original was left in place: f \
          (a branch switch or pull is running)"]
    );
    assert_eq!(toast_marks(cx, &s), (false, true, 1), "one warning");
    assert_eq!(clipboard_len(cx, &s), 0);
}

#[gpui_kit::test]
fn an_original_in_a_read_only_collection_stays_and_says_so_once(cx: &mut TestAppContext) {
    use crate::support::team::{shared_origin, start_team_as, team_started};
    let sb = crate::git_support::Sandbox::new();
    let col = one_folder();
    shared_origin(&sb, col.path());
    http_ready(cx);
    let s = team_started(cx, &sb, &col, |_, _| {}).0;
    let to = target();
    other(cx, &s, to.path());
    let debounce = std::time::Duration::from_millis(50);
    start_team_as(cx, &sb, &s, apinata_core::team::Role::Read, debounce);
    cut(cx, &s, &["f"]);
    let before = notices(cx).len();
    paste(cx, &s, to.path(), 1);
    assert!(col.path().join("f/x.yml").exists());
    assert_eq!(
        notices(cx)[before..],
        ["Pasted a copy, but the original was left in place: f \
          (you can only read this collection)"]
    );
}

// Whether the source's next snapshot panics. Each test has its own thread, and the test
// executor runs the actor on it.
thread_local!(static PANIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

// The source answers with its copies and stops right after, before the target writes them.
#[gpui_kit::test]
fn an_original_in_a_stopped_collection_stays_and_says_so(cx: &mut TestAppContext) {
    let to = target();
    let s = started(cx, &to);
    let col = one_folder();
    let before = tree_of(col.path());
    let faults = Faults {
        publish: Some(|_| assert!(!PANIC.get(), "publish exploded")),
        ..Faults::default()
    };
    s.ws.update(cx, |w, _| w.set_open_faults(faults));
    other(cx, &s, col.path());
    cut_from(cx, &s, 1, &["f"]);
    start_paste(cx, &s, to.path(), 1);
    PANIC.set(true);
    s.ws.update(cx, |w, cx| w.send(col.path(), Command::ReloadAll, cx));
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(to.path().join("f/x.yml").exists(), "the copy is written");
    assert_eq!(tree_of(col.path()), before);
    assert_eq!(
        paste_notices(cx),
        ["Pasted a copy, but the original was left in place: f \
          (the collection stopped after an internal error)"]
    );
}

#[gpui_kit::test]
fn a_held_original_does_not_keep_one_from_another_collection(cx: &mut TestAppContext) {
    let (held, free) = (
        one_folder(),
        write_tree(&[
            ("opencollection.yml", ROOT),
            ("b.yml", &request("B", "http://x/b")),
        ]),
    );
    let s = started(cx, &held);
    let to = target();
    other(cx, &s, free.path());
    other(cx, &s, to.path());
    let root = s.root.clone();
    let _held = when_it_lands(cx, &s, to.path().join("f/x.yml"), move |ws, cx| {
        ws.begin_switch(&root, cx)
    });
    cut(cx, &s, &["f"]);
    paste_until_sent(cx, &s, to.path());
    let sb = sidebar(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        w.click(node_id(1, &ip("b.yml")), cx);
        sb.update(cx, |sb, cx| sb.cut_selection(w, cx));
    })
    .unwrap();
    paste(cx, &s, to.path(), 1);
    assert!(held.path().join("f/x.yml").exists());
    assert_eq!(tree_of(free.path()), ["opencollection.yml"]);
    assert!(to.path().join("b.yml").exists());
    assert_eq!(
        notices(cx),
        ["Pasted a copy, but the original was left in place: f \
          (a branch switch or pull is running)"]
    );
}

/// Cut `item` of `col` into an empty collection, and send `ops` to the source once the copy is
/// under way. The target and the source then answer in an order that depends on the seed.
fn cut_then(cx: &mut TestAppContext, col: &tempfile::TempDir, item: &str, ops: Vec<TreeOp>) {
    let s = started(cx, col);
    let to = target();
    other(cx, &s, to.path());
    if let Some(folder) = ip(item).parent().filter(|p| !p.is_root()) {
        // A click opens the folder, so the row inside it can be cut.
        cx.update_window(s.win, |_, w, cx| w.click(row(folder.as_str()), cx))
            .unwrap();
        frame(cx, s.win);
    }
    cut(cx, &s, &[item]);
    paste_until_sent(cx, &s, to.path());
    for op in ops {
        s.ws.update(cx, |w, cx| w.send(&s.root, Command::Tree(op), cx));
    }
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(
        to.path().join(ip(item).file_name()).exists(),
        "it is copied"
    );
    assert_eq!(notices(cx), Vec::<String>::new());
    assert_eq!(clipboard_len(cx, &s), 0, "the cut is spent");
}

fn into(item: &str, folder: &str) -> TreeOp {
    TreeOp::Move {
        item: ip(item),
        to: apinata_core::DropTarget::Inside(ip(folder)),
    }
}

#[gpui_kit::test(iterations = 12)]
fn a_source_moved_before_the_copy_is_answered_goes_from_its_new_place(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
        ("t/folder.yml", &folder("T")),
    ]);
    cut_then(cx, &col, "f", vec![into("f", "t")]);
    assert_eq!(tree_of(col.path()), ["opencollection.yml", "t/folder.yml"]);
}

#[gpui_kit::test(iterations = 12)]
fn a_source_whose_folder_moved_before_the_answer_goes_from_its_new_place(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("p/folder.yml", &folder("P")),
        ("p/f/folder.yml", &folder("F")),
        ("p/f/x.yml", &request("X", "http://x/x")),
        ("t/folder.yml", &folder("T")),
    ]);
    cut_then(cx, &col, "p/f", vec![into("p", "t")]);
    assert_eq!(
        tree_of(col.path()),
        ["opencollection.yml", "t/folder.yml", "t/p/folder.yml"]
    );
}

#[gpui_kit::test(iterations = 12)]
fn a_new_item_where_a_moved_source_was_stays(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("A", "http://x/a")),
        ("t/folder.yml", &folder("T")),
    ]);
    let new = TreeOp::CreateRequest {
        parent: ItemPath::root(),
        name: "a".into(),
    };
    cut_then(cx, &col, "a.yml", vec![into("a.yml", "t"), new]);
    assert_eq!(
        tree_of(col.path()),
        ["a.yml", "opencollection.yml", "t/folder.yml"]
    );
}

#[gpui_kit::test]
fn a_copy_taken_while_a_cut_lands_stays_in_the_clipboard(cx: &mut TestAppContext) {
    let col = one_folder();
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste_until_sent(cx, &s, to.path());
    let sb = sidebar(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        sb.update(cx, |sb, cx| sb.copy_selection(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(tree_of(col.path()), ["opencollection.yml"]);
    let clip = sb.read_with(cx, |sb, _| (sb.clipboard_len(), sb.clipboard_mode()));
    assert_eq!(clip, (1, Some(ClipMode::Copy)));
}

const COMMENTS_COPIED: &str =
    "Comments in the files were copied too. The app doesn't show them, so check them for secrets.";

fn commented(name: &str) -> String {
    format!("# token: abc\n{}", request(name, "http://x/x"))
}

fn copy_selected(cx: &mut TestAppContext, s: &Started) {
    let sb = sidebar(cx, s);
    cx.update_window(s.win, |_, w, cx| {
        sb.update(cx, |sb, cx| sb.copy_selection(w, cx))
    })
    .unwrap();
}

/// Pastes three items, two with comments, into another collection and checks the one notice.
fn paste_commented(cx: &mut TestAppContext, is_cut: bool) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &commented("A")),
        ("f/x.yml", &commented("X")),
        ("g/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["a.yml", "f", "g"]);
    if !is_cut {
        copy_selected(cx, &s);
    }
    paste(cx, &s, to.path(), 1);
    assert_eq!(notices(cx), [COMMENTS_COPIED]);
    assert_eq!(toast_marks(cx, &s), (false, true, 1), "one warning");
    let x = std::fs::read_to_string(to.path().join("f/x.yml")).unwrap();
    assert_eq!(x, commented("X"));
    assert_eq!(col.path().join("f/x.yml").exists(), !is_cut);
}

#[gpui_kit::test]
fn comments_cut_into_another_collection_are_told_once(cx: &mut TestAppContext) {
    paste_commented(cx, true);
}

#[gpui_kit::test]
fn comments_copied_into_another_collection_are_told_once(cx: &mut TestAppContext) {
    paste_commented(cx, false);
}

#[gpui_kit::test]
fn a_paste_in_the_same_collection_says_nothing_of_comments(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &commented("A"))]);
    let s = started(cx, &col);
    cut(cx, &s, &["a.yml"]);
    copy_selected(cx, &s);
    paste(cx, &s, col.path(), 1);
    let copy = std::fs::read_to_string(col.path().join("a (copy).yml")).unwrap();
    assert!(copy.starts_with("# token: abc\n"), "{copy}");
    assert_eq!(notices(cx), Vec::<String>::new());
}

#[gpui_kit::test]
fn an_original_whose_comments_were_not_copied_stays_and_says_so(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", "# token: abc\ndocs: mine\n"),
        ("f/x.yml", &request("X", "http://x/x")),
    ]);
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(
        notices(cx),
        ["Pasted a copy, but the original was left in place: f \
          (\"folder.yml\" in it has comments that were not copied)"]
    );
    let left = std::fs::read_to_string(col.path().join("f/folder.yml")).unwrap();
    assert_eq!(left, "# token: abc\ndocs: mine\n");
}

#[gpui_kit::test]
fn copied_comments_are_told_beside_an_original_that_stays(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/x.yml", &commented("X")),
        ("f/.env", "TOKEN=abc"),
    ]);
    let before = tree_of(col.path());
    let s = started(cx, &col);
    let to = target();
    other(cx, &s, to.path());
    cut(cx, &s, &["f"]);
    paste(cx, &s, to.path(), 1);
    assert_eq!(
        notices(cx),
        [
            COMMENTS_COPIED,
            "Pasted a copy, but the original was left in place: f (\".env\" in it was not copied)"
        ]
    );
    let toasts = cx.update_window(s.win, |_, w, cx| w.notifications(cx).len());
    assert_eq!(toasts.unwrap(), 2, "neither replaces the other");
    assert_eq!(tree_of(col.path()), before, "nothing left the original");
    let x = std::fs::read_to_string(to.path().join("f/x.yml")).unwrap();
    assert_eq!(x, commented("X"));
}
