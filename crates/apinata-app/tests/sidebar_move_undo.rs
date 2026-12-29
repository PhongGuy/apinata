//! Undo and Redo in the sidebar hold only drops that changed something.

use crate::sidebar_drop::{drag_onto, top_level};
use crate::support::*;

use apinata_app::command::Command;
use apinata_app::sidebar::{RedoInTree, UndoDelete};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, point};

const FILES: [&str; 5] = [
    "users/folder.yml",
    "users/list.yml",
    "health.yml",
    "status.yml",
    "ws.yml",
];

fn bytes(h: &SidebarHarness) -> Vec<String> {
    let read = |f: &&str| std::fs::read_to_string(h.root.join(f)).unwrap();
    FILES.iter().map(read).collect()
}

/// Whether the tree can undo, and whether it can redo.
fn steps(cx: &mut TestAppContext, h: &SidebarHarness) -> (bool, bool) {
    h.view
        .read_with(cx, |s, cx| (s.can_undo_in_tree(cx), s.can_redo_in_tree(cx)))
}

// The window around the sidebar binds the keys, so these call what they run.
fn undo(cx: &mut TestAppContext, h: &SidebarHarness) {
    cx.update_window(h.win, |_, w, cx| {
        h.view.update(cx, |s, cx| s.undo_delete(&UndoDelete, w, cx));
    })
    .unwrap();
    frame(cx, h.win);
}

fn redo(cx: &mut TestAppContext, h: &SidebarHarness) {
    cx.update_window(h.win, |_, w, cx| {
        h.view
            .update(cx, |s, cx| s.redo_in_tree(&RedoInTree, w, cx));
    })
    .unwrap();
    frame(cx, h.win);
}

fn rename(cx: &mut TestAppContext, h: &SidebarHarness, item: &str, name: &str) {
    h.view.update(cx, |s, cx| {
        s.rename_item(&h.root, ip(item), name.to_owned(), cx);
    });
    cx.run_until_parked();
}

/// Drops `status.yml` above `health.yml` and takes it back, which leaves the drop to redo.
fn dropped_and_undone(cx: &mut TestAppContext) -> SidebarHarness {
    dropped_and_undone_in(cx, sidebar_files())
}

fn dropped_and_undone_in(
    cx: &mut TestAppContext,
    files: Vec<(&'static str, String)>,
) -> SidebarHarness {
    let h = open_sidebar_with(cx, files);
    let before = bytes(&h);
    drag_onto(cx, &h, row("status.yml"), "health.yml", 0.1);
    assert_ne!(bytes(&h), before, "the drop landed");
    assert_eq!(steps(cx, &h), (true, false));
    undo(cx, &h);
    assert_eq!(bytes(&h), before, "and was undone");
    assert_eq!(steps(cx, &h), (false, true));
    h
}

const REDONE: [&str; 4] = ["users", "status.yml", "health.yml", "ws.yml"];

#[gpui_kit::test]
fn a_drop_that_changes_nothing_adds_no_undo_step_and_keeps_redo(cx: &mut TestAppContext) {
    let h = dropped_and_undone(cx);
    let before = bytes(&h);
    drag_onto(cx, &h, row("status.yml"), "health.yml", 0.9);
    assert_eq!(bytes(&h), before);
    assert_eq!(steps(cx, &h), (false, true));
    redo(cx, &h);
    assert_eq!(top_level(cx, &h), REDONE);
}

#[gpui_kit::test]
fn a_refused_drop_adds_no_undo_step_and_keeps_redo(cx: &mut TestAppContext) {
    let h = dropped_and_undone(cx);
    // The drop would renumber this file, which another program has changed.
    let theirs = request("Health", "http://x/theirs");
    std::fs::write(h.root.join("health.yml"), theirs).unwrap();
    let before = bytes(&h);
    drag_onto(cx, &h, row("status.yml"), "health.yml", 0.1);
    assert_eq!(bytes(&h), before, "refused before any write");
    assert_eq!(steps(cx, &h), (false, true));
}

// The read-only folder takes its number last, after the requests have theirs.
#[cfg(unix)]
#[gpui_kit::test]
fn a_drop_that_stops_halfway_ends_redo(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("ro/folder.yml", folder("Ro").replace("seq: 1", "seq: 9")));
    let h = dropped_and_undone_in(cx, files);
    let before = bytes(&h);
    let ro = h.root.join("ro");
    let _g = ModeGuard::set(&ro, 0o555);
    if std::fs::write(ro.join("probe"), "").is_ok() {
        return; // running as root: permissions do not block writes
    }
    drag_onto(cx, &h, row("status.yml"), "health.yml", 0.1);
    assert_ne!(bytes(&h), before, "some numbers were written");
    assert_eq!(steps(cx, &h), (false, false));
}

#[gpui_kit::test]
fn a_rename_refused_for_its_name_keeps_redo(cx: &mut TestAppContext) {
    let h = dropped_and_undone(cx);
    rename(cx, &h, "users", " ");
    assert_eq!(steps(cx, &h), (false, true));
}

// The name inside the folder is written before the read-only root refuses the directory's.
#[cfg(unix)]
#[gpui_kit::test]
fn a_rename_that_stops_halfway_ends_redo(cx: &mut TestAppContext) {
    let h = dropped_and_undone(cx);
    let before = bytes(&h);
    let _g = ModeGuard::set(&h.root, 0o555);
    if std::fs::write(h.root.join("probe"), "").is_ok() {
        return; // running as root: permissions do not block writes
    }
    rename(cx, &h, "users", "People");
    assert_ne!(bytes(&h), before, "the name was written");
    assert_eq!(steps(cx, &h), (false, false));
}

#[gpui_kit::test]
fn a_drop_that_lands_ends_redo(cx: &mut TestAppContext) {
    let h = dropped_and_undone(cx);
    drag_onto(cx, &h, row("health.yml"), "status.yml", 0.9);
    assert_eq!(top_level(cx, &h), REDONE);
    assert_eq!(steps(cx, &h), (true, false));
}

#[gpui_kit::test]
fn undoing_a_drop_takes_first_seqs_out_again(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    for (path, text) in &mut files {
        if ["health.yml", "status.yml", "users/folder.yml"].contains(path) {
            *text = text.replace("  seq: 1\n", "");
        }
    }
    let h = open_sidebar_with(cx, files);
    let before = bytes(&h);
    assert_eq!(
        top_level(cx, &h),
        ["users", "ws.yml", "health.yml", "status.yml"]
    );
    drag_onto(cx, &h, row("status.yml"), "ws.yml", 0.1);
    assert_eq!(
        top_level(cx, &h),
        ["users", "status.yml", "ws.yml", "health.yml"]
    );
    let after = bytes(&h);
    for (file, text) in FILES.iter().zip(&after) {
        assert!(text.contains("  seq: "), "{file} has a number now");
    }
    undo(cx, &h);
    assert_eq!(bytes(&h), before);
    redo(cx, &h);
    assert_eq!(bytes(&h), after);
}

// The reload is on its way when the drop is sent, or follows it, so its rows arrive before the
// drop is answered or with the answer.
#[gpui_kit::test]
fn a_reload_between_a_drop_and_its_answer_keeps_the_undo_step(cx: &mut TestAppContext) {
    for reload_first in [true, false] {
        let h = open_sidebar(cx);
        let before = bytes(&h);
        let new = h.root.join("users/new.yml");
        std::fs::write(&new, request("New", "http://x/n")).unwrap();
        cx.update_window(h.win, |_, w, cx| {
            w.render_frame(cx);
            let start = w.find(row("status.yml")).bounds().center();
            let b = w.find(row("health.yml")).bounds();
            let end = point(b.center().x, b.origin.y + b.size.height * 0.1);
            let reload = |cx: &mut gpui_kit::App| {
                h.ws.update(cx, |w, cx| {
                    w.send(&h.root, Command::Reload(vec![new.clone()]), cx);
                });
            };
            if reload_first {
                reload(cx);
            }
            w.drag(start, end, cx);
            if !reload_first {
                reload(cx);
            }
        })
        .unwrap();
        frame(cx, h.win);
        assert_eq!(top_level(cx, &h), REDONE, "reload first: {reload_first}");
        let snap = h.ws.read_with(cx, |w, cx| w.snapshot(&h.root, cx)).unwrap();
        let read = |r: &apinata_app::snapshot::Row| r.path == ip("users/new.yml");
        assert!(snap.content.rows.iter().any(read), "the reload was read");
        assert_eq!(steps(cx, &h), (true, false));
        undo(cx, &h);
        assert_eq!(bytes(&h), before, "reload first: {reload_first}");
        assert_eq!(steps(cx, &h), (false, true));
    }
}

// Nothing can leave a read-only folder, so one item of the set moves and the other is refused.
#[cfg(unix)]
#[gpui_kit::test]
fn undo_and_redo_of_a_set_cover_only_what_moved(cx: &mut TestAppContext) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_string()),
            ("ro/folder.yml", folder("Ro")),
            ("ro/x.yml", request("X", "http://x/x")),
            ("t/folder.yml", folder("T").replace("seq: 1", "seq: 2")),
            (
                "a.yml",
                request("A", "http://x/a").replace("seq: 1", "seq: 3"),
            ),
        ],
    );
    let text = std::fs::read_to_string(h.root.join("a.yml")).unwrap();
    let ro = h.root.join("ro");
    let _g = ModeGuard::set(&ro, 0o555);
    if std::fs::write(ro.join("probe"), "").is_ok() {
        return; // running as root: permissions do not block writes
    }
    cx.update_window(h.win, |_, w, cx| w.click(row("ro"), cx))
        .unwrap();
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    secondary_click(cx, h.win, row("ro/x.yml"));
    drag_onto(cx, &h, row("a.yml"), "t", 0.5);
    let places = |h: &SidebarHarness| {
        ["a.yml", "t/a.yml", "ro/x.yml", "t/x.yml"].map(|p| h.root.join(p).exists())
    };
    assert_eq!(places(&h), [false, true, true, false]);
    let moved = std::fs::read_to_string(h.root.join("t/a.yml")).unwrap();
    assert_eq!(steps(cx, &h), (true, false));
    undo(cx, &h);
    assert_eq!(places(&h), [true, false, true, false]);
    assert_eq!(std::fs::read_to_string(h.root.join("a.yml")).unwrap(), text);
    assert_eq!(steps(cx, &h), (false, true));
    redo(cx, &h);
    assert_eq!(places(&h), [false, true, true, false]);
    assert_eq!(
        std::fs::read_to_string(h.root.join("t/a.yml")).unwrap(),
        moved
    );
    assert_eq!(steps(cx, &h), (true, false));
}
