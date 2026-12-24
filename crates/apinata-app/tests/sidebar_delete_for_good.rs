//! After the Recycle Bin says it can never hold an item, the sidebar asks once whether to delete
//! it for good. Only the red button deletes. The refusal comes from a fake trash.

use crate::sidebar_trash::{
    click_undo, delete_then_ctrl_z_at_once, has, press, select_and_delete, shell_with_bin,
};
use crate::support::fake_trash::FakeTrash;
use crate::support::*;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use std::fs;
use std::sync::Arc;

const NO_BIN: &str = "there is no Recycle Bin for this location";
const YES: &str = "confirm-delete-for-good";

fn shell(
    cx: &mut TestAppContext,
    refused: &'static [&'static str],
) -> (SidebarHarness, Arc<FakeTrash>) {
    let bin = Arc::new(FakeTrash::cannot_hold(refused, NO_BIN));
    (shell_with_bin(cx, multi_files(), bin.clone()), bin)
}

fn prompt(cx: &mut TestAppContext) -> (String, String) {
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

fn logged(cx: &mut TestAppContext, part: &str) -> bool {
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

// A filter hides the edited request, and the question still speaks of it.
#[gpui_kit::test]
fn unsaved_edits_a_filter_hides_in_a_refused_folder_are_named(cx: &mut TestAppContext) {
    let bin = Arc::new(FakeTrash::cannot_hold(&["f"], NO_BIN));
    let h = shell_with_bin(cx, range_files(), bin);
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, edit_url("f/z.yml", "http://x/edited"), cx)
    });
    cx.run_until_parked();
    let input = h.view.read_with(cx, |s, _| s.filter().clone());
    cx.update_window(h.win, |_, w, cx| {
        input.update(cx, |i, cx| i.focus(w, cx));
        w.input("X", cx);
    })
    .unwrap();
    frame(cx, h.win);
    let hidden = h.view.read_with(cx, |s, _| s.row_expanded(&row("f/z.yml")));
    assert_eq!(hidden, None, "the filter hides the edited request");
    select_and_delete(cx, &h, "f");
    let (_, detail) = prompt(cx);
    assert!(detail.contains("Unsaved edits are lost."), "{detail}");
    answer_confirm(cx, "confirm-cancel");
    assert!(h.root.join("f/z.yml").exists());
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
