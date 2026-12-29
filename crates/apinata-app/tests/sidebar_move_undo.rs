//! Undo and Redo in the sidebar hold only drops that changed something.

use crate::sidebar_drop::{drag_onto, top_level};
use crate::support::*;

use apinata_app::sidebar::{RedoInTree, UndoDelete};
use gpui_kit::{AppContext as _, TestAppContext};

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
