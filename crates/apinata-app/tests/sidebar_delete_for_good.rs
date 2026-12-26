//! After the Recycle Bin says it can never hold an item, the sidebar asks once whether to delete
//! it for good. Only the red button deletes. The refusal comes from a fake trash.

use crate::approval_prompt::mouse;
use crate::sidebar_trash::{
    click_undo, ctrl_z, delete_then_ctrl_z_at_once, has, press, select_and_delete, shell_with_bin,
};
use crate::support::fake_trash::FakeTrash;
use crate::support::*;

use apinata_app::actor::Faults;
use apinata_app::command::{Command, Target, TreeOp};
use apinata_app::sidebar::UndoDelete;
use apinata_app::sidebar::batch::{Batch, Verb};
use apinata_app::sidebar::model::node_id;
use apinata_app::workspace::WorkspaceEvent;
use apinata_core::ItemPath;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, TestAppContext, Window};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const NO_BIN: &str = "there is no Recycle Bin for this location";
const YES: &str = "confirm-delete-for-good";

fn shell(
    cx: &mut TestAppContext,
    refused: &'static [&'static str],
) -> (SidebarHarness, Arc<FakeTrash>) {
    let bin = Arc::new(FakeTrash::cannot_hold(refused, NO_BIN));
    (shell_with_bin(cx, multi_files(), bin.clone()), bin)
}

pub(crate) fn prompt(cx: &mut TestAppContext) -> (String, String) {
    let win = confirm_window(cx).expect("a confirm dialog is open");
    let text = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(id)
                .and_then(|e| e.label().map(str::to_owned))
                .unwrap_or_default()
        })
        .unwrap()
    };
    (text(cx, "confirm-dialog"), text(cx, "confirm-detail"))
}

pub(crate) fn logged(cx: &mut TestAppContext, part: &str) -> bool {
    cx.update(|cx| {
        let log = apinata_app::notice_log::log(cx);
        log.read(cx).records().any(|r| r.text.contains(part))
    })
}

fn yes(cx: &mut TestAppContext, h: &SidebarHarness) {
    answer_confirm(cx, YES);
    frame(cx, h.win);
}

#[gpui_kit::test]
fn a_refused_file_is_asked_about_and_only_the_button_deletes_it(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, &["a.yml"]);
    let file = h.root.join("a.yml");
    let text = fs::read_to_string(&file).unwrap();
    // Enter, Escape and the Cancel button each keep the file.
    for key in [Some("enter"), Some("escape"), None] {
        select_and_delete(cx, &h, "a.yml");
        let (title, detail) = prompt(cx);
        assert_eq!(title, "Delete \"a.yml\" for good?");
        assert_eq!(
            detail,
            "There is no Recycle Bin for this location. This is permanent."
        );
        match key {
            Some(key) => press(cx, &h, key),
            None => answer_confirm(cx, "confirm-cancel"),
        }
        assert!(!confirm_open(cx));
        assert_eq!(fs::read_to_string(&file).unwrap(), text, "{key:?}");
    }
    assert!(
        !logged(cx, "Could not delete"),
        "the question replaces the error"
    );
    select_and_delete(cx, &h, "a.yml");
    assert!(file.exists(), "asking deletes nothing");
    yes(cx, &h);
    assert!(!file.exists());
    assert!(!has(cx, &h, "undo-delete"), "there is nothing to undo");
    assert_eq!(bin.len(), 0);
    assert!(h.root.join("b.yml").exists());
}

#[gpui_kit::test]
fn a_refused_folder_goes_with_what_is_inside(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["f"]);
    select_and_delete(cx, &h, "f");
    let (title, detail) = prompt(cx);
    assert_eq!(title, "Delete \"f\" for good?");
    assert!(
        detail.contains("Everything inside it is deleted too."),
        "{detail}"
    );
    assert!(h.root.join("f/x.yml").exists());
    yes(cx, &h);
    assert!(!h.root.join("f").exists());
}

#[gpui_kit::test]
fn any_other_refusal_only_reports(cx: &mut TestAppContext) {
    let bin = Arc::new(FakeTrash::refusing("access is denied"));
    let h = shell_with_bin(cx, multi_files(), bin);
    select_and_delete(cx, &h, "a.yml");
    assert!(!confirm_open(cx));
    assert!(logged(cx, "access is denied"));
    assert!(h.root.join("a.yml").exists());
}

fn five() -> Vec<(&'static str, String)> {
    let mut files = vec![("opencollection.yml", ROOT.to_string())];
    for name in ["a.yml", "b.yml", "c.yml", "d.yml", "e.yml"] {
        files.push((name, request(name, "http://x/r")));
    }
    files
}

// Deletes five, two of them refused, answers the one question and undoes the rest.
fn delete_five(cx: &mut TestAppContext, agree: bool) {
    let bin = Arc::new(FakeTrash::cannot_hold(&["b.yml", "d.yml"], NO_BIN));
    let h = shell_with_bin(cx, five(), bin.clone());
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    for rel in ["b.yml", "c.yml", "d.yml", "e.yml"] {
        secondary_click(cx, h.win, row(rel));
    }
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    let (title, detail) = prompt(cx);
    assert_eq!(title, "Delete 2 items for good?");
    assert!(detail.contains("Items: \"b.yml\", \"d.yml\"."), "{detail}");
    assert_eq!(bin.len(), 3);
    answer_confirm(cx, if agree { YES } else { "confirm-cancel" });
    assert!(!confirm_open(cx), "one question for the batch");
    click_undo(cx, &h);
    for rel in ["a.yml", "c.yml", "e.yml"] {
        assert!(h.root.join(rel).exists(), "{rel} came back");
    }
    for rel in ["b.yml", "d.yml"] {
        assert_eq!(h.root.join(rel).exists(), !agree, "{rel}");
    }
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn a_no_for_two_of_five_keeps_them_and_undo_restores_the_rest(cx: &mut TestAppContext) {
    delete_five(cx, false);
}

#[gpui_kit::test]
fn a_yes_for_two_of_five_deletes_them_and_undo_restores_the_rest(cx: &mut TestAppContext) {
    delete_five(cx, true);
}

#[gpui_kit::test]
fn unsaved_edits_and_the_tab_stay_until_the_yes(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    open_tab(cx, &h.ws, &h.root, "a.yml");
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, edit_url("a.yml", "http://x/edited"), cx)
    });
    cx.run_until_parked();
    let open = |cx: &mut TestAppContext| h.ws.read_with(cx, |w, _| w.tabs().entries().len());
    for id in ["confirm-cancel", YES] {
        select_and_delete(cx, &h, "a.yml");
        // Unsaved edits ask before the trash is tried, then again for good.
        answer_confirm(cx, "confirm-delete");
        let (_, detail) = prompt(cx);
        assert!(detail.contains("Unsaved edits are lost."), "{detail}");
        let snap = ws_snap(cx, &h.ws, &h.root);
        let a = snap.content.rows.iter().find(|r| r.path == ip("a.yml"));
        assert!(a.expect("a row").dirty, "the edit is still there");
        assert_eq!(open(cx), 1);
        answer_confirm(cx, id);
        frame(cx, h.win);
    }
    assert_eq!(open(cx), 0);
    assert!(!h.root.join("a.yml").exists());
}

#[gpui_kit::test]
fn a_ctrl_z_before_the_refusal_means_no_question(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    delete_then_ctrl_z_at_once(cx, &h, "a.yml", 1);
    assert!(!confirm_open(cx));
    assert!(h.root.join("a.yml").exists());
    assert!(logged(cx, NO_BIN));
}

#[gpui_kit::test]
fn a_refusal_while_another_dialog_is_open_is_a_toast(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        w.press("delete", cx);
        let other = apinata_app::confirm::discard_ask("Another question?");
        drop(apinata_app::confirm::ask(other, w, cx));
    })
    .unwrap();
    assert_eq!(prompt(cx).0, "Another question?");
    assert!(logged(cx, "to delete it for good, use your file manager"));
    answer_confirm(cx, "confirm-cancel");
    assert!(!confirm_open(cx), "no second question was waiting");
    assert!(h.root.join("a.yml").exists());
}

#[gpui_kit::test]
fn a_yes_for_a_reopened_collection_deletes_nothing(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    select_and_delete(cx, &h, "a.yml");
    assert!(confirm_open(cx));
    h.ws.update(cx, |w, cx| w.close(&h.root, cx));
    cx.run_until_parked();
    h.ws.update(cx, |w, cx| w.open(h.root.clone(), cx));
    cx.run_until_parked();
    yes(cx, &h);
    assert!(h.root.join("a.yml").exists());
    // The answered offer no longer blocks the next one.
    select_and_delete(cx, &h, "a.yml");
    assert!(confirm_open(cx));
}

// Asks about `asked`, swaps `swapped` for a link out of the collection, then says yes.
#[cfg(unix)]
fn swap_while_asking(cx: &mut TestAppContext, asked: &'static str, swapped: &str) {
    use std::os::unix::fs::symlink;
    let (h, _bin) = shell(cx, &["a.yml", "f", "x.yml"]);
    if asked == "f/x.yml" {
        cx.update_window(h.win, |_, w, cx| w.click(row("f"), cx))
            .unwrap(); // expands f
        frame(cx, h.win);
    }
    let out = tempfile::tempdir().unwrap();
    fs::write(out.path().join("a.yml"), "outside").unwrap();
    fs::write(out.path().join("x.yml"), "outside").unwrap();
    select_and_delete(cx, &h, asked);
    assert!(confirm_open(cx));
    let at = h.root.join(swapped);
    if swapped == "f" {
        fs::remove_dir_all(&at).unwrap();
        symlink(out.path(), &at).unwrap();
    } else {
        fs::remove_file(&at).unwrap();
        symlink(out.path().join("a.yml"), &at).unwrap();
    }
    yes(cx, &h);
    for name in ["a.yml", "x.yml"] {
        let text = fs::read_to_string(out.path().join(name)).unwrap();
        assert_eq!(text, "outside", "{name}");
    }
    assert!(fs::symlink_metadata(&at).is_ok(), "the link stays");
    assert!(logged(cx, "Deleted 0 of 1. Could not delete: "));
    assert!(!confirm_open(cx), "no second offer");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_file_swapped_for_a_link_while_asking_deletes_nothing(cx: &mut TestAppContext) {
    swap_while_asking(cx, "a.yml", "a.yml");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_folder_swapped_for_a_link_while_asking_deletes_nothing(cx: &mut TestAppContext) {
    swap_while_asking(cx, "f", "f");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_parent_swapped_for_a_link_while_asking_deletes_nothing(cx: &mut TestAppContext) {
    swap_while_asking(cx, "f/x.yml", "f");
}

#[gpui_kit::test]
fn a_changed_kind_while_asking_deletes_nothing(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    select_and_delete(cx, &h, "a.yml");
    let at = h.root.join("a.yml");
    fs::remove_file(&at).unwrap();
    fs::create_dir(&at).unwrap();
    fs::write(at.join("keep.txt"), "keep").unwrap();
    yes(cx, &h);
    assert_eq!(fs::read_to_string(at.join("keep.txt")).unwrap(), "keep");
}

// The ordinary question about "f" names the edits too, before the trash is tried.
fn agree_to_lose_edits(cx: &mut TestAppContext) {
    let (title, detail) = prompt(cx);
    assert_eq!(title, "Delete \"F\"?");
    assert_eq!(
        detail,
        "Everything inside it is deleted too. Unsaved edits are lost, and Undo doesn't bring them \
         back."
    );
    answer_confirm(cx, "confirm-delete");
}

// Edits `edited`, filters it out of the tree and expects the question about "f" to name it.
fn hidden_edits_are_named(cx: &mut TestAppContext, h: &SidebarHarness, edited: &str) {
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, edit_url(edited, "http://x/edited"), cx)
    });
    cx.run_until_parked();
    let input = h.view.read_with(cx, |s, _| s.filter().clone());
    cx.update_window(h.win, |_, w, cx| {
        input.update(cx, |i, cx| i.focus(w, cx));
        w.input("X", cx);
    })
    .unwrap();
    frame(cx, h.win);
    let hidden = h.view.read_with(cx, |s, _| s.row_expanded(&row(edited)));
    assert_eq!(hidden, None, "the filter hides the edited request");
    select_and_delete(cx, h, "f");
    agree_to_lose_edits(cx);
    let (title, detail) = prompt(cx);
    assert_eq!(title, "Delete \"f\" for good?");
    assert!(detail.contains("Unsaved edits are lost."), "{detail}");
    answer_confirm(cx, "confirm-cancel");
    assert!(h.root.join("f/x.yml").exists());
}

#[gpui_kit::test]
fn unsaved_edits_a_filter_hides_in_a_refused_folder_are_named(cx: &mut TestAppContext) {
    let bin = Arc::new(FakeTrash::cannot_hold(&["f"], NO_BIN));
    let h = shell_with_bin(cx, range_files(), bin);
    hidden_edits_are_named(cx, &h, "f/z.yml");
}

// An edit the actor holds back because the file changed on disk leaves its row clean.
#[gpui_kit::test]
fn edits_held_back_in_a_refused_folder_are_named(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml", "f"]);
    let file = h.root.join("f/x.yml");
    fs::write(&file, request("x", "http://x/disk")).unwrap();
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, Command::Reload(vec![file.clone()]), cx);
        w.send(&h.root, edit_url("f/x.yml", "http://x/edited"), cx);
    });
    cx.run_until_parked();
    let snap = ws_snap(cx, &h.ws, &h.root);
    assert!(snap.stale.contains_key(&Target::Request(ip("f/x.yml"))));
    assert!(snap.content.rows.iter().all(|r| !r.dirty));
    select_and_delete(cx, &h, "a.yml");
    let (_, detail) = prompt(cx);
    assert!(
        !detail.contains("Unsaved edits"),
        "held elsewhere: {detail}"
    );
    answer_confirm(cx, "confirm-cancel");
    select_and_delete(cx, &h, "f");
    agree_to_lose_edits(cx);
    let (_, detail) = prompt(cx);
    assert!(detail.contains("Unsaved edits are lost."), "{detail}");
    answer_confirm(cx, "confirm-cancel");
}

// A request never saved has no file, and goes with the folder all the same.
#[gpui_kit::test]
fn a_draft_a_filter_hides_in_a_refused_folder_is_named(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["f"]);
    h.ws.update(cx, |w, cx| w.new_draft(&h.root, ip("f"), cx))
        .expect("a draft");
    cx.run_until_parked();
    let draft = h.ws.read_with(cx, |w, _| {
        let tab = w.tabs().active().expect("the draft tab");
        tab.item().expect("a request").as_str().to_owned()
    });
    assert!(draft.starts_with("f/"), "{draft}");
    hidden_edits_are_named(cx, &h, &draft);
}

// The first click of a double click answers the ordinary prompt, so the second meets this one.
#[gpui_kit::test]
fn the_second_half_of_a_double_click_deletes_nothing(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, edit_url("a.yml", "http://x/edited"), cx)
    });
    cx.run_until_parked();
    select_and_delete(cx, &h, "a.yml");
    let center = |cx: &mut TestAppContext, id: &'static str| {
        frame(cx, h.win);
        cx.update_window(h.win, |_, w, _| w.find(id).bounds().center())
            .unwrap()
    };
    let at = center(cx, "confirm-delete");
    mouse(cx, h.win, at, 1);
    let at = center(cx, YES);
    mouse(cx, h.win, at, 2);
    assert!(h.root.join("a.yml").exists());
    assert_eq!(prompt(cx).0, "Delete \"a.yml\" for good?");
    mouse(cx, h.win, at, 1);
    assert!(!confirm_open(cx));
    assert!(!h.root.join("a.yml").exists());
}

#[gpui_kit::test]
fn a_question_that_goes_away_keeps_the_file_and_the_next_delete_asks(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    select_and_delete(cx, &h, "a.yml");
    assert!(confirm_open(cx));
    cx.update_window(h.win, |_, w, cx| w.close_dialog(cx))
        .unwrap();
    cx.run_until_parked();
    assert!(!confirm_open(cx));
    assert!(h.root.join("a.yml").exists());
    select_and_delete(cx, &h, "a.yml");
    assert_eq!(prompt(cx).0, "Delete \"a.yml\" for good?");
}

// An older toast's Undo pressed while the question is open leaves a delete to redo.
// `held` answers while a branch switch refuses every write.
fn redo_after_answer(cx: &mut TestAppContext, answer: &'static str, held: bool) -> bool {
    let (h, _bin) = shell(cx, &["a.yml"]);
    let c = h.root.join("c.yml");
    select_and_delete(cx, &h, "c.yml");
    assert!(!c.exists());
    select_and_delete(cx, &h, "a.yml");
    assert!(confirm_open(cx));
    cx.update_window(h.win, |_, w, cx| {
        h.view.update(cx, |s, cx| s.undo_delete(&UndoDelete, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert!(c.exists(), "the undo brought it back");
    if held {
        h.ws.update(cx, |w, cx| w.begin_switch(&h.root, cx));
    }
    answer_confirm(cx, answer);
    frame(cx, h.win);
    if held {
        h.ws.update(cx, |w, cx| w.end_switch(&h.root, cx));
        cx.run_until_parked();
    }
    focus_tree(cx, &h);
    press(cx, &h, &secondary("shift-z"));
    frame(cx, h.win);
    !c.exists()
}

#[gpui_kit::test]
fn a_no_keeps_the_redo(cx: &mut TestAppContext) {
    assert!(redo_after_answer(cx, "confirm-cancel", false));
}

#[gpui_kit::test]
fn a_yes_ends_the_redo(cx: &mut TestAppContext) {
    assert!(!redo_after_answer(cx, YES, false));
}

#[gpui_kit::test]
fn a_yes_that_sends_nothing_keeps_the_redo(cx: &mut TestAppContext) {
    assert!(redo_after_answer(cx, YES, true));
}

#[gpui_kit::test]
fn a_yes_during_a_branch_switch_says_what_was_not_deleted(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml", "b.yml"]);
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    secondary_click(cx, h.win, row("b.yml"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    assert_eq!(prompt(cx).0, "Delete 2 items for good?");
    h.ws.update(cx, |w, cx| w.begin_switch(&h.root, cx));
    yes(cx, &h);
    assert!(h.root.join("a.yml").exists() && h.root.join("b.yml").exists());
    let why = "(a branch switch or pull is running)";
    let text = format!("Deleted 0 of 2. Could not delete: a.yml {why}, b.yml {why}");
    assert!(logged(cx, &text));
    assert!(has(cx, &h, "toast-error"));
}

#[gpui_kit::test]
fn a_yes_in_a_read_only_team_collection_says_so(cx: &mut TestAppContext) {
    use crate::support::team::{shared_origin, start_team_as, team_started};
    let sb = crate::git_support::Sandbox::new();
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/a")),
    ]);
    shared_origin(&sb, col.path());
    http_ready(cx);
    let s = team_started(cx, &sb, &col, |_, _| {}).0;
    let bin = Arc::new(FakeTrash::cannot_hold(&["a.yml"], NO_BIN));
    s.ws.update(cx, |w, cx| {
        w.set_trash(bin);
        w.close(&s.root, cx);
        w.open(s.root.clone(), cx);
    });
    cx.run_until_parked();
    let (root, item) = (s.root.clone(), ip("a.yml"));
    s.ws.update(cx, |_, cx| {
        cx.emit(WorkspaceEvent::DeleteItem { root, item })
    });
    cx.run_until_parked();
    assert_eq!(prompt(cx).0, "Delete \"a.yml\" for good?");
    let debounce = std::time::Duration::from_millis(50);
    start_team_as(cx, &sb, &s, apinata_core::team::Role::Read, debounce);
    answer_confirm(cx, YES);
    assert!(s.root.join("a.yml").exists());
    let text = "Could not delete: a.yml (you can only read this collection)";
    assert!(logged(cx, text));
}

// Two deletes refused before the first question is answered: the second is only reported.
#[gpui_kit::test]
fn a_second_refusal_while_an_offer_waits_is_a_toast(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml", "b.yml"]);
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        for rel in ["a.yml", "b.yml"] {
            w.click(row(rel), cx);
            w.press("delete", cx);
        }
    })
    .unwrap();
    assert_eq!(prompt(cx).0, "Delete \"a.yml\" for good?");
    assert!(logged(cx, "b.yml (could not move it to the trash"));
    yes(cx, &h);
    assert!(!confirm_open(cx), "no second question was waiting");
    assert!(!h.root.join("a.yml").exists() && h.root.join("b.yml").exists());
}

fn can_undo(cx: &mut TestAppContext, h: &SidebarHarness) -> bool {
    h.view.read_with(cx, |s, cx| s.can_undo_in_tree(cx))
}

fn rename(cx: &mut TestAppContext, h: &SidebarHarness, rel: &str, name: &str) {
    cx.update_window(h.win, |_, w, cx| {
        h.view
            .update(cx, |v, cx| v.start_rename(&h.root, &ip(rel), w, cx))
    })
    .unwrap();
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        w.input(name, cx);
        w.press("enter", cx);
    })
    .unwrap();
    frame(cx, h.win);
}

fn expand_f(cx: &mut TestAppContext, h: &SidebarHarness) {
    cx.update_window(h.win, |_, w, cx| w.click(row("f"), cx))
        .unwrap();
    frame(cx, h.win);
}

fn undo_quietly(cx: &mut TestAppContext, h: &SidebarHarness) {
    focus_tree(cx, h);
    ctrl_z(cx, h);
    assert!(!has(cx, h, "toast-error") && !has(cx, h, "toast-warning"));
}

#[gpui_kit::test]
fn an_older_rename_of_the_deleted_item_is_no_longer_undoable(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["Z.yml"]);
    rename(cx, &h, "a.yml", "Z");
    assert!(h.root.join("Z.yml").exists() && can_undo(cx, &h));
    select_and_delete(cx, &h, "Z.yml");
    answer_confirm(cx, "confirm-cancel");
    assert!(can_undo(cx, &h), "a Cancel keeps the step");
    select_and_delete(cx, &h, "Z.yml");
    yes(cx, &h);
    assert!(!can_undo(cx, &h));
    undo_quietly(cx, &h);
    assert!(!h.root.join("a.yml").exists() && !h.root.join("Z.yml").exists());
}

#[gpui_kit::test]
fn an_older_trash_inside_the_deleted_folder_is_no_longer_undoable(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, &["f"]);
    expand_f(cx, &h);
    select_and_delete(cx, &h, "f/x.yml");
    assert!(can_undo(cx, &h));
    select_and_delete(cx, &h, "f");
    yes(cx, &h);
    assert!(!can_undo(cx, &h));
    undo_quietly(cx, &h);
    assert!(!h.root.join("f").exists());
    assert_eq!(bin.len(), 1, "the trashed copy stays in the trash");
}

#[gpui_kit::test]
fn a_delete_of_several_keeps_undo_for_those_outside_the_folder(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, &["f"]);
    expand_f(cx, &h);
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    secondary_click(cx, h.win, row("f/x.yml"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    assert_eq!(bin.len(), 2);
    // Drops the two-row selection, then deletes the folder.
    cx.update_window(h.win, |_, w, cx| w.click(row("b.yml"), cx))
        .unwrap();
    select_and_delete(cx, &h, "f");
    yes(cx, &h);
    assert!(can_undo(cx, &h));
    undo_quietly(cx, &h);
    assert!(h.root.join("a.yml").exists() && !h.root.join("f").exists());
    assert_eq!(bin.len(), 1);
    assert!(!can_undo(cx, &h));
}

// The older step names the path from before the folder's own rename.
#[gpui_kit::test]
fn a_step_is_found_through_a_later_rename_of_its_folder(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["Q.yml"]);
    expand_f(cx, &h);
    rename(cx, &h, "f/x.yml", "Q");
    rename(cx, &h, "f", "G");
    assert!(h.root.join("G/Q.yml").exists());
    select_and_delete(cx, &h, "G/Q.yml");
    yes(cx, &h);
    assert!(can_undo(cx, &h), "the folder's rename is still undoable");
    undo_quietly(cx, &h);
    assert!(h.root.join("f/folder.yml").exists() && !h.root.join("G").exists());
    assert!(!can_undo(cx, &h), "the request's rename is not");
}

// Puts a request file at `rel` and lets the sidebar see it.
fn add(cx: &mut TestAppContext, h: &SidebarHarness, rel: &str) {
    fs::write(h.root.join(rel), request("new", "http://x/new")).unwrap();
    h.ws.update(cx, |w, cx| w.send(&h.root, Command::ReloadAll, cx));
    cx.run_until_parked();
    frame(cx, h.win);
}

#[gpui_kit::test]
fn a_new_item_at_the_old_name_leaves_the_rename_undoable(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["a.yml"]);
    let text = fs::read_to_string(h.root.join("a.yml")).unwrap();
    let url = "http://x/a";
    assert!(text.contains(url));
    rename(cx, &h, "a.yml", "Z");
    add(cx, &h, "a.yml");
    select_and_delete(cx, &h, "a.yml");
    yes(cx, &h);
    assert!(!h.root.join("a.yml").exists());
    assert!(can_undo(cx, &h));
    undo_quietly(cx, &h);
    assert!(!h.root.join("Z.yml").exists());
    let back = fs::read_to_string(h.root.join("a.yml")).unwrap();
    assert!(
        back.contains(url),
        "the renamed request is back, not the new one"
    );
}

#[gpui_kit::test]
fn a_new_item_at_a_trashed_items_path_leaves_the_restore(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, &[]);
    let text = fs::read_to_string(h.root.join("a.yml")).unwrap();
    assert!(text.contains("http://x/a"));
    select_and_delete(cx, &h, "a.yml");
    assert_eq!(bin.len(), 1);
    add(cx, &h, "a.yml");
    bin.set_cannot_hold(&["a.yml"], NO_BIN);
    select_and_delete(cx, &h, "a.yml");
    yes(cx, &h);
    assert!(!h.root.join("a.yml").exists());
    assert!(can_undo(cx, &h));
    undo_quietly(cx, &h);
    let back = fs::read_to_string(h.root.join("a.yml")).unwrap();
    assert!(back.contains("http://x/a"), "the trashed request is back");
    assert_eq!(bin.len(), 0);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_failed_permanent_delete_keeps_the_undo(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &["Z.yml"]);
    rename(cx, &h, "a.yml", "Z");
    select_and_delete(cx, &h, "Z.yml");
    let locked = ModeGuard::set(&h.root, 0o555);
    if fs::write(h.root.join("probe"), "").is_ok() {
        eprintln!("skipped: permissions are not enforced for this user");
        return;
    }
    yes(cx, &h);
    locked.restore();
    assert!(h.root.join("Z.yml").exists());
    assert!(logged(cx, "Could not delete: Z.yml"));
    assert!(can_undo(cx, &h));
    focus_tree(cx, &h);
    ctrl_z(cx, &h);
    assert!(h.root.join("a.yml").exists() && !h.root.join("Z.yml").exists());
}

// Sends a permanent delete of `rel` in `root` as the answered question does, without waiting.
fn send_for_good(cx: &mut App, h: &SidebarHarness, root: &Path, rel: &str, folder: bool) {
    let item = ip(rel);
    let op = TreeOp::DeleteForGood {
        item: item.clone(),
        folder,
    };
    let (id, generation) = h.ws.update(cx, |w, cx| {
        let id = w.send(root, Command::Tree(op), cx).expect("sent");
        w.track_batch(root, &[id]);
        (id, w.generation(root).expect("open"))
    });
    let sent = vec![(id, item)];
    let batch = Batch::new(Verb::Delete, root.to_path_buf(), generation, sent).for_good();
    h.view.update(cx, |s, _| s.push_batch(batch));
}

// Cuts `rel`, then pastes it into `to` and permanently deletes `gone` before either is answered.
fn move_then_delete_at_once(cx: &mut TestAppContext, rel: &str, to: ItemPath, gone: &str) {
    let (h, _bin) = shell(cx, &[]);
    expand_f(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        w.click(row(rel), cx);
        h.view.update(cx, |s, cx| s.cut_selection(w, cx));
        h.view
            .update(cx, |s, cx| s.paste(&h.root, to.clone(), w, cx));
        send_for_good(cx, &h, &h.root, gone, gone == "f");
    })
    .unwrap();
    frame(cx, h.win);
    assert!(!h.root.join(rel).exists());
    assert!(!can_undo(cx, &h), "the move cannot be taken back");
    undo_quietly(cx, &h);
}

#[gpui_kit::test]
fn a_move_answered_with_the_delete_of_its_old_folder_is_not_undoable(cx: &mut TestAppContext) {
    move_then_delete_at_once(cx, "f/x.yml", ItemPath::root(), "f");
}

// The delete names the item by its old path and the collection follows the move.
#[gpui_kit::test]
fn a_move_answered_with_the_delete_of_its_item_is_not_undoable(cx: &mut TestAppContext) {
    move_then_delete_at_once(cx, "a.yml", ip("f"), "a.yml");
}

#[gpui_kit::test]
fn a_trash_answered_with_the_delete_of_its_folder_is_not_undoable(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, &[]);
    expand_f(cx, &h);
    cx.update_window(h.win, |_, w, cx| w.click(row("f/x.yml"), cx))
        .unwrap();
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        w.press("delete", cx);
        send_for_good(cx, &h, &h.root, "f", true);
    })
    .unwrap();
    frame(cx, h.win);
    assert!(!h.root.join("f").exists());
    assert_eq!(bin.len(), 1);
    assert!(!can_undo(cx, &h));
    undo_quietly(cx, &h);
}

// The trash finds the item where the move put it, inside the folder that then goes for good.
#[gpui_kit::test]
fn a_trash_of_a_moved_item_goes_with_the_folder_it_was_moved_to(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, &["f"]);
    cx.update_window(h.win, |_, w, cx| {
        w.click(row("a.yml"), cx);
        h.view.update(cx, |s, cx| s.cut_selection(w, cx));
        h.view.update(cx, |s, cx| s.paste(&h.root, ip("f"), w, cx));
    })
    .unwrap();
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| w.press("delete", cx))
        .unwrap();
    frame(cx, h.win);
    assert_eq!(bin.len(), 1);
    assert!(can_undo(cx, &h));
    select_and_delete(cx, &h, "f");
    yes(cx, &h);
    assert!(!h.root.join("f").exists());
    assert!(!can_undo(cx, &h), "its folder is gone");
}

#[gpui_kit::test]
fn ctrl_z_while_a_permanent_delete_lands_does_nothing(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, &[]);
    select_and_delete(cx, &h, "a.yml");
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        send_for_good(cx, &h, &h.root, "b.yml", false);
        w.press(&secondary("z"), cx);
    })
    .unwrap();
    frame(cx, h.win);
    assert!(!h.root.join("a.yml").exists() && !h.root.join("b.yml").exists());
    assert_eq!(bin.len(), 1);
    undo_quietly(cx, &h);
    assert!(h.root.join("a.yml").exists(), "the next press undoes it");
}

// Opens a second collection, listed below the first, with `faults` in its actor.
fn open_second(
    cx: &mut TestAppContext,
    h: &SidebarHarness,
    faults: Faults,
) -> (tempfile::TempDir, PathBuf) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("o.yml", &request("O", "http://x/o")),
        ("p.yml", &request("P", "http://x/p")),
        ("q/folder.yml", &folder("Q")),
    ]);
    let root = dir.path().to_path_buf();
    h.ws.update(cx, |w, cx| {
        w.set_open_faults(faults);
        w.open(root.clone(), cx);
    });
    cx.run_until_parked();
    frame(cx, h.win);
    (dir, root)
}

fn second_row(rel: &str) -> gpui_kit::SharedString {
    node_id(1, &ip(rel))
}

// Whether the second collection's next snapshot panics. Each test has its own thread, and the
// test executor runs the actor on it.
thread_local!(static PANIC: AtomicBool = const { AtomicBool::new(false) });

// Trashes a request in each collection, then stops the second one's actor while `pending` is
// in flight there. Ctrl+Z must pass over all of it and undo the first collection's delete.
fn stopped_with(
    cx: &mut TestAppContext,
    pending: impl Fn(&mut Window, &mut App, &SidebarHarness, &Path),
) {
    let (h, bin) = shell(cx, &[]);
    let faults = Faults {
        publish: Some(|_| {
            assert!(
                !PANIC.with(|p| p.load(Ordering::SeqCst)),
                "publish exploded"
            )
        }),
        trash: Some(bin.clone()),
        ..Faults::default()
    };
    let (_dir, second) = open_second(cx, &h, faults);
    select_and_delete(cx, &h, "a.yml");
    cx.update_window(h.win, |_, w, cx| w.click(second_row("p.yml"), cx))
        .unwrap();
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    assert_eq!(bin.len(), 2);
    PANIC.with(|p| p.store(true, Ordering::SeqCst));
    cx.update_window(h.win, |_, w, cx| pending(w, cx, &h, &second))
        .unwrap();
    frame(cx, h.win);
    assert!(logged(cx, "The collection stopped"));
    assert!(h.view.read_with(cx, |s, _| s.batch_roots()).is_empty());
    assert!(can_undo(cx, &h));
    focus_tree(cx, &h);
    ctrl_z(cx, &h);
    assert!(
        h.root.join("a.yml").exists(),
        "the step elsewhere is undone"
    );
    assert!(!second.join("p.yml").exists());
    assert!(
        !can_undo(cx, &h),
        "nothing of the stopped collection is offered"
    );
    // The dead tree still shows its rows, and what is sent there now is never answered.
    select_and_delete(cx, &h, "b.yml");
    cx.update_window(h.win, |_, w, cx| pending(w, cx, &h, &second))
        .unwrap();
    frame(cx, h.win);
    focus_tree(cx, &h);
    ctrl_z(cx, &h);
    assert!(h.root.join("b.yml").exists(), "still not held");
    cx.update_window(h.win, |_, w, cx| w.click(second_row("q"), cx))
        .unwrap();
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    assert!(!can_undo(cx, &h), "a delete there never lands");
}

#[gpui_kit::test]
fn a_stopped_collections_permanent_delete_does_not_hold_ctrl_z(cx: &mut TestAppContext) {
    stopped_with(cx, |_, cx, h, second| {
        send_for_good(cx, h, second, "o.yml", false)
    });
}

#[gpui_kit::test]
fn a_yes_for_a_stopped_collection_says_what_was_not_deleted(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, &[]);
    let faults = Faults {
        publish: Some(|_| {
            assert!(
                !PANIC.with(|p| p.load(Ordering::SeqCst)),
                "publish exploded"
            )
        }),
        trash: Some(Arc::new(FakeTrash::cannot_hold(&["o.yml"], NO_BIN))),
        ..Faults::default()
    };
    let (_dir, second) = open_second(cx, &h, faults);
    cx.update_window(h.win, |_, w, cx| w.click(second_row("o.yml"), cx))
        .unwrap();
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    assert_eq!(prompt(cx).0, "Delete \"o.yml\" for good?");
    PANIC.with(|p| p.store(true, Ordering::SeqCst));
    h.ws.update(cx, |w, cx| w.send(&second, Command::ReloadAll, cx));
    cx.run_until_parked();
    yes(cx, &h);
    assert!(second.join("o.yml").exists());
    let text = "Could not delete: o.yml (the collection stopped after an internal error)";
    assert!(logged(cx, text));
    assert!(h.view.read_with(cx, |s, _| s.batch_roots()).is_empty());
}

#[gpui_kit::test]
fn a_stopped_collections_move_does_not_hold_ctrl_z(cx: &mut TestAppContext) {
    stopped_with(cx, |w, cx, h, second| {
        w.click(second_row("o.yml"), cx);
        h.view.update(cx, |s, cx| s.cut_selection(w, cx));
        h.view.update(cx, |s, cx| s.paste(second, ip("q"), w, cx));
    });
}

// Closes the second collection with a permanent delete in flight, and may open it again.
fn closed_with_a_delete_in_flight(cx: &mut TestAppContext, reopen: bool) {
    let (h, bin) = shell(cx, &[]);
    let faults = Faults {
        trash: Some(bin),
        ..Faults::default()
    };
    let (_dir, second) = open_second(cx, &h, faults);
    select_and_delete(cx, &h, "a.yml");
    cx.update_window(h.win, |_, _, cx| {
        send_for_good(cx, &h, &second, "o.yml", false);
        h.ws.update(cx, |w, cx| {
            w.close(&second, cx);
            if reopen {
                w.open(second.clone(), cx);
            }
        });
    })
    .unwrap();
    frame(cx, h.win);
    assert!(h.view.read_with(cx, |s, _| s.batch_roots()).is_empty());
    undo_quietly(cx, &h);
    assert!(h.root.join("a.yml").exists());
}

#[gpui_kit::test]
fn a_closed_collections_permanent_delete_does_not_hold_ctrl_z(cx: &mut TestAppContext) {
    closed_with_a_delete_in_flight(cx, false);
}

#[gpui_kit::test]
fn a_reopened_collections_old_permanent_delete_does_not_hold_ctrl_z(cx: &mut TestAppContext) {
    closed_with_a_delete_in_flight(cx, true);
}
