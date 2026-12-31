//! A secret still being typed in an environment row is stored before a close goes on.

use crate::env_orphans::{Listing, click_lock};
use crate::sidebar_delete_for_good::prompt;
use crate::support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use apinata_app::command::{Command, EnvOp};
use apinata_app::env_editor::EnvEditor;
use apinata_app::env_table::EnvTableEvent;
use apinata_app::shell::CloseCollection;
use apinata_core::{Collection, SecretStore};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use support::*;
use tempfile::TempDir;

const TYPED: &str = "typed-s3cret";
const MORE: &str = "-and-more";
const UNSTORED: &str = "A secret typed in an environment is not stored yet.";

// Whether the window goes, at once or by the app after the platform was refused.
fn close_window(cx: &mut TestAppContext, s: &Started) -> bool {
    let at_once = VisualTestContext::from_window(s.win, cx).simulate_close();
    cx.run_until_parked();
    at_once || windows(cx) == 0
}

fn windows(cx: &mut TestAppContext) -> usize {
    cx.update(|cx| cx.windows().len())
}

/// The app on its environments tab with a secret typed in `dev` and the box still focused.
fn typing(cx: &mut TestAppContext) -> (TempDir, Arc<Listing>, Started) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - secret: true\n    name: token\n",
        ),
    ]);
    let store = Arc::new(Listing::default());
    let s = started_with_store(cx, &col, store.clone());
    cx.update_window(s.win, |_, w, cx| {
        w.activate_window();
        click_environments(w, cx)
    })
    .expect("clicks");
    frame(cx, s.win);
    type_at_end(cx, s.win, None, ("env-value", 0usize), TYPED);
    (col, store, s)
}

fn stored(col: &TempDir, store: &Listing, name: &str) -> Option<String> {
    let c = Collection::open(col.path()).expect("opens");
    store.get(&c.secret_key("dev", name)).expect("reads")
}

// Whether `name` of `dev` holds what was typed; nothing else may ever be stored there.
fn is_stored(col: &TempDir, store: &Listing, name: &str) -> bool {
    let value = stored(col, store, name);
    assert!(value.as_deref().is_none_or(|v| v == TYPED), "another value");
    value.is_some()
}

// Whether the store got `TYPED` and then the text typed behind it.
fn all_is_stored(col: &TempDir, store: &Listing) -> bool {
    stored(col, store, "token").is_some_and(|v| v == format!("{TYPED}{MORE}"))
}

fn edit_request(cx: &mut TestAppContext, s: &Started) {
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, edit_url("a.yml", "http://x/9"), cx)
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_secret_still_being_typed_is_stored_before_the_window_goes(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    let closed = close_window(cx, &s);
    assert!(!confirm_open(cx), "nothing is left to ask about");
    assert!(is_stored(&col, &store, "token"), "the value is stored");
    assert!(closed);
}

#[gpui_kit::test]
fn a_secret_still_being_typed_is_stored_before_the_collection_goes(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    cx.dispatch_action(s.win, CloseCollection);
    cx.run_until_parked();
    assert!(is_stored(&col, &store, "token"), "the value is stored");
    assert!(s.ws.read_with(cx, |w, _| w.collections().is_empty()));
}

#[gpui_kit::test]
fn a_typed_secret_the_keychain_refuses_stops_one_close(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    assert!(!confirm_open(cx));
    assert_eq!(windows(cx), 1);
    assert!(present(cx, s.win, "env-error"), "says why");
    assert!(!is_stored(&col, &store, "token"), "nothing is stored");
    assert!(close_window(cx, &s), "the second goes through");
}

// A row the file does not have yet is an unsaved edit, so its value waits for the answer.
#[gpui_kit::test]
fn a_secret_typed_in_a_new_row_waits_for_the_question(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    type_at_end(cx, s.win, None, ("env-name", 1usize), "fresh");
    click_lock(cx, s.win, 1);
    type_at_end(cx, s.win, None, ("env-value", 1usize), TYPED);
    assert!(!close_window(cx, &s));
    assert!(confirm_open(cx));
    assert!(!is_stored(&col, &store, "fresh"), "nothing is stored");
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
    assert!(!is_stored(&col, &store, "fresh"), "nothing is stored");
}

// A keychain unlocked between two closes gets the value at the second.
#[gpui_kit::test]
fn a_refused_secret_is_sent_again_by_the_next_close(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    store.fail_set.store(false, Ordering::SeqCst);
    assert!(close_window(cx, &s));
    assert!(is_stored(&col, &store, "token"), "the value is stored");
}

// The question's "Don't save" drops the refused value too, so the question has to say so.
#[gpui_kit::test]
fn a_question_mentions_a_typed_secret_the_keychain_refuses(cx: &mut TestAppContext) {
    let (_col, store, s) = typing(cx);
    edit_request(cx, &s);
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    assert!(confirm_open(cx));
    let asked = format!("\"a\" has unsaved changes. {UNSTORED}");
    assert_eq!(prompt(cx).1, asked);
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
}

// One close stopped for the value already, but the next question's answers still drop it.
#[gpui_kit::test]
fn a_question_mentions_a_refused_secret_that_stopped_a_close_before(cx: &mut TestAppContext) {
    let (_col, store, s) = typing(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    assert!(!confirm_open(cx), "stops for the value");
    edit_request(cx, &s);
    assert!(!close_window(cx, &s));
    assert!(confirm_open(cx));
    let asked = format!("\"a\" has unsaved changes. {UNSTORED}");
    assert_eq!(prompt(cx).1, asked);
}

// The window takes keys while the close waits, so the store can answer for text that has grown.
#[gpui_kit::test]
fn typing_while_the_store_answers_a_close_is_stored_too(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    assert!(!VisualTestContext::from_window(s.win, cx).simulate_close());
    assert!(!is_stored(&col, &store, "token"), "no answer yet");
    type_at_end(cx, s.win, None, ("env-value", 0usize), MORE);
    cx.run_until_parked();
    assert!(all_is_stored(&col, &store), "the whole value is stored");
    assert_eq!(windows(cx), 0);
}

#[gpui_kit::test]
fn typing_while_save_all_waits_for_the_store_is_stored_too(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    edit_request(cx, &s);
    assert!(!close_window(cx, &s));
    // One step at a time, up to the moment the save is sent and not answered.
    let win = confirm_window(cx).expect("asks about a.yml");
    cx.update_window(win, |_, w, cx| w.click("confirm-save", cx))
        .expect("answers");
    let pending = |cx: &mut TestAppContext| {
        let unsaved = s.ws.read_with(cx, |w, cx| w.unsaved(Some(&s.root), cx));
        unsaved.iter().any(|u| u.pending > 0)
    };
    while !pending(cx) {
        assert!(cx.executor().tick(), "the save is sent");
    }
    cx.update_window(s.win, |_, w, cx| w.render_frame(cx))
        .expect("draws");
    type_at_end(cx, s.win, None, ("env-value", 0usize), MORE);
    cx.run_until_parked();
    assert!(all_is_stored(&col, &store), "the whole value is stored");
    assert_eq!(windows(cx), 0);
}

/// The editor of the environments tab in front.
fn editor(cx: &mut TestAppContext, s: &Started) -> Entity<EnvEditor> {
    let id = (s.ws).read_with(cx, |w, _| w.tabs().active().expect("a tab").id);
    let area = s.shell.read_with(cx, |v, _| v.tab_area().clone());
    area.read_with(cx, |a, _| a.env_editor(id).cloned())
        .expect("an environments tab")
}

// What the question of a close says once a request has an edit too.
fn asked(cx: &mut TestAppContext, s: &Started) -> String {
    edit_request(cx, s);
    assert!(!close_window(cx, s));
    assert!(confirm_open(cx));
    prompt(cx).1
}

#[gpui_kit::test]
fn a_question_is_silent_about_a_value_stored_under_a_new_name(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    assert!(!confirm_open(cx), "stops for the value");
    store.fail_set.store(false, Ordering::SeqCst);
    // The name of a saved secret is locked, so the rename arrives as a change of the table. The
    // renamed row starts without a value.
    let ed = editor(cx, &s);
    let table = ed.read_with(cx, |e, _| e.table().clone());
    table.update(cx, |t, cx| {
        let mut rows = t.rows(cx);
        rows[0].name = "token2".into();
        cx.emit(EnvTableEvent::Changed(rows));
    });
    cx.run_until_parked();
    frame(cx, s.win);
    type_at_end(cx, s.win, None, ("env-value", 0usize), TYPED);
    cx.update_window(s.win, |_, w, cx| {
        ed.update(cx, |e, cx| e.save_asking(w, cx))
    })
    .expect("saves");
    cx.run_until_parked();
    assert!(is_stored(&col, &store, "token2"), "the value is stored");
    assert_eq!(asked(cx, &s), "\"a\" has unsaved changes.");
}

// Once its box shows another environment, no answer can store or drop the value.
#[gpui_kit::test]
fn a_question_is_silent_about_a_refused_value_whose_text_is_gone(cx: &mut TestAppContext) {
    let (_col, store, s) = typing(cx);
    let name = "other".into();
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, Command::Env(EnvOp::Create { name }), cx)
    });
    cx.run_until_parked();
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    assert!(!confirm_open(cx), "stops for the value");
    let ed = editor(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        ed.update(cx, |e, cx| e.select("other", w, cx))
    })
    .expect("selects");
    cx.run_until_parked();
    assert_eq!(asked(cx, &s), "\"a\" has unsaved changes.");
}

// The keychain is never asked while a switch holds the collection, so it is not to blame.
#[gpui_kit::test]
fn a_close_during_a_branch_switch_does_not_blame_the_keychain(cx: &mut TestAppContext) {
    let (col, store, s) = typing(cx);
    s.ws.update(cx, |w, cx| w.begin_switch(&s.root, cx));
    assert!(!close_window(cx, &s));
    let text = editor(cx, &s).read_with(cx, |e, _| e.error());
    assert_eq!(
        text.as_deref(),
        Some("The value of token was not stored: the collection is read-only right now")
    );
    assert!(!is_stored(&col, &store, "token"), "nothing is stored");
}

#[gpui_kit::test]
fn a_value_refused_during_a_switch_is_sent_again_after_it(cx: &mut TestAppContext) {
    for save in [false, true] {
        let (col, store, s) = typing(cx);
        s.ws.update(cx, |w, cx| w.begin_switch(&s.root, cx));
        assert!(!close_window(cx, &s));
        s.ws.update(cx, |w, cx| w.end_switch(&s.root, cx));
        cx.run_until_parked();
        assert!(!is_stored(&col, &store, "token"), "nothing is stored yet");
        if save {
            cx.dispatch_action(s.win, apinata_app::keymap::SaveActive);
            cx.run_until_parked();
            assert!(is_stored(&col, &store, "token"), "Save stores it");
        }
        assert!(close_window(cx, &s), "saved first: {save}");
        assert!(is_stored(&col, &store, "token"), "the close stores it");
    }
}
