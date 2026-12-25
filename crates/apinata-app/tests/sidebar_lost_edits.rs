//! A delete in the sidebar, or a redo of one, asks before unsaved edits go with it, whatever the
//! filter shows and wherever the edits are kept.

use crate::sidebar_delete_for_good::prompt;
use crate::sidebar_trash::{press, select_and_delete, shell_with_bin};
use crate::support::fake_trash::FakeTrash;
use crate::support::*;

use apinata_app::command::{Command, Edit, MOVE_SLOT, Target};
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

fn save_request(cx: &mut TestAppContext, h: &SidebarHarness) {
    let save = Command::Save(Target::Request(ip("f/z.yml")));
    h.ws.update(cx, |w, cx| w.send(&h.root, save, cx));
    cx.run_until_parked();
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

// Moves a typed token to a secret of the environment. The saved token already refers to the name
// the move picks, so the request reads as saved.
fn move_token_to_environment(cx: &mut TestAppContext) -> (SidebarHarness, Arc<FakeTrash>) {
    let bearer = |token: &str| AuthSpec::Bearer {
        token: token.into(),
    };
    let mut files = range_files();
    files.push(("environments/dev.yml", "name: dev\n".to_owned()));
    let (h, bin) = shell(cx, files);
    let select = Command::SelectEnvironment(Some("dev".into()));
    h.ws.update(cx, |w, cx| w.send(&h.root, select, cx));
    edit_auth(cx, &h, Edit::Auth(bearer("{{z_token}}")));
    save_request(cx, &h);
    edit_auth(cx, &h, Edit::Auth(bearer("typed-token")));
    let slotted = Box::new(bearer(MOVE_SLOT));
    let pinned = None;
    edit_auth(cx, &h, Edit::MoveToSecret { slotted, pinned });
    let auth = view_of(cx, &h.ws, &h.root, "f/z.yml").auth.clone();
    assert_eq!(auth, bearer("{{z_token}}"));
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
