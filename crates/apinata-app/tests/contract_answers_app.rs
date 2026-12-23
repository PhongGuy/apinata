//! The remembered answers in the open settings: they follow what the app keeps, and a
//! removed one is asked about again. No name here is looked up: fetches go to a stand-in.

use crate::contract_answers::{remove, rows};
use crate::contract_cache::{GOOD, SPEC};
use crate::contract_consent as consent;
use crate::contract_remember::{kept_after_settling, reopen, save, save_other_change, type_link};
use crate::contract_section::{
    WHOLE, asked_or_fetched, contract_editor, press_enter, press_fetch_again, status, typing_app,
};
use crate::support;

use apinata_app::command::Command;
use apinata_core::ScriptTrust;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

const ALLOWED: &str = "http://specs.example.invalid, Allowed";
const NEVER: &str = "specs.example.invalid, Never (whole host)";

fn keep(a: &consent::App, link: &str, allow: bool) {
    let origin = consent::origin(link);
    ScriptTrust::update(&a.trust, |t| {
        t.set_contract_fetch_origin(&a.s.root, &origin, Some(allow))
    })
    .unwrap();
}

fn described() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_string(SPEC)
}

#[gpui_kit::test]
fn open_settings_follow_the_dialogs_answers(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    let (win, section) = contract_editor(cx, &a.s.ws, &a.s.root);
    assert!(present(cx, win, "contract-answers-empty"));
    consent::start_send(cx, &a);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-never");
    finished(cx, &a.model);
    wait_real(cx, |cx| rows(cx, win) == [NEVER]);
    press_fetch_again(cx, win);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-allow");
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(rows(cx, win), [ALLOWED]);
}

#[gpui_kit::test]
fn a_removed_allowance_is_asked_about_at_the_next_fetch(cx: &mut TestAppContext) {
    let a = consent::app_serving(cx, GOOD, described());
    keep(&a, consent::LINK, true);
    consent::start_send(cx, &a);
    assert!(finished(cx, &a.model).contract.is_some());
    let (win, section) = contract_editor(cx, &a.s.ws, &a.s.root);
    remove(cx, win, 0);
    assert_eq!(consent::kept(&a), None);
    assert!(present(cx, win, "contract-answers-empty"));
    // The loaded description stays in use: a send is checked without a fetch or a question.
    consent::start_send(cx, &a);
    assert!(finished(cx, &a.model).contract.is_some());
    assert!(!consent::asked(cx, &a));
    press_fetch_again(cx, win);
    wait_real(cx, |cx| consent::asked(cx, &a));
    assert_eq!(consent::fetched(cx, &a).len(), 1, "not before the answer");
    consent::answer(cx, &a, "contract-fetch-skip");
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(status(cx, &section).as_deref(), Some(consent::REFUSED));
    assert_eq!(consent::fetched(cx, &a).len(), 1);
}

#[gpui_kit::test]
fn a_removed_never_is_asked_about_at_the_next_send(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    keep(&a, consent::LINK, false);
    consent::start_send(cx, &a);
    assert!(finished(cx, &a.model).contract.is_none());
    assert!(!consent::asked(cx, &a), "refused by the kept answer");
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    assert_eq!(rows(cx, win), [NEVER]);
    remove(cx, win, 0);
    assert!(!consent::asked(cx, &a), "Remove itself asks nothing");
    consent::start_send(cx, &a);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-skip");
    finished(cx, &a.model);
    assert!(served(cx, &a.specs).is_empty());
}

#[gpui_kit::test]
fn removing_another_hosts_answer_leaves_a_refusal_alone(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    keep(&a, "http://other.example/x", false);
    consent::start_send(cx, &a);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-skip");
    finished(cx, &a.model);
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    remove(cx, win, 0);
    assert_eq!(rows(cx, win), Vec::<String>::new());
    // The Not now holds for the session: no question comes back.
    consent::start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!consent::asked(cx, &a));
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_remove_that_cannot_be_saved_leaves_the_sessions_refusal(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    keep(&a, consent::LINK, false);
    consent::start_send(cx, &a);
    finished(cx, &a.model);
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    let dir = a.trust.parent().expect("a folder");
    let locked = ModeGuard::set(dir, 0o555);
    if std::fs::write(dir.join("probe"), "").is_ok() {
        // Permissions are not enforced for this user, so no write can be made to fail.
        return;
    }
    remove(cx, win, 0);
    assert_eq!(rows(cx, win), [NEVER]);
    drop(locked);
    // With the Never gone from the file behind the app's back, only the session refuses.
    ScriptTrust::update(&a.trust, |t| {
        t.set_contract_fetch_origin(&a.s.root, &consent::origin(consent::LINK), None)
    })
    .unwrap();
    consent::start_send(cx, &a);
    finished(cx, &a.model);
    assert!(!consent::asked(cx, &a), "the failed Remove cleared nothing");
}

#[gpui_kit::test]
fn removing_during_the_fetch_stays_removed(cx: &mut TestAppContext) {
    let slow = described().set_delay(Duration::from_millis(1500));
    let a = consent::app_serving(cx, GOOD, slow);
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    consent::start_send(cx, &a);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-allow");
    wait_real(cx, |cx| !consent::fetched(cx, &a).is_empty());
    assert_eq!(rows(cx, win), [ALLOWED]);
    remove(cx, win, 0);
    // The fetch already allowed finishes and is used; the answer does not come back.
    assert!(finished(cx, &a.model).contract.is_some());
    assert_eq!(consent::kept(&a), None);
    assert!(present(cx, win, "contract-answers-empty"));
    a.s.ws
        .update(cx, |w, cx| w.send(&a.s.root, Command::ContractRetry, cx));
    cx.run_until_parked();
    consent::start_send(cx, &a);
    wait_real(cx, |cx| consent::asked(cx, &a));
    consent::answer(cx, &a, "contract-fetch-skip");
    finished(cx, &a.model);
}

#[gpui_kit::test]
fn an_answer_given_after_a_removal_is_the_one_kept(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    keep(&a, consent::LINK, false);
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    press_fetch_again(cx, win);
    wait_real(cx, |cx| consent::asked(cx, &a));
    remove(cx, win, 0);
    assert_eq!(consent::kept(&a), None);
    assert!(consent::asked(cx, &a), "the open question stays");
    consent::answer(cx, &a, "contract-fetch-allow");
    wait_real(cx, |cx| rows(cx, win) == [ALLOWED]);
    assert_eq!(consent::kept(&a), Some(true));
}

#[gpui_kit::test]
fn two_open_settings_show_the_same_answers(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    keep(&a, consent::LINK, true);
    let (one, _first) = contract_editor(cx, &a.s.ws, &a.s.root);
    let (two, _second) = contract_editor(cx, &a.s.ws, &a.s.root);
    assert_eq!(rows(cx, two), [ALLOWED]);
    remove(cx, one, 0);
    assert_eq!(rows(cx, two), Vec::<String>::new());
    assert!(present(cx, two, "contract-answers-empty"));
}

#[gpui_kit::test]
fn keyboard_removal_keeps_its_place(cx: &mut TestAppContext) {
    let a = consent::app(cx);
    for link in [
        "http://a.example/x",
        "http://b.example/x",
        "http://c.example/x",
    ] {
        keep(&a, link, true);
    }
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    enter_on(cx, win, ("contract-answer-remove", 0usize));
    assert_eq!(
        rows(cx, win),
        ["http://b.example, Allowed", "http://c.example, Allowed"]
    );
    assert!(
        holds_focus(cx, win, ("contract-answer-remove", 0usize)),
        "the next row's Remove has the focus"
    );
    // Without the last row, Tab goes on from the list, not from the top of the window.
    enter_on(cx, win, ("contract-answer-remove", 1usize));
    assert_eq!(rows(cx, win), ["http://b.example, Allowed"]);
    cx.update_window(win, |_, w, cx| w.focus_next(cx)).unwrap();
    assert!(holds_focus(cx, win, ("contract-answer-remove", 0usize)));
}

#[gpui_kit::test]
fn a_link_typed_in_this_session_is_fetched_unasked_after_its_answer_is_removed(
    cx: &mut TestAppContext,
) {
    let (a, win, section) = typing_app(cx);
    replace_input(cx, win, Some("config-contract"), "contract-source", WHOLE);
    press_enter(cx, win);
    assert_eq!(rows(cx, win), Vec::<String>::new(), "unsaved");
    cx.update_window(win, |_, w, cx| w.press(&key("s"), cx))
        .unwrap();
    wait_real(cx, |cx| rows(cx, win) == [ALLOWED]);
    remove(cx, win, 0);
    // Typing the link is the permission, and the note and the guide say so.
    press_fetch_again(cx, win);
    wait_real(cx, |cx| {
        consent::asked(cx, &a) || status(cx, &section).is_some()
    });
    assert!(!consent::asked(cx, &a));
    assert_eq!(status(cx, &section).as_deref(), Some("Description loaded"));
    assert_eq!(consent::fetched(cx, &a).len(), 1);
    assert_eq!(consent::kept(&a), None, "the answer stays removed");
}

#[gpui_kit::test]
fn a_removed_answer_for_a_typed_link_stays_removed_on_later_saves(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    save(cx, win);
    wait_real(cx, |cx| rows(cx, win) == [ALLOWED]);
    remove(cx, win, 0);
    save_other_change(cx, &a);
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None);
    assert_eq!(rows(cx, win), Vec::<String>::new());
    reopen(cx, &a);
    consent::start_send(cx, &a);
    asked_or_fetched(cx, &a);
    assert!(consent::asked(cx, &a), "nothing was typed in this session");
    assert!(consent::fetched(cx, &a).is_empty());
    consent::answer(cx, &a, "contract-fetch-skip");
    finished(cx, &a.model);
}

#[gpui_kit::test]
fn typing_a_link_again_after_its_answer_is_removed_keeps_it_again(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    save(cx, win);
    wait_real(cx, |cx| rows(cx, win) == [ALLOWED]);
    remove(cx, win, 0);
    type_link(cx, win, "http://other.example.invalid/openapi.json");
    type_link(cx, win, WHOLE);
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None, "unsaved");
    save(cx, win);
    wait_real(cx, |cx| rows(cx, win) == [ALLOWED]);
    assert_eq!(consent::kept(&a), Some(true));
}
