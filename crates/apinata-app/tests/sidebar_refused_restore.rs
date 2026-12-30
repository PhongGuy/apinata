//! A restore refused because something is in its way can be tried again once the way is clear:
//! the ticket, the undo step and the closed tabs are kept.

use crate::import_update::rig;
use crate::import_update_undo::{THREE, files, harness, prune_two};
use crate::sidebar_trash::{
    click_undo, ctrl_z, expire_toasts, has, press, select_and_delete, shell_with_trash,
    shell_with_trash_files,
};
use crate::support::*;

use apinata_app::command::{Command, Notice, NoticeKind};
use apinata_app::sidebar::batch::{Batch, Verb};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// A folder of a collection that is a link out of it for now.
pub(crate) struct Swapped {
    at: PathBuf,
    out: TempDir,
}

pub(crate) fn swap(at: PathBuf) -> Swapped {
    let out = tempfile::tempdir().unwrap();
    fs::rename(&at, out.path().join("real")).unwrap();
    fs::create_dir(out.path().join("linked")).unwrap();
    std::os::unix::fs::symlink(out.path().join("linked"), &at).unwrap();
    Swapped { at, out }
}

impl Swapped {
    /// Takes the link away, which leaves no folder at all.
    pub(crate) fn unlink(&self) {
        let linked = fs::read_dir(self.out.path().join("linked")).unwrap();
        assert_eq!(linked.count(), 0, "nothing was restored behind the link");
        fs::remove_file(&self.at).unwrap();
    }

    pub(crate) fn put_back(&self) {
        fs::rename(self.out.path().join("real"), &self.at).unwrap();
    }

    /// Puts the folder back, and has the app read it as the file watcher would.
    pub(crate) fn put_right(self, cx: &mut TestAppContext, h: &SidebarHarness) {
        self.unlink();
        self.put_back();
        reload(cx, h);
    }
}

pub(crate) fn reload(cx: &mut TestAppContext, h: &SidebarHarness) {
    h.ws.update(cx, |w, cx| w.send(&h.root, Command::ReloadAll, cx));
    cx.run_until_parked();
    frame(cx, h.win);
}

pub(crate) fn undo(cx: &mut TestAppContext, h: &SidebarHarness) {
    focus_tree(cx, h);
    ctrl_z(cx, h);
}

/// The text of the newest toast.
pub(crate) fn said(cx: &mut TestAppContext) -> String {
    let log = cx.update(apinata_app::notice_log::log);
    log.read_with(cx, |log, _| log.records().next().unwrap().text.to_string())
}

pub(crate) const F_IS_GONE: &str = "Restored 0 of 1. Could not restore: x.yml \
    (\"f\" is no longer a real folder. Put it back, then undo again)";

fn click_row(cx: &mut TestAppContext, h: &SidebarHarness, path: &str) {
    cx.update_window(h.win, |_, w, cx| w.click(row(path), cx))
        .unwrap();
    frame(cx, h.win);
}

fn delete_x(cx: &mut TestAppContext, h: &SidebarHarness) {
    let shown = |w: &mut gpui_kit::Window| w.try_find(row("f/x.yml")).is_some();
    if !cx.update_window(h.win, |_, w, _| shown(w)).unwrap() {
        click_row(cx, h, "f");
    }
    select_and_delete(cx, h, "f/x.yml");
    assert!(!h.root.join("f/x.yml").exists());
}

fn open_kinds(cx: &mut TestAppContext, h: &SidebarHarness) -> Vec<String> {
    h.ws.read_with(cx, |w, _| {
        let entries = w.tabs().entries().iter();
        entries.map(|e| format!("{:?}", e.kind)).collect()
    })
}

#[gpui_kit::test]
fn the_key_works_again_once_the_folder_is_back(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_trash(cx);
    open_tab(cx, &h.ws, &h.root, "f/x.yml");
    let tabs = open_kinds(cx, &h);
    delete_x(cx, &h);
    assert!(open_kinds(cx, &h).is_empty());
    let swapped = swap(h.root.join("f"));
    // However often it is pressed.
    for _ in 0..3 {
        undo(cx, &h);
        assert!(has(cx, &h, "toast-error"));
        assert_eq!(said(cx), F_IS_GONE);
        assert_eq!(bin.len(), 1);
        expire_toasts(cx, &h);
    }
    // Neither the link nor, once it is gone, the missing folder takes the file.
    swapped.unlink();
    undo(cx, &h);
    assert_eq!(said(cx), F_IS_GONE);
    assert!(!h.root.join("f").exists());
    // The app has not read the folder again yet when the key comes.
    swapped.put_back();
    undo(cx, &h);
    assert_eq!(said(cx), "Restored \"x\"");
    assert!(h.root.join("f/x.yml").exists());
    assert_eq!(bin.len(), 0);
    assert_eq!(open_kinds(cx, &h), tabs, "and so did its tab");
}

#[gpui_kit::test]
fn a_taken_name_can_be_retried_once_it_is_free(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    let at = h.root.join("a.yml");
    fs::write(&at, request("newer", "http://x/9")).unwrap();
    click_undo(cx, &h);
    let why = "a.yml already exists, so the restored copy was left in the trash)";
    assert!(said(cx).ends_with(why), "{}", said(cx));
    assert_eq!(bin.len(), 1);
    fs::remove_file(&at).unwrap();
    undo(cx, &h);
    assert!(at.exists(), "the file came back");
    undo(cx, &h);
    assert_eq!(said(cx), "Restored \"a\"", "nothing is left to undo");
}

#[gpui_kit::test]
fn the_undo_in_the_log_works_after_the_key_was_refused(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_trash(cx);
    delete_x(cx, &h);
    let log = cx.update(apinata_app::notice_log::log);
    let id = log.read_with(cx, |log, _| log.records().next().unwrap().id);
    let swapped = swap(h.root.join("f"));
    undo(cx, &h);
    swapped.put_right(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        apinata_app::notice_log::run(id, "undo-delete", w, cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(h.root.join("f/x.yml").exists(), "the file came back");
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn each_item_comes_back_as_soon_as_its_way_is_clear(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_trash(cx);
    click_row(cx, &h, "f");
    click_row(cx, &h, "a.yml");
    secondary_click(cx, h.win, row("f/x.yml"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    assert_eq!(bin.len(), 2);
    let swapped = swap(h.root.join("f"));
    let a = h.root.join("a.yml");
    fs::write(&a, request("newer", "http://x/9")).unwrap();
    undo(cx, &h);
    assert_eq!(bin.len(), 2);
    fs::remove_file(&a).unwrap();
    undo(cx, &h);
    assert_eq!(said(cx), F_IS_GONE.replace("0 of 1", "1 of 2"));
    assert!(a.exists());
    assert_eq!(bin.len(), 1);
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert_eq!(said(cx), "Restored \"x\"");
    assert!(h.root.join("f/x.yml").exists());
}

#[gpui_kit::test]
fn requests_an_update_removed_come_back_the_same_way(cx: &mut TestAppContext) {
    let r = rig(cx);
    let root = r.open_spec(cx, THREE);
    let before = files(&root);
    cx.update(apinata_app::keymap::init);
    prune_two(cx, &r, &root);
    let h = harness(cx, &r, root.clone());
    let swapped = swap(root.join("legacy"));
    click_undo(cx, &h);
    assert_eq!(r.bin.len(), 2);
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert_eq!(r.bin.len(), 0);
    assert_eq!(files(&root), before, "every file is back byte for byte");
}

// Its answer decides what the next press is about.
#[gpui_kit::test]
fn the_key_waits_for_a_restore_on_its_way(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    delete_x(cx, &h);
    let _swapped = swap(h.root.join("f"));
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        w.press(&secondary("z"), cx);
        w.press(&secondary("z"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(bin.len(), 2, "the older delete was not undone");
    assert!(!h.root.join("a.yml").exists());
}

#[gpui_kit::test]
fn a_restore_on_its_way_holds_no_other_collection_and_no_delete(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_trash(cx);
    let other = write_tree(&[
        ("opencollection.yml", ROOT),
        ("o.yml", &request("O", "http://x/o")),
    ]);
    h.ws.update(cx, |w, cx| w.open(other.path().to_path_buf(), cx));
    cx.run_until_parked();
    frame(cx, h.win);
    let o = apinata_app::sidebar::model::node_id(1, &ip("o.yml"));
    cx.update_window(h.win, |_, w, cx| w.click(o, cx)).unwrap();
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    assert!(!other.path().join("o.yml").exists());
    select_and_delete(cx, &h, "a.yml");
    let z_twice = |w: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
        w.press(&secondary("z"), cx);
        w.press(&secondary("z"), cx);
    };
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| z_twice(w, cx)).unwrap();
    cx.run_until_parked();
    assert!(h.root.join("a.yml").exists());
    assert!(
        other.path().join("o.yml").exists(),
        "the other collection's"
    );
    // The second key is meant for the delete that is still landing.
    select_and_delete(cx, &h, "a.yml");
    cx.update_window(h.win, |_, w, cx| w.click(row("b.yml"), cx))
        .unwrap();
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        w.press(&secondary("z"), cx);
        w.press("delete", cx);
        w.press(&secondary("z"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(h.root.join("a.yml").exists() && h.root.join("b.yml").exists());
    assert_eq!(bin.len(), 0);
}

#[test]
fn a_batch_tells_which_tickets_are_used_up() {
    let root = Path::new("/c");
    let sent = vec![(10, ip("b.yml")), (11, ip("f/x.yml")), (12, ip("c.yml"))];
    let mut batch = Batch::new(Verb::Restore, root.to_path_buf(), 0, sent)
        .with_unsent(vec![(ip("a.yml"), "in the way".into())])
        .undoing(7, BTreeSet::from([1, 2, 3]));
    let failed = NoticeKind::Failed {
        target: None,
        message: "full disk".into(),
        row: None,
    };
    let refused = NoticeKind::NotRestored {
        item: ip("b.yml"),
        ticket: 3,
        why: "taken".into(),
    };
    let restored = NoticeKind::Restored(ip("f/x.yml"));
    for (command, kind) in [(10, refused), (11, restored), (12, failed)] {
        assert!(batch.record(root, 0, &Notice { command, kind }));
    }
    assert!(batch.is_finished());
    assert_eq!(batch.undoes(), Some((7, &BTreeSet::from([1, 2]))));
    assert_eq!(batch.restored(), [ip("f/x.yml")]);
    assert_eq!(batch.restored_message(), None);
    let (_, text) = batch.summary().expect("a failure");
    let whys = "b.yml (taken), c.yml (full disk), a.yml (in the way)";
    assert_eq!(text, format!("Restored 1 of 4. Could not restore: {whys}"));
}

// `a` comes back first, and the number of `f` can't be put back through the link.
#[gpui_kit::test]
fn an_item_that_is_back_is_told_as_restored_though_its_siblings_kept_their_numbers(
    cx: &mut TestAppContext,
) {
    let files = vec![
        ("opencollection.yml", ROOT.to_string()),
        ("a.yml", request("A", "http://x/a")),
        ("f/folder.yml", folder("F").replace("seq: 1", "seq: 2")),
        ("f/x.yml", request("X", "http://x/x")),
    ];
    let (h, bin) = shell_with_trash_files(cx, files);
    open_tab(cx, &h.ws, &h.root, "f/x.yml");
    open_tab(cx, &h.ws, &h.root, "a.yml");
    click_row(cx, &h, "a.yml");
    secondary_click(cx, h.win, row("f/x.yml"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    assert_eq!(bin.len(), 2);
    assert!(open_kinds(cx, &h).is_empty());
    let swapped = swap(h.root.join("f"));
    undo(cx, &h);
    assert!(h.root.join("a.yml").exists());
    assert_eq!(bin.len(), 1);
    let text = said(cx);
    let start = F_IS_GONE.replace("0 of 1", "1 of 2")
        + ". Restored, but could not renumber the siblings: f";
    assert!(text.starts_with(&start), "{text}");
    assert_eq!(open_kinds(cx, &h), [r#"Request(ItemPath("a.yml"))"#]);
    // `x` still waits for its folder, and a redo takes `a` alone.
    swapped.put_right(cx, &h);
    undo(cx, &h);
    assert_eq!(said(cx), "Restored \"x\"");
    assert_eq!(open_kinds(cx, &h).len(), 2);
    let redo = |cx: &mut TestAppContext| {
        focus_tree(cx, &h);
        press(cx, &h, &secondary("shift-z"));
        frame(cx, h.win);
    };
    redo(cx);
    assert!(!h.root.join("f/x.yml").exists());
    redo(cx);
    assert!(!h.root.join("a.yml").exists(), "it is in the redo list too");
    assert_eq!(bin.len(), 2);
}

#[gpui_kit::test]
fn a_folder_that_cannot_be_opened_is_named_not_the_one_inside_it(cx: &mut TestAppContext) {
    for item in ["o/b/x.yml", "o/x.yml"] {
        let files = vec![
            ("opencollection.yml", ROOT.to_string()),
            ("o/folder.yml", folder("O")),
            ("o/b/folder.yml", folder("B")),
            (item, request("X", "http://x/x")),
        ];
        let (h, bin) = shell_with_trash_files(cx, files);
        click_row(cx, &h, "o");
        if item == "o/b/x.yml" {
            click_row(cx, &h, "o/b");
        }
        select_and_delete(cx, &h, item);
        assert_eq!(bin.len(), 1);
        let closed = ModeGuard::set(h.root.join("o"), 0o000);
        if fs::read_dir(h.root.join("o")).is_ok() {
            return; // running as root: permissions do not block reads
        }
        // The first press asks the actor, the next one the disk.
        for _ in 0..2 {
            undo(cx, &h);
            assert_eq!(
                said(cx),
                "Restored 0 of 1. Could not restore: x.yml (\"o\" can't be opened. Allow access \
                 to it, then undo again)"
            );
            assert_eq!(bin.len(), 1);
            expire_toasts(cx, &h);
        }
        closed.restore();
        undo(cx, &h);
        assert_eq!(said(cx), "Restored \"x\"");
        assert!(h.root.join(item).exists());
    }
}
