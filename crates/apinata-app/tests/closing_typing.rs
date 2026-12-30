//! A secret still being typed in an environment row is stored before a close goes on.

use crate::env_orphans::{Listing, click_lock};
use crate::sidebar_delete_for_good::prompt;
use crate::support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use apinata_app::shell::CloseCollection;
use apinata_core::{Collection, SecretStore};
use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};
use support::*;
use tempfile::TempDir;

const TYPED: &str = "typed-s3cret";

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

// Whether `name` of `dev` holds what was typed; nothing else may ever be stored there.
fn is_stored(col: &TempDir, store: &Listing, name: &str) -> bool {
    let c = Collection::open(col.path()).expect("opens");
    let value = store.get(&c.secret_key("dev", name)).expect("reads");
    assert!(value.as_deref().is_none_or(|v| v == TYPED), "another value");
    value.is_some()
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
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, edit_url("a.yml", "http://x/9"), cx)
    });
    cx.run_until_parked();
    store.fail_set.store(true, Ordering::SeqCst);
    assert!(!close_window(cx, &s));
    assert!(confirm_open(cx));
    let asked = "\"a\" has unsaved changes. A secret typed in an environment is not stored yet.";
    assert_eq!(prompt(cx).1, asked);
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
}
