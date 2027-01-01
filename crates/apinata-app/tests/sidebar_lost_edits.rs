//! A delete in the sidebar, or a redo of one, asks before unsaved edits go with it, whatever the
//! filter shows and wherever the edits are kept.

use crate::sidebar_delete_for_good::prompt;
use crate::sidebar_trash::{ctrl_z, press, select_and_delete, shell_with_bin};
use crate::support::fake_trash::FakeTrash;
use crate::support::*;

use apinata_app::command::{Command, Edit, MOVE_SLOT, Target};
use apinata_app::oauth2_editor::OAuth2Field;
use apinata_app::request_editor::Section;
use apinata_app::shell::Shell;
use apinata_app::sidebar::UndoDelete;
use apinata_app::snapshot::Waiting;
use apinata_core::{AuthSpec, OAuth2Flow, OAuth2Spec};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use std::fs;
use std::sync::Arc;

const LOST: &str = "Unsaved edits are lost, and Undo doesn't bring them back.";

fn shell(
    cx: &mut TestAppContext,
    files: Vec<(&'static str, String)>,
) -> (SidebarHarness, Arc<FakeTrash>) {
    let bin = Arc::new(FakeTrash::new());
    (shell_with_bin(cx, files, bin.clone()), bin)
}

fn edit(cx: &mut TestAppContext, h: &SidebarHarness, rel: &str) {
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, edit_url(rel, "http://x/edited"), cx)
    });
    cx.run_until_parked();
}

// Sends an edit of `rel` that the collection holds back, since the file changed on disk first.
fn hold_back(cx: &mut TestAppContext, h: &SidebarHarness, rel: &str) {
    let file = h.root.join(rel);
    fs::write(&file, request("disk", "http://x/disk")).unwrap();
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, Command::Reload(vec![file]), cx);
        w.send(&h.root, edit_url(rel, "http://x/edited"), cx);
    });
    cx.run_until_parked();
    let snap = ws_snap(cx, &h.ws, &h.root);
    assert!(snap.stale.contains_key(&Target::Request(ip(rel))), "held");
    assert!(
        snap.content.rows.iter().all(|r| !r.dirty),
        "no row shows it"
    );
}

// An unsaved request in `f`, never saved; returns its path.
fn draft_in_f(cx: &mut TestAppContext, h: &SidebarHarness) -> String {
    h.ws.update(cx, |w, cx| w.new_draft(&h.root, ip("f"), cx))
        .expect("a draft");
    cx.run_until_parked();
    h.ws.read_with(cx, |w, _| {
        let tab = w.tabs().active().expect("the draft tab");
        tab.item().expect("a request").as_str().to_owned()
    })
}

// Filters the tree down to the requests named X, which leaves `f` and `f/x.yml`.
fn filter_to_x(cx: &mut TestAppContext, h: &SidebarHarness) {
    let input = h.view.read_with(cx, |s, _| s.filter().clone());
    cx.update_window(h.win, |_, w, cx| {
        input.update(cx, |i, cx| i.focus(w, cx));
        w.input("X", cx);
    })
    .unwrap();
    frame(cx, h.win);
    let shows = |rel: &str| {
        h.view
            .read_with(cx, |s, _| s.row_expanded(&row(rel)))
            .is_some()
    };
    assert!(shows("f") && !shows("a.yml"), "the filter is on");
}

fn asked(cx: &mut TestAppContext) -> (String, String) {
    assert!(confirm_open(cx), "a question comes first");
    prompt(cx)
}

// Deletes `f`, expects the question to name the edits, and answers Cancel.
fn deleting_f_asks(cx: &mut TestAppContext, h: &SidebarHarness, bin: &FakeTrash) {
    select_and_delete(cx, h, "f");
    let (title, detail) = asked(cx);
    assert_eq!(title, "Delete \"F\"?");
    assert_eq!(
        detail,
        format!("Everything inside it is deleted too. {LOST}")
    );
    answer_confirm(cx, "confirm-cancel");
    assert!(h.root.join("f/x.yml").exists());
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn edits_of_a_request_the_filter_hides_are_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    edit(cx, &h, "f/z.yml");
    filter_to_x(cx, &h);
    deleting_f_asks(cx, &h, &bin);
}

#[gpui_kit::test]
fn edited_settings_of_a_folder_the_filter_hides_are_asked_about(cx: &mut TestAppContext) {
    let mut files = range_files();
    files.push(("f/g/folder.yml", folder("G")));
    let (h, bin) = shell(cx, files);
    let settings = Command::Edit {
        target: Target::Folder(ip("f/g")),
        edit: Edit::Docs("mine".into()),
    };
    h.ws.update(cx, |w, cx| w.send(&h.root, settings, cx));
    cx.run_until_parked();
    filter_to_x(cx, &h);
    deleting_f_asks(cx, &h, &bin);
}

#[gpui_kit::test]
fn a_never_saved_request_the_filter_hides_is_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    let draft = draft_in_f(cx, &h);
    edit(cx, &h, &draft);
    filter_to_x(cx, &h);
    deleting_f_asks(cx, &h, &bin);
}

#[gpui_kit::test]
fn held_back_edits_are_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    hold_back(cx, &h, "f/z.yml");
    deleting_f_asks(cx, &h, &bin);
}

#[gpui_kit::test]
fn text_still_in_a_box_is_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    let tab = open_tab(cx, &h.ws, &h.root, "f/z.yml");
    frame(cx, h.win);
    let ed = cx
        .update_window(h.win, |_, w, cx| {
            let root = w.root::<gpui_kit::base::Root>().flatten()?;
            let shell = root.read(cx).view().clone().downcast::<Shell>().ok()?;
            shell.read(cx).tab_area().read(cx).editor(tab).cloned()
        })
        .unwrap()
        .expect("an editor");
    crate::held_boxes::put_tag_in(cx, h.win, &ed);
    let z = Target::Request(ip("f/z.yml"));
    let why = ws_snap(cx, &h.ws, &h.root).waiting(&z);
    assert_eq!(why, Some(Waiting::Typing));
    deleting_f_asks(cx, &h, &bin);
}

// The edit and the key land in one update, so no snapshot shows the edit yet.
#[gpui_kit::test]
fn an_edit_sent_just_before_the_delete_is_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    focus_tree(cx, &h);
    cx.update_window(h.win, |_, w, cx| {
        h.ws.update(cx, |ws, cx| {
            ws.send(&h.root, edit_url("a.yml", "http://x/edited"), cx)
        });
        w.press("delete", cx);
    })
    .unwrap();
    assert_eq!(asked(cx), ("Delete \"A\"?".to_owned(), LOST.to_owned()));
    answer_confirm(cx, "confirm-cancel");
    assert_eq!(bin.len(), 0);
    assert_eq!(view_of(cx, &h.ws, &h.root, "a.yml").url, "http://x/edited");
}

#[gpui_kit::test]
fn held_back_edits_in_a_selection_are_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    hold_back(cx, &h, "a.yml");
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    secondary_click(cx, h.win, row("f"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    let (title, detail) = asked(cx);
    assert_eq!(title, "Delete 1 folder and 1 request?");
    assert_eq!(
        detail,
        format!("2 requests in this folder were not selected and will be deleted too. {LOST}")
    );
    answer_confirm(cx, "confirm-cancel");
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn without_a_trash_the_question_says_the_edits_go_for_good(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, range_files());
    hold_back(cx, &h, "f/z.yml");
    select_and_delete(cx, &h, "f");
    assert_eq!(
        asked(cx).1,
        "Everything inside it is deleted too. Unsaved edits are lost. This is permanent."
    );
    answer_confirm(cx, "confirm-cancel");
    assert!(h.root.join("f/z.yml").exists());
}

// Edits elsewhere and an untouched new request lose nothing, so the trash is enough.
#[gpui_kit::test]
fn a_clean_folder_under_a_filter_goes_without_a_question(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    edit(cx, &h, "a.yml");
    draft_in_f(cx, &h);
    filter_to_x(cx, &h);
    select_and_delete(cx, &h, "f");
    assert!(!confirm_open(cx));
    assert!(!h.root.join("f").exists());
    assert_eq!(bin.len(), 1);
}

fn type_secret(cx: &mut TestAppContext, h: &SidebarHarness, secret: &str) {
    let mut auth = OAuth2Spec::new(OAuth2Flow::ClientCredentials);
    auth.access_token_url = "http://id/token".into();
    auth.client_id = "svc".into();
    auth.client_secret = secret.into();
    let typed = Command::Edit {
        target: Target::Request(ip("f/z.yml")),
        edit: Edit::Auth(AuthSpec::OAuth2(auth)),
    };
    h.ws.update(cx, |w, cx| w.send(&h.root, typed, cx));
    cx.run_until_parked();
}

fn save_z(cx: &mut TestAppContext, h: &SidebarHarness, secret: &str) {
    let save = Command::Save(Target::Request(ip("f/z.yml")));
    h.ws.update(cx, |w, cx| w.send(&h.root, save, cx));
    cx.run_until_parked();
    let env = fs::read_to_string(h.root.join(".env")).unwrap();
    assert!(env.contains(secret), "the save wrote it");
}

// Replaces the saved client secret of `f/z.yml`. The reference to `.env` keeps its name, so the
// request reads as saved and only the collection holds the new value.
fn replace_secret(cx: &mut TestAppContext) -> (SidebarHarness, Arc<FakeTrash>) {
    let (h, bin) = shell(cx, range_files());
    type_secret(cx, &h, "old-secret");
    save_z(cx, &h, "old-secret");
    type_secret(cx, &h, "new-secret");
    let snap = ws_snap(cx, &h.ws, &h.root);
    let z = Target::Request(ip("f/z.yml"));
    assert!(snap.dotenv_held.contains_key(&z), "the new value is held");
    assert!(snap.content.rows.iter().all(|r| !r.dirty), "no row dirty");
    assert!(snap.content.requests.values().all(|v| !v.dirty));
    (h, bin)
}

#[gpui_kit::test]
fn a_replaced_secret_no_row_shows_is_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = replace_secret(cx);
    deleting_f_asks(cx, &h, &bin);
}

#[gpui_kit::test]
fn a_saved_secret_is_not_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = replace_secret(cx);
    save_z(cx, &h, "new-secret");
    select_and_delete(cx, &h, "f");
    assert!(!confirm_open(cx));
    assert_eq!(bin.len(), 1);
}

fn edit_auth(cx: &mut TestAppContext, h: &SidebarHarness, edit: Edit) {
    let target = Target::Request(ip("f/z.yml"));
    let command = Command::Edit { target, edit };
    h.ws.update(cx, |w, cx| w.send(&h.root, command, cx));
    cx.run_until_parked();
}

fn save(cx: &mut TestAppContext, h: &SidebarHarness, rel: &str) {
    let save = Command::Save(Target::Request(ip(rel)));
    h.ws.update(cx, |w, cx| w.send(&h.root, save, cx));
    cx.run_until_parked();
}

fn save_request(cx: &mut TestAppContext, h: &SidebarHarness) {
    save(cx, h, "f/z.yml");
    let snap = ws_snap(cx, &h.ws, &h.root);
    assert!(snap.content.rows.iter().all(|r| !r.dirty), "saved");
}

// The value stays held in case the auth is switched back, but the saved request has no use for it.
#[gpui_kit::test]
fn a_secret_the_saved_auth_does_not_use_is_not_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, range_files());
    type_secret(cx, &h, "typed-secret");
    edit_auth(cx, &h, Edit::Auth(AuthSpec::None));
    save_request(cx, &h);
    let held = ws_snap(cx, &h.ws, &h.root).dotenv_held.clone();
    assert!(held.contains_key(&Target::Request(ip("f/z.yml"))), "held");
    select_and_delete(cx, &h, "f");
    assert!(!confirm_open(cx));
    assert_eq!(bin.len(), 1);
}

fn bearer(token: &str) -> AuthSpec {
    AuthSpec::Bearer {
        token: token.into(),
    }
}

fn shell_with_environment(cx: &mut TestAppContext) -> (SidebarHarness, Arc<FakeTrash>) {
    let mut files = range_files();
    files.push(("environments/dev.yml", "name: dev\n".to_owned()));
    let (h, bin) = shell(cx, files);
    let select = Command::SelectEnvironment(Some("dev".into()));
    h.ws.update(cx, |w, cx| w.send(&h.root, select, cx));
    (h, bin)
}

fn type_and_move_token(cx: &mut TestAppContext, h: &SidebarHarness) {
    edit_auth(cx, h, Edit::Auth(bearer("typed-token")));
    let slotted = Box::new(bearer(MOVE_SLOT));
    let pinned = None;
    edit_auth(cx, h, Edit::MoveToSecret { slotted, pinned });
    let auth = view_of(cx, &h.ws, &h.root, "f/z.yml").auth.clone();
    assert_eq!(auth, bearer("{{z_token}}"));
}

// Moves a typed token to a secret of the environment. The saved token already refers to the name
// the move picks, so the request reads as saved.
fn move_token_to_environment(cx: &mut TestAppContext) -> (SidebarHarness, Arc<FakeTrash>) {
    let (h, bin) = shell_with_environment(cx);
    edit_auth(cx, &h, Edit::Auth(bearer("{{z_token}}")));
    save_request(cx, &h);
    type_and_move_token(cx, &h);
    let snap = ws_snap(cx, &h.ws, &h.root);
    assert!(snap.content.rows.iter().all(|r| !r.dirty), "no row dirty");
    (h, bin)
}

#[gpui_kit::test]
fn a_token_held_for_an_environment_is_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = move_token_to_environment(cx);
    deleting_f_asks(cx, &h, &bin);
}

#[gpui_kit::test]
fn a_token_saved_to_an_environment_is_not_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = move_token_to_environment(cx);
    save_request(cx, &h);
    let env = fs::read_to_string(h.root.join("environments/dev.yml")).unwrap();
    assert!(env.contains("z_token"), "the save kept it: {env}");
    select_and_delete(cx, &h, "f");
    assert!(!confirm_open(cx));
    assert_eq!(bin.len(), 1);
}

// With the old auth back, the request no longer refers to the token, so a save would drop it.
#[gpui_kit::test]
fn a_held_token_the_request_no_longer_uses_is_not_asked_about(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_environment(cx);
    type_and_move_token(cx, &h);
    let z = Target::Request(ip("f/z.yml"));
    let snap = ws_snap(cx, &h.ws, &h.root);
    assert!(snap.secrets_unsaved.contains(&z), "the token is held");
    edit_auth(cx, &h, Edit::Auth(AuthSpec::None));
    let snap = ws_snap(cx, &h.ws, &h.root);
    assert!(snap.content.rows.iter().all(|r| !r.dirty), "no row dirty");
    select_and_delete(cx, &h, "f");
    assert!(!confirm_open(cx));
    assert_eq!(bin.len(), 1);
}

// Deletes `rel` and takes it back, which leaves the delete to redo.
fn deleted_and_undone(cx: &mut TestAppContext, h: &SidebarHarness, rel: &str) {
    select_and_delete(cx, h, rel);
    assert!(!h.root.join(rel).exists());
    focus_tree(cx, h);
    ctrl_z(cx, h);
    assert!(h.root.join(rel).exists());
}

fn redo(cx: &mut TestAppContext, h: &SidebarHarness) {
    focus_tree(cx, h);
    press(cx, h, &secondary("shift-z"));
    frame(cx, h.win);
}

fn can_redo(cx: &mut TestAppContext, h: &SidebarHarness) -> bool {
    h.view.read_with(cx, |s, cx| s.can_redo_in_tree(cx))
}

#[gpui_kit::test]
fn redoing_a_delete_asks_before_edits_made_since_are_lost(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, multi_files());
    deleted_and_undone(cx, &h, "a.yml");
    edit(cx, &h, "a.yml");
    redo(cx, &h);
    assert_eq!(asked(cx), ("Delete \"A\"?".to_owned(), LOST.to_owned()));
    answer_confirm(cx, "confirm-cancel");
    frame(cx, h.win);
    assert!(h.root.join("a.yml").exists());
    assert_eq!(view_of(cx, &h.ws, &h.root, "a.yml").url, "http://x/edited");
    assert!(can_redo(cx, &h), "a Cancel keeps the step");
    redo(cx, &h);
    assert!(confirm_open(cx), "and it asks again");
    answer_confirm(cx, "confirm-delete");
    frame(cx, h.win);
    assert!(!h.root.join("a.yml").exists());
    assert_eq!(bin.len(), 1);
    assert!(!can_redo(cx, &h));
}

#[gpui_kit::test]
fn redoing_a_delete_of_several_asks_once(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, multi_files());
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    secondary_click(cx, h.win, row("c.yml"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    focus_tree(cx, &h);
    ctrl_z(cx, &h);
    assert_eq!(bin.len(), 0);
    hold_back(cx, &h, "c.yml");
    redo(cx, &h);
    assert_eq!(
        asked(cx),
        ("Delete 2 requests?".to_owned(), LOST.to_owned())
    );
    answer_confirm(cx, "confirm-delete");
    frame(cx, h.win);
    assert!(!h.root.join("a.yml").exists() && !h.root.join("c.yml").exists());
    assert_eq!(bin.len(), 2);
}

#[gpui_kit::test]
fn redoing_a_delete_that_loses_nothing_asks_nothing(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, multi_files());
    deleted_and_undone(cx, &h, "a.yml");
    edit(cx, &h, "b.yml");
    redo(cx, &h);
    assert!(!confirm_open(cx));
    assert!(!h.root.join("a.yml").exists());
    assert_eq!(bin.len(), 1);
}

// An older toast's Undo adds a newer step while the question is open, so the yes is about a
// step that is no longer next.
#[gpui_kit::test]
fn a_yes_after_another_undo_deletes_nothing(cx: &mut TestAppContext) {
    let (h, bin) = shell(cx, multi_files());
    select_and_delete(cx, &h, "c.yml");
    deleted_and_undone(cx, &h, "a.yml");
    edit(cx, &h, "a.yml");
    redo(cx, &h);
    assert!(confirm_open(cx), "a question comes first");
    cx.update_window(h.win, |_, w, cx| {
        h.view.update(cx, |s, cx| s.undo_delete(&UndoDelete, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    answer_confirm(cx, "confirm-delete");
    frame(cx, h.win);
    assert!(h.root.join("a.yml").exists() && h.root.join("c.yml").exists());
    assert_eq!(bin.len(), 0);
    assert!(can_redo(cx, &h));
}

fn yes_after_close(cx: &mut TestAppContext, reopen: bool) {
    let (h, bin) = shell(cx, multi_files());
    deleted_and_undone(cx, &h, "a.yml");
    edit(cx, &h, "a.yml");
    redo(cx, &h);
    assert!(confirm_open(cx), "a question comes first");
    h.ws.update(cx, |w, cx| w.close(&h.root, cx));
    cx.run_until_parked();
    if reopen {
        h.ws.update(cx, |w, cx| w.open(h.root.clone(), cx));
        cx.run_until_parked();
    }
    answer_confirm(cx, "confirm-delete");
    frame(cx, h.win);
    assert!(h.root.join("a.yml").exists());
    assert_eq!(bin.len(), 0);
    assert!(!can_redo(cx, &h), "the step closed with its collection");
}

#[gpui_kit::test]
fn a_yes_for_a_closed_collections_redo_deletes_nothing(cx: &mut TestAppContext) {
    yes_after_close(cx, false);
}

#[gpui_kit::test]
fn a_yes_for_a_reopened_collections_redo_deletes_nothing(cx: &mut TestAppContext) {
    yes_after_close(cx, true);
}

// Holds back an edit of each of `rels`, then removes their files, which leaves no row for them.
fn hold_back_and_remove(cx: &mut TestAppContext, h: &SidebarHarness, rels: &[&str]) {
    for rel in rels {
        hold_back(cx, h, rel);
        let file = h.root.join(rel);
        fs::remove_file(&file).unwrap();
        h.ws.update(cx, |w, cx| w.send(&h.root, Command::Reload(vec![file]), cx));
        cx.run_until_parked();
        let snap = ws_snap(cx, &h.ws, &h.root);
        assert!(snap.stale.contains_key(&Target::Request(ip(rel))), "held");
        assert!(
            snap.content.rows.iter().all(|r| r.path != ip(rel)),
            "no row"
        );
    }
}

#[gpui_kit::test]
fn redoing_a_delete_of_a_request_without_a_row_names_its_file(cx: &mut TestAppContext) {
    let (h, _bin) = shell(cx, multi_files());
    deleted_and_undone(cx, &h, "a.yml");
    hold_back_and_remove(cx, &h, &["a.yml"]);
    redo(cx, &h);
    assert_eq!(asked(cx), ("Delete \"a.yml\"?".to_owned(), LOST.to_owned()));
    answer_confirm(cx, "confirm-cancel");
    assert!(can_redo(cx, &h));
}

// Deletes `a.yml` and `c.yml` together and takes it back, removes the files of `gone`, then
// expects the redo to name both in tree order.
fn redo_of_two_names_files(cx: &mut TestAppContext, gone: &[&str]) {
    let (h, _bin) = shell(cx, multi_files());
    cx.update_window(h.win, |_, w, cx| w.click(row("a.yml"), cx))
        .unwrap();
    secondary_click(cx, h.win, row("c.yml"));
    focus_tree(cx, &h);
    press(cx, &h, "delete");
    frame(cx, h.win);
    focus_tree(cx, &h);
    ctrl_z(cx, &h);
    hold_back_and_remove(cx, &h, gone);
    redo(cx, &h);
    let (title, detail) = asked(cx);
    assert_eq!(title, "Delete 2 items?");
    assert_eq!(detail, format!("Items: \"a.yml\", \"c.yml\". {LOST}"));
    answer_confirm(cx, "confirm-cancel");
    assert!(can_redo(cx, &h));
}

#[gpui_kit::test]
fn redoing_a_delete_of_several_without_rows_names_their_files(cx: &mut TestAppContext) {
    redo_of_two_names_files(cx, &["a.yml", "c.yml"]);
}

#[gpui_kit::test]
fn redoing_a_delete_of_several_with_one_row_gone_counts_both(cx: &mut TestAppContext) {
    redo_of_two_names_files(cx, &["a.yml"]);
}

const DELETE_KEY: &str = "f9";

// `a.yml` open on its Auth section, with a key of the user's own on "Delete selected".
fn auth_open_with_a_delete_key(cx: &mut TestAppContext) -> (SidebarHarness, Arc<FakeTrash>) {
    let auth = "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: http://id/token\n    credentials:\n      clientId: svc\n";
    let a = format!("{}{auth}", request("A", "http://x/a"));
    let files = vec![("opencollection.yml", ROOT.to_owned()), ("a.yml", a)];
    let (h, bin) = shell(cx, files);
    let keys = overrides(&[("request.delete", &[DELETE_KEY])]);
    cx.update(|cx| apinata_app::keymap::apply(&keys, cx));
    open_tab(cx, &h.ws, &h.root, "a.yml");
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        w.activate_window();
        w.click(("section", Section::Auth as usize), cx);
    })
    .unwrap();
    frame(cx, h.win);
    (h, bin)
}

// The secret field sends its text only when focus leaves it, so no check could see it yet.
#[gpui_kit::test]
fn an_assigned_delete_key_does_nothing_while_typing(cx: &mut TestAppContext) {
    let (h, bin) = auth_open_with_a_delete_key(cx);
    let secret = OAuth2Field::ClientSecret.id();
    type_at_end(cx, h.win, Some("auth"), secret, "typed-secret");
    press(cx, &h, DELETE_KEY);
    frame(cx, h.win);
    assert!(h.root.join("a.yml").exists(), "the file stays");
    assert_eq!(bin.len(), 0);
    assert!(!confirm_open(cx));
    let a = Target::Request(ip("a.yml"));
    let held = |cx: &mut TestAppContext| {
        let snap = ws_snap(cx, &h.ws, &h.root);
        snap.secrets_unsaved.contains(&a)
    };
    assert!(!held(cx), "focus is still in the field");
    cx.update_window(h.win, |_, w, cx| {
        w.within("auth").click(OAuth2Field::ClientId.id(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(held(cx), "leaving the field sends the text typed in it");
    save(cx, &h, "a.yml");
    let env = fs::read_to_string(h.root.join(".env")).unwrap();
    assert!(env.contains("typed-secret"), "{env}");
}

#[gpui_kit::test]
fn an_assigned_delete_key_works_in_the_tree(cx: &mut TestAppContext) {
    let (h, bin) = auth_open_with_a_delete_key(cx);
    edit(cx, &h, "a.yml");
    focus_tree(cx, &h);
    press(cx, &h, DELETE_KEY);
    assert_eq!(asked(cx), ("Delete \"A\"?".to_owned(), LOST.to_owned()));
    answer_confirm(cx, "confirm-cancel");
    save(cx, &h, "a.yml");
    focus_tree(cx, &h);
    press(cx, &h, DELETE_KEY);
    assert!(!confirm_open(cx), "nothing is lost now");
    assert!(!h.root.join("a.yml").exists());
    assert_eq!(bin.len(), 1);
}
