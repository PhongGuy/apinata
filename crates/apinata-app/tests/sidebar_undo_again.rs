//! The notice of a refused undo offers Undo again, so a delete can be put back however its way was
//! cleared, also when Ctrl+Z is about a newer step by then.

use crate::sidebar_held_steps::{expand, open, rename};
use crate::sidebar_refused_restore::{F_IS_GONE, reload, said, swap, undo};
use crate::sidebar_trash::{click_undo, expire_toasts, has, press, select_and_delete};
use crate::support::*;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use std::cell::Cell;
use std::fs;
use std::rc::Rc;
use std::time::Duration;

/// The number of the newest notice in the log.
fn newest_notice(cx: &mut TestAppContext) -> u64 {
    let log = cx.update(apinata_app::notice_log::log);
    log.read_with(cx, |log, _| log.records().next().unwrap().id)
}

fn undo_from_log(cx: &mut TestAppContext, h: &SidebarHarness, notice: u64) {
    cx.update_window(h.win, |_, w, cx| {
        apinata_app::notice_log::run(notice, "undo-delete", w, cx)
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, h.win);
}

#[gpui_kit::test]
fn a_name_freed_in_the_sidebar_lets_the_refusals_undo_work(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    let (a, other) = (h.root.join("a.yml"), h.root.join("other.yml"));
    select_and_delete(cx, &h, "a.yml");
    fs::write(&a, request("newer", "http://x/9")).unwrap();
    reload(cx, &h);
    // The first click sends the restore, the second finds the name still taken.
    for _ in 0..2 {
        click_undo(cx, &h);
        assert!(said(cx).contains("already exists"), "{}", said(cx));
        // The toast that was clicked still shows while it closes.
        cx.executor().advance_clock(Duration::from_secs(1));
        frame(cx, h.win);
        assert!(has(cx, &h, "toast-error"));
        assert!(has(cx, &h, "undo-delete"), "the refusal offers Undo");
        assert_eq!(bin.len(), 1);
    }
    rename(cx, &h, "a.yml", "other");
    click_undo(cx, &h);
    assert_eq!(said(cx), "Restored \"a\"");
    assert!(fs::read_to_string(&a).unwrap().contains("http://x/a"));
    assert!(fs::read_to_string(&other).unwrap().contains("http://x/9"));
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn a_folder_named_back_in_the_sidebar_lets_the_logs_undo_work(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    select_and_delete(cx, &h, "f/x.yml");
    fs::rename(h.root.join("f"), h.root.join("k")).unwrap();
    fs::write(h.root.join("k/folder.yml"), folder("k")).unwrap();
    reload(cx, &h);
    click_undo(cx, &h);
    assert_eq!(said(cx), F_IS_GONE);
    let refusal = newest_notice(cx);
    rename(cx, &h, "k", "f");
    // The rename is the newest step, so the key takes it back.
    undo(cx, &h);
    assert!(h.root.join("k").exists() && !h.root.join("f").exists());
    rename(cx, &h, "k", "f");
    undo_from_log(cx, &h, refusal);
    assert!(h.root.join("f/x.yml").exists(), "the file came back");
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn a_delete_claimed_while_it_lands_offers_undo_when_refused(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    let a = h.root.join("a.yml");
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        w.press("delete", cx);
        w.press(&secondary("z"), cx);
    })
    .unwrap();
    // The name is taken after the delete and before its restore.
    while a.exists() {
        assert!(cx.executor().tick(), "the delete is sent");
    }
    fs::write(&a, request("newer", "http://x/9")).unwrap();
    cx.run_until_parked();
    frame(cx, h.win);
    assert!(said(cx).contains("already exists"), "{}", said(cx));
    assert_eq!(bin.len(), 1);
    assert!(has(cx, &h, "undo-delete"), "the refusal offers Undo");
    fs::remove_file(&a).unwrap();
    click_undo(cx, &h);
    assert!(fs::read_to_string(&a).unwrap().contains("http://x/a"));
    assert_eq!(bin.len(), 0);
}

// The log keeps the buttons of ten notices only, and some of them have no key.
#[gpui_kit::test]
fn a_held_key_that_finds_everything_blocked_takes_no_button_away(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    let runs = Rc::new(Cell::new(0));
    let count = Rc::clone(&runs);
    cx.update_window(h.win, |_, w, cx| {
        let run = move |_: &mut _, _: &mut _| count.set(count.get() + 1);
        apinata_app::undo_toast::show_undo_toast("Discarded", 999, run, w, cx);
    })
    .unwrap();
    let older = newest_notice(cx);
    expire_toasts(cx, &h);
    select_and_delete(cx, &h, "f/x.yml");
    expire_toasts(cx, &h);
    let _swapped = swap(h.root.join("f"));
    focus_tree(cx, &h);
    for _ in 0..12 {
        press(cx, &h, &secondary("z"));
        assert_eq!(said(cx), F_IS_GONE);
    }
    assert_eq!(bin.len(), 1);
    undo_from_log(cx, &h, older);
    assert_eq!(runs.get(), 1, "the older notice still has its button");
}

#[gpui_kit::test]
fn a_blocked_key_leaves_the_refusals_undo_up(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    select_and_delete(cx, &h, "f/x.yml");
    let swapped = swap(h.root.join("f"));
    for _ in 0..2 {
        undo(cx, &h);
        assert_eq!(said(cx), F_IS_GONE);
        assert!(has(cx, &h, "undo-delete"), "the refusal offers Undo");
    }
    // The plain error lies over the button for its five seconds.
    cx.executor().advance_clock(Duration::from_secs(5));
    frame(cx, h.win);
    assert!(has(cx, &h, "undo-delete"), "it stays for ten");
    swapped.put_right(cx, &h);
    click_undo(cx, &h);
    assert!(h.root.join("f/x.yml").exists());
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn a_partial_restore_offers_undo_for_what_is_left(cx: &mut TestAppContext) {
    let (h, bin) = open(cx, vec![]);
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    secondary_click(cx, h.win, row("f/x.yml"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    assert_eq!(bin.len(), 2);
    let swapped = swap(h.root.join("f"));
    let a = h.root.join("a.yml");
    fs::write(&a, request("newer", "http://x/9")).unwrap();
    undo(cx, &h);
    assert_eq!(bin.len(), 2);
    expire_toasts(cx, &h);
    fs::remove_file(&a).unwrap();
    undo(cx, &h);
    assert_eq!(said(cx), F_IS_GONE.replace("0 of 1", "1 of 2"));
    assert!(has(cx, &h, "toast-warning"));
    assert!(has(cx, &h, "undo-delete"), "the warning offers Undo");
    swapped.put_right(cx, &h);
    click_undo(cx, &h);
    assert!(a.exists() && h.root.join("f/x.yml").exists());
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn a_folder_that_cannot_be_looked_into_keeps_the_step(cx: &mut TestAppContext) {
    let nested = vec![
        ("o/folder.yml", folder("o")),
        ("o/b/folder.yml", folder("b")),
        ("o/b/v.yml", request("v", "http://x/v")),
    ];
    let (h, bin) = open(cx, nested);
    expand(cx, &h, "o");
    expand(cx, &h, "o/b");
    select_and_delete(cx, &h, "o/b/v.yml");
    assert_eq!(bin.len(), 1);
    let locked = ModeGuard::set(h.root.join("o"), 0o000);
    if fs::read_dir(h.root.join("o")).is_ok() {
        return; // running as root: permissions do not block reads
    }
    undo(cx, &h);
    assert_eq!(bin.len(), 1);
    locked.restore();
    undo(cx, &h);
    assert!(h.root.join("o/b/v.yml").exists(), "the file came back");
    assert_eq!(bin.len(), 0);
}
