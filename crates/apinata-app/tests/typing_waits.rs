//! Text still being typed counts as unsaved work wherever the app asks the snapshot, and only
//! there: no save or edit comes of it.

use crate::support;
use crate::unsaved_state::{a, hold_back};

use std::collections::HashSet;

use apinata_app::autosave::{AUTOSAVE_DELAY, Autosave};
use apinata_app::branch_picker::{Activity, BranchPicker, Notice};
use apinata_app::command::{Command, Target};
use apinata_app::snapshot::Waiting;
use apinata_app::workspace::Workspace;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use support::*;

type Open = (
    tempfile::TempDir,
    tempfile::TempDir,
    Entity<Workspace>,
    std::path::PathBuf,
);

/// Two saved requests, with text being typed in a box of each of `targets`.
fn typing(cx: &mut TestAppContext, targets: &[Target]) -> Open {
    let col = two_requests();
    let (state, ws, root) = open_dir(cx, &col);
    set(cx, &ws, &root, targets);
    (col, state, ws, root)
}

fn set(cx: &mut TestAppContext, ws: &Entity<Workspace>, root: &std::path::Path, to: &[Target]) {
    let typing = to.iter().map(|t| (root.to_owned(), t.clone())).collect();
    ws.update(cx, |w, cx| w.set_typing(typing, cx));
    cx.run_until_parked();
}

/// What the branch picker says when asked to pull the collection at `root`.
pub(crate) fn pull_refusal(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
    root: &std::path::Path,
) -> Option<Notice> {
    // The picker lists branches on a thread of its own, which has to end before the test does.
    cx.executor().allow_parking();
    let picker = cx.new(|cx| BranchPicker::new(ws.clone(), root.to_owned(), cx));
    wait_for(cx, "the picker to be idle", |cx| {
        picker.read_with(cx, |p, _| p.activity() == Activity::Idle)
    });
    picker.update(cx, |p, cx| p.pull(cx));
    picker.read_with(cx, |p, _| p.notice().cloned())
}

#[gpui_kit::test]
fn typing_is_unsaved_work_and_the_last_reason_of_all(cx: &mut TestAppContext) {
    let b = Target::Request(ip("b.yml"));
    let (_col, _state, ws, root) = typing(cx, &[a(), b.clone()]);
    let snapshot = ws_snap(cx, &ws, &root);
    assert_eq!(snapshot.waiting(&a()), Some(Waiting::Typing));
    assert_eq!(snapshot.unsaved_targets(), [a(), b.clone()]);
    let first = ws.read_with(cx, |w, cx| w.waiting(&root, cx));
    assert_eq!(first, Some((Waiting::Typing, a(), "a".to_owned())));
    // An edit in the second request outranks the typing in the first.
    ws.update(cx, |w, cx| {
        w.send(&root, edit_url("b.yml", "http://x/1"), cx)
    });
    cx.run_until_parked();
    let first = ws.read_with(cx, |w, cx| w.waiting(&root, cx));
    assert_eq!(first, Some((Waiting::Edits, b, "b".to_owned())));
    set(cx, &ws, &root, &[]);
    assert_eq!(ws_snap(cx, &ws, &root).waiting(&a()), None);
}

// Held edits need an answer of their own, so they are named before text that Enter would send.
#[gpui_kit::test]
fn held_back_edits_outrank_typing_in_an_earlier_request(cx: &mut TestAppContext) {
    let (_col, _state, ws, root) = typing(cx, &[a()]);
    hold_back(cx, &ws, &root, "b.yml");
    let first = ws.read_with(cx, |w, cx| w.waiting(&root, cx));
    let (why, target, _) = first.expect("something waits");
    assert_eq!((why, target), (Waiting::Held, Target::Request(ip("b.yml"))));
}

#[gpui_kit::test]
fn typing_just_sent_counts_until_a_snapshot_holds_it(cx: &mut TestAppContext) {
    let (_col, _state, ws, root) = typing(cx, &[a()]);
    // The box is empty the moment its edit is sent; the actor has not run yet.
    ws.update(cx, |w, cx| {
        w.send(&root, edit_url("a.yml", "http://x/1"), cx);
        w.set_typing(Vec::new(), cx);
        let now = w.snapshot(&root, cx).expect("open").waiting(&a());
        assert_eq!(now, Some(Waiting::Typing));
    });
    cx.run_until_parked();
    let snapshot = ws_snap(cx, &ws, &root);
    assert_eq!(snapshot.waiting(&a()), Some(Waiting::Edits));
    assert_eq!(*snapshot.typing, HashSet::new());
}

#[gpui_kit::test]
fn a_new_snapshot_keeps_the_typing(cx: &mut TestAppContext) {
    let (_col, _state, ws, root) = typing(cx, &[a()]);
    let before = ws_snap(cx, &ws, &root).seq;
    ws.update(cx, |w, cx| w.send(&root, Command::ReloadAll, cx));
    cx.run_until_parked();
    let snapshot = ws_snap(cx, &ws, &root);
    assert!(snapshot.seq > before);
    assert_eq!(snapshot.waiting(&a()), Some(Waiting::Typing));
}

#[gpui_kit::test]
fn typing_that_does_not_change_wakes_no_reader(cx: &mut TestAppContext) {
    let (_col, _state, ws, root) = typing(cx, &[a()]);
    let woken = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = woken.clone();
    cx.update(|cx| cx.observe(&ws, move |_, _| count.set(count.get() + 1)))
        .detach();
    for _ in 0..50 {
        set(cx, &ws, &root, &[a()]);
    }
    assert_eq!(woken.get(), 0);
}

#[gpui_kit::test]
fn typing_refuses_a_pull_and_says_what_to_do(cx: &mut TestAppContext) {
    let (_col, _state, ws, root) = typing(cx, &[a()]);
    let notice = pull_refusal(cx, &ws, &root);
    let text = "\"a\" has text still being typed; press Enter in its box or save it first";
    assert_eq!(notice, Some(Notice::Waiting(text.to_owned())));
    assert!(!ws.read_with(cx, |w, _| w.is_switching(&root)));
}

#[gpui_kit::test]
fn autosave_leaves_a_request_that_is_only_being_typed_in(cx: &mut TestAppContext) {
    let (_col, _state, ws, root) = typing(cx, &[a()]);
    let saver = cx.new(|cx| Autosave::new(ws.clone(), None, cx));
    saver.update(cx, |s, cx| s.set_enabled(true, cx));
    let before = ws_snap(cx, &ws, &root).save_seq;
    let wait = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
    };
    wait(cx);
    assert_eq!(ws_snap(cx, &ws, &root).save_seq, before, "nothing to write");
    // An edit in the same request is written as ever.
    ws.update(cx, |w, cx| {
        w.send(&root, edit_url("a.yml", "http://x/1"), cx)
    });
    wait(cx);
    assert!(ws_snap(cx, &ws, &root).save_seq > before);
}
