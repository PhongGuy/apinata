//! Closing asks about held back edits and secrets that are not stored, and never drops them on
//! Save all.

use crate::env_orphans::Listing;
use crate::sidebar_delete_for_good::{logged, prompt};
use crate::support;
use crate::unsaved_state::{NEW, a, apply, hold_back, replace_secret, typed_secret};

use std::fs;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use apinata_app::command::{Command, Edit, MOVE_SLOT, Target};
use apinata_app::env_editor::EnvEditor;
use apinata_app::shell::CloseCollection;
use apinata_app::tab_area::CloseTab;
use apinata_app::tabs::TabKind;
use apinata_core::{AuthSpec, Collection, ItemPath, SecretStore};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use support::*;
use tempfile::TempDir;

const HELD: &str = "Edits held back from a changed file stay open for you to apply or discard.";

// Whether the window goes, at once or by the app after the platform was refused.
fn close_window(cx: &mut TestAppContext, s: &Started) -> bool {
    let at_once = VisualTestContext::from_window(s.win, cx).simulate_close();
    cx.run_until_parked();
    at_once || windows(cx) == 0
}

fn windows(cx: &mut TestAppContext) -> usize {
    cx.update(|cx| cx.windows().len())
}

fn active(cx: &mut TestAppContext, s: &Started) -> Option<String> {
    s.ws.read_with(cx, |w, _| {
        Some(w.tabs().active()?.item()?.as_str().to_owned())
    })
}

fn detail(cx: &mut TestAppContext) -> String {
    assert!(confirm_open(cx), "a question comes first");
    prompt(cx).1
}

#[gpui_kit::test]
fn save_all_saves_the_rest_and_shows_the_tab_with_held_back_edits(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "b.yml");
    hold_back(cx, &s.ws, &s.root, "a.yml");
    apply(cx, &s.ws, &s.root, edit_url("b.yml", "http://x/saved"));
    assert!(!close_window(cx, &s));
    assert_eq!(
        detail(cx),
        format!("\"a\" and \"b\" have unsaved changes. {HELD}")
    );
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(windows(cx), 1);
    let b = fs::read_to_string(s.root.join("b.yml")).expect("reads");
    assert!(b.contains("http://x/saved"));
    assert_eq!(active(cx, &s).as_deref(), Some("a.yml"));
    assert!(present(cx, s.win, "banner-held"));
    let a = fs::read_to_string(s.root.join("a.yml")).expect("reads");
    assert!(a.contains("http://x/disk"), "the outside change stays");
}

#[gpui_kit::test]
fn dont_save_drops_held_back_edits_and_closes(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    hold_back(cx, &s.ws, &s.root, "a.yml");
    assert!(!close_window(cx, &s));
    assert_eq!(detail(cx), format!("\"a\" has unsaved changes. {HELD}"));
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
}

#[gpui_kit::test]
fn a_replaced_secret_is_asked_about_and_save_all_stores_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    replace_secret(cx, &s.ws, &s.root, &a());
    assert!(!close_window(cx, &s));
    assert_eq!(detail(cx), "\"a\" has unsaved changes.");
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
    let env = fs::read_to_string(col.path().join(".env")).expect("reads");
    assert!(env.contains(NEW));
}

#[gpui_kit::test]
fn closing_a_collection_with_held_back_edits_keeps_it_on_save_all(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    hold_back(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("url", cx))
        .expect("focuses");
    cx.dispatch_action(s.win, CloseCollection);
    cx.run_until_parked();
    assert_eq!(
        detail(cx),
        format!("\"a\" has unsaved changes in this collection. {HELD}")
    );
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(s.ws.read_with(cx, |w, _| w.collections().len()), 1);
    assert!(present(cx, s.win, "banner-held"));
}

// Closes the active tab, `a.yml` with an edit held back.
fn close_tab(cx: &mut TestAppContext) -> (TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    hold_back(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("url", cx))
        .expect("focuses");
    cx.dispatch_action(s.win, CloseTab);
    cx.run_until_parked();
    assert_eq!(detail(cx), format!("\"a\" has unsaved changes. {HELD}"));
    (col, s)
}

#[gpui_kit::test]
fn a_tab_closed_with_save_stays_while_edits_are_held_back(cx: &mut TestAppContext) {
    let (_col, s) = close_tab(cx);
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(tab_names(cx, &s.ws), ["a.yml"]);
    assert!(present(cx, s.win, "banner-held"));
}

#[gpui_kit::test]
fn a_tab_closed_without_saving_drops_its_held_back_edits(cx: &mut TestAppContext) {
    let (_col, s) = close_tab(cx);
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
    assert!(tab_names(cx, &s.ws).is_empty());
    assert!(ws_snap(cx, &s.ws, &s.root).stale.is_empty());
}

// Nothing can show these edits any more, so the question names the file, and the notice after
// Save all says which answer lets the window go.
#[gpui_kit::test]
fn edits_held_for_a_deleted_file_are_named_by_file(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    hold_back(cx, &s.ws, &s.root, "a.yml");
    fs::remove_file(s.root.join("a.yml")).expect("removes");
    apply(cx, &s.ws, &s.root, Command::ReloadAll);
    assert!(!close_window(cx, &s));
    let asked = "\"a.yml\" has unsaved changes.";
    assert_eq!(detail(cx), asked, "nothing stays open to answer");
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(windows(cx), 1);
    let told = cx
        .update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .expect("the window is open");
    assert!(told > 0, "says why it stayed open");
    let why = "Edits to \"a.yml\" can't be saved, because the file is gone or no longer loads. Bring \
               it back to keep them, or close again and choose Don't save.";
    assert!(logged(cx, why));
    assert!(!close_window(cx, &s));
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
}

#[gpui_kit::test]
fn a_kept_draft_with_a_typed_secret_is_asked_about(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let (draft, _key) = new_draft_at(cx, &s, ItemPath::root());
    let target = Target::Request(ip(&draft));
    apply(cx, &s.ws, &s.root, typed_secret(target, NEW));
    wait_save(cx);
    assert!(!close_window(cx, &s));
    let detail = detail(cx);
    assert!(detail.ends_with("has unsaved changes."), "{detail}");
    answer_confirm(cx, "confirm-cancel");
    assert_eq!(windows(cx), 1);
}

/// A kept draft whose moved token, or typed `.env` secret, nothing refers to any more.
fn left_in_draft(cx: &mut TestAppContext, dotenv: bool) -> (TempDir, Started) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    let s = started(cx, &col);
    let select = Command::SelectEnvironment(Some("dev".into()));
    apply(cx, &s.ws, &s.root, select);
    let (draft, _key) = new_draft_at(cx, &s, ItemPath::root());
    let target = Target::Request(ip(&draft));
    if dotenv {
        apply(cx, &s.ws, &s.root, typed_secret(target.clone(), NEW));
    } else {
        move_token(cx, &s, &target);
    }
    let edit = Edit::Auth(AuthSpec::None);
    let none = Command::Edit { target, edit };
    apply(cx, &s.ws, &s.root, none);
    wait_save(cx);
    let snap = ws_snap(cx, &s.ws, &s.root);
    assert!(snap.secrets_unsaved.is_empty(), "nothing refers to it");
    (col, s)
}

fn name_the_draft(cx: &mut TestAppContext, s: &Started) {
    frame(cx, s.win);
    assert!(present(cx, s.win, "save-draft-dialog"), "asks a name");
    cx.update_window(s.win, |_, w, cx| {
        w.input("Echo", cx);
        w.press("enter", cx);
    })
    .expect("saves");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_kept_draft_with_a_secret_nothing_refers_to_is_asked_about(cx: &mut TestAppContext) {
    for (dotenv, answer) in [
        (false, "confirm-save"),
        (true, "confirm-save"),
        (false, "confirm-discard"),
        (true, "confirm-discard"),
    ] {
        let (col, s) = left_in_draft(cx, dotenv);
        assert!(!close_window(cx, &s), "dotenv: {dotenv}");
        let detail = detail(cx);
        assert!(detail.ends_with("has unsaved changes."), "{detail}");
        answer_confirm(cx, answer);
        cx.run_until_parked();
        if answer == "confirm-save" {
            name_the_draft(cx, &s);
            assert!(col.path().join("Echo.yml").exists());
            assert_eq!(windows(cx), 1, "the notice has to be seen");
            let text = match dotenv {
                true => {
                    "The secret for APINATA_OAUTH2_CLIENT_SECRET was not stored, because nothing \
                     in \"Echo\" refers to it. The app holds it until you refer to it as \
                     {{process.env.APINATA_OAUTH2_CLIENT_SECRET}} and save. Discarding later \
                     changes there, or closing the collection, drops it."
                }
                false => {
                    "The secret untitled_request_token was not kept in the dev environment, \
                     because nothing in \"Echo\" refers to it. The app holds it until you refer \
                     to it as {{untitled_request_token}} and save. Discarding later changes \
                     there, or closing the collection, drops it."
                }
            };
            assert!(logged(cx, text), "says so; dotenv: {dotenv}");
            assert!(close_window(cx, &s), "asks once; dotenv: {dotenv}");
            // The platform takes a window whose close was allowed.
            cx.update_window(s.win, |_, w, _| w.remove_window())
                .expect("goes");
            cx.run_until_parked();
        }
        assert_eq!(windows(cx), 0, "dotenv: {dotenv}, {answer}");
    }
}

// The save stores the secret the draft refers to, and still has to tell of the other one.
#[gpui_kit::test]
fn save_all_tells_of_an_unused_secret_beside_one_it_stores(cx: &mut TestAppContext) {
    let (col, s) = left_in_draft(cx, false);
    let draft = Target::Request(ip(&active(cx, &s).expect("the draft")));
    apply(cx, &s.ws, &s.root, typed_secret(draft, NEW));
    assert!(!close_window(cx, &s));
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    name_the_draft(cx, &s);
    let env = fs::read_to_string(col.path().join(".env")).expect("reads");
    assert!(env.contains(NEW), "one is stored");
    assert_eq!(windows(cx), 1, "the notice has to be seen");
    assert!(close_window(cx, &s), "asks once");
}

#[gpui_kit::test]
fn a_draft_with_a_secret_nothing_refers_to_stops_a_close_and_a_switch(cx: &mut TestAppContext) {
    use apinata_app::snapshot::Waiting;
    for dotenv in [false, true] {
        let (_col, s) = left_in_draft(cx, dotenv);
        let why = s.ws.read_with(cx, |w, cx| w.waiting(&s.root, cx));
        assert_eq!(why.map(|(why, ..)| why), Some(Waiting::Secret));
        cx.dispatch_action(s.win, CloseCollection);
        cx.run_until_parked();
        assert!(confirm_open(cx), "dotenv: {dotenv}");
        answer_confirm(cx, "confirm-discard");
        cx.run_until_parked();
        assert!(s.ws.read_with(cx, |w, _| w.collections().is_empty()));
    }
}

fn stored(col: &TempDir, store: &Listing, name: &str) -> Option<String> {
    let c = Collection::open(col.path()).expect("opens");
    store.get(&c.secret_key("dev", name)).expect("reads")
}

// `a.yml` with its token moved to a secret of `dev`, not saved yet.
fn moved_secret(cx: &mut TestAppContext) -> (TempDir, Arc<Listing>, Started) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    let store = Arc::new(Listing::default());
    let s = started_with_store(cx, &col, store.clone());
    let select = Command::SelectEnvironment(Some("dev".into()));
    apply(cx, &s.ws, &s.root, select);
    move_token(cx, &s, &a());
    (col, store, s)
}

/// Types a token into `target` and moves it to a secret.
fn move_token(cx: &mut TestAppContext, s: &Started, target: &Target) {
    let bearer = |token: &str| AuthSpec::Bearer {
        token: token.into(),
    };
    let moved = Edit::MoveToSecret {
        slotted: Box::new(bearer(MOVE_SLOT)),
        pinned: None,
    };
    for edit in [Edit::Auth(bearer(NEW)), moved] {
        let target = target.clone();
        apply(cx, &s.ws, &s.root, Command::Edit { target, edit });
    }
}

// The keychain refuses the request's secret, so Save all has saved the file but not everything.
#[gpui_kit::test]
fn save_all_stays_open_when_the_keychain_refuses_a_request_secret(cx: &mut TestAppContext) {
    let (col, store, s) = moved_secret(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(windows(cx), 1);
    assert_eq!(active(cx, &s).as_deref(), Some("a.yml"));
    store.fail_set.store(false, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
    assert!(
        stored(&col, &store, "a_token").as_deref() == Some(NEW),
        "the token is stored"
    );
}

// One warning told of this secret when the file went, and nothing could store it now.
#[gpui_kit::test]
fn a_refused_secret_whose_file_is_gone_does_not_stop_a_close(cx: &mut TestAppContext) {
    let (_col, store, s) = moved_secret(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    apply(cx, &s.ws, &s.root, Command::Save(a()));
    assert!(
        ws_snap(cx, &s.ws, &s.root).secrets_unsaved.contains(&a()),
        "refused"
    );
    fs::remove_file(s.root.join("a.yml")).expect("removes");
    apply(cx, &s.ws, &s.root, Command::ReloadAll);
    assert!(close_window(cx, &s), "closes without a question");
}

// Sends an edit of `target` that is held back, since its file `rel` changed on disk first.
fn hold(cx: &mut TestAppContext, s: &Started, target: Target, rel: &str, edit: Edit) {
    let file = s.root.join(rel);
    let mut text = fs::read_to_string(&file).expect("reads");
    text.push_str("docs: outside\n");
    fs::write(&file, text).expect("writes");
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, Command::Reload(vec![file]), cx);
        let target = target.clone();
        w.send(&s.root, Command::Edit { target, edit }, cx);
    });
    cx.run_until_parked();
    let snap = ws_snap(cx, &s.ws, &s.root);
    assert!(snap.stale.contains_key(&target), "{rel} is held");
}

fn with_settings(cx: &mut TestAppContext) -> (TempDir, Started) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    let s = started(cx, &col);
    (col, s)
}

fn red() -> Edit {
    Edit::Color(Some("#ff0000".into()))
}

#[gpui_kit::test]
fn save_all_shows_the_settings_tab_with_held_back_edits(cx: &mut TestAppContext) {
    let docs = || Edit::Docs("mine".into());
    let folder = Target::Folder(ip("f"));
    let dev = Target::Environment("dev".into());
    for (target, rel, edit, kind) in [
        (folder, "f/folder.yml", docs(), TabKind::Folder(ip("f"))),
        (
            Target::Collection,
            "opencollection.yml",
            docs(),
            TabKind::Collection,
        ),
        (dev, "environments/dev.yml", red(), TabKind::Environments),
    ] {
        let (_col, s) = with_settings(cx);
        hold(cx, &s, target, rel, edit);
        assert!(!close_window(cx, &s));
        answer_confirm(cx, "confirm-save");
        cx.run_until_parked();
        let shown =
            s.ws.read_with(cx, |w, _| w.tabs().active().map(|e| e.kind.clone()));
        assert_eq!(shown, Some(kind));
        assert!(present(cx, s.win, "banner-held"), "{rel}");
        cx.update_window(s.win, |_, w, _| w.remove_window())
            .expect("closes");
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn a_folder_and_an_environment_that_are_gone_are_named_by_file(cx: &mut TestAppContext) {
    let (_col, s) = with_settings(cx);
    let docs = Edit::Docs("mine".into());
    hold(cx, &s, Target::Folder(ip("f")), "f/folder.yml", docs);
    let dev = Target::Environment("dev".into());
    hold(cx, &s, dev, "environments/dev.yml", red());
    fs::remove_dir_all(s.root.join("f")).expect("removes");
    fs::remove_file(s.root.join("environments/dev.yml")).expect("removes");
    apply(cx, &s.ws, &s.root, Command::ReloadAll);
    assert!(!close_window(cx, &s));
    assert_eq!(
        detail(cx),
        "\"dev.yml\" and \"f/folder.yml\" have unsaved changes."
    );
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    let told = "Edits to \"dev.yml\" and \"f/folder.yml\" can't be saved, because the files are \
                gone or no longer load. Bring them back to keep the edits, or close again and \
                choose Don't save.";
    assert!(logged(cx, told));
}

// The environments tab with edits of `dev` held back and `NEW` typed in a new secret row.
fn held_with_a_secret_row(cx: &mut TestAppContext) -> (TempDir, Arc<Listing>, Started) {
    const DEV: &str = "name: dev\nvariables:\n  - name: base\n    value: x\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", DEV)]);
    let store = Arc::new(Listing::default());
    let s = started_with_store(cx, &col, store.clone());
    s.ws.update(cx, |w, cx| {
        w.open_settings(&s.root, TabKind::Environments, cx)
    })
    .expect("opens");
    frame(cx, s.win);
    let dev = Target::Environment("dev".into());
    hold(cx, &s, dev, "environments/dev.yml", red());
    type_at_end(cx, s.win, None, ("env-name", 1usize), "api_key");
    cx.run_until_parked();
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.click(("env-secret", 1usize), cx);
    })
    .expect("ticks");
    cx.run_until_parked();
    type_at_end(cx, s.win, None, ("env-value", 1usize), NEW);
    cx.run_until_parked();
    (col, store, s)
}

fn close_and_save(cx: &mut TestAppContext, s: &Started) {
    cx.dispatch_action(s.win, CloseTab);
    cx.run_until_parked();
    assert!(detail(cx).ends_with(HELD));
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
}

// The value goes to the keychain at Save, and waiting for that answer must neither close the
// tab nor ask the same question again.
#[gpui_kit::test]
fn an_environments_tab_closed_with_save_stays_while_edits_are_held_back(cx: &mut TestAppContext) {
    let (col, store, s) = held_with_a_secret_row(cx);
    close_and_save(cx, &s);
    assert!(
        stored(&col, &store, "api_key").as_deref() == Some(NEW),
        "the value is stored"
    );
    assert!(!confirm_open(cx), "asks once");
    assert!(present(cx, s.win, "banner-held"), "the tab stays");
}

// A refused value stops one close without a question. The closes after it do ask, and Save may
// not take the held edits along either.
#[gpui_kit::test]
fn a_refused_value_does_not_close_the_tab_over_held_back_edits(cx: &mut TestAppContext) {
    let (_col, store, s) = held_with_a_secret_row(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    close_and_save(cx, &s);
    cx.dispatch_action(s.win, CloseTab);
    cx.run_until_parked();
    assert!(!confirm_open(cx), "stops for the value");
    for close in 1..=2 {
        close_and_save(cx, &s);
        assert!(!confirm_open(cx), "asks once; close {close}");
        assert!(present(cx, s.win, "banner-held"), "close {close}");
    }
}

// The environments tab on `dev`, whose secret `token` is shown, with an edit of `prod` that
// can't be saved, since its file changed on disk.
fn with_a_conflict_in_prod(cx: &mut TestAppContext) -> (TempDir, Arc<Listing>, Started) {
    const DEV: &str = "name: dev\nvariables:\n  - secret: true\n    name: token\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("environments/prod.yml", "name: prod\n"),
    ]);
    let store = Arc::new(Listing::default());
    let s = started_with_store(cx, &col, store.clone());
    s.ws.update(cx, |w, cx| {
        w.open_settings(&s.root, TabKind::Environments, cx)
    })
    .expect("opens");
    frame(cx, s.win);
    assert_eq!(chosen(cx, &s).as_deref(), Some("dev"));
    let target = Target::Environment("prod".into());
    let edit = red();
    apply(cx, &s.ws, &s.root, Command::Edit { target, edit });
    let outside = "name: prod\ndocs: outside\n";
    fs::write(s.root.join("environments/prod.yml"), outside).expect("writes");
    (col, store, s)
}

fn env_tab(cx: &mut TestAppContext, s: &Started) -> Entity<EnvEditor> {
    let id = (s.ws).read_with(cx, |w, _| w.tabs().active().expect("a tab").id);
    s.shell.read_with(cx, |v, cx| {
        let area = v.tab_area().read(cx);
        area.env_editor(id).cloned().expect("the environments tab")
    })
}

// The environment the tab in front shows.
fn chosen(cx: &mut TestAppContext, s: &Started) -> Option<String> {
    env_tab(cx, s).read_with(cx, |e, _| e.selected().map(str::to_owned))
}

#[gpui_kit::test]
fn save_all_shows_the_environment_that_is_still_unsaved(cx: &mut TestAppContext) {
    let (_col, _store, s) = with_a_conflict_in_prod(cx);
    assert!(!close_window(cx, &s));
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(windows(cx), 1);
    assert_eq!(chosen(cx, &s).as_deref(), Some("prod"));
    assert!(present(cx, s.win, "banner-changed"));
}

// Leaving `dev` would drop the text the keychain refused, which exists nowhere else.
#[gpui_kit::test]
fn save_all_leaves_a_refused_value_in_its_box(cx: &mut TestAppContext) {
    let (_col, store, s) = with_a_conflict_in_prod(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    type_at_end(cx, s.win, None, ("env-value", 0usize), NEW);
    cx.update_window(s.win, |_, w, cx| w.press("enter", cx))
        .expect("sends the value");
    cx.run_until_parked();
    assert!(!close_window(cx, &s));
    assert!(!confirm_open(cx), "stops for the value");
    assert!(!close_window(cx, &s));
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    assert_eq!(windows(cx), 1);
    assert_eq!(chosen(cx, &s).as_deref(), Some("dev"));
    let kept = env_tab(cx, &s).read_with(cx, |e, cx| {
        let table = e.table().read(cx);
        table.value_input(0).expect("a row").read(cx).value() == NEW
    });
    assert!(kept, "the typed value is still there");
    assert!(present(cx, s.win, "env-error"), "says why");
}
