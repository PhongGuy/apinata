//! When a link typed into the Contract setting is remembered for its host: only once a save
//! writes it. No name here is ever looked up: every fetch goes to a loopback stand-in.

use crate::contract_cache::{GOOD, SPEC, on_with};
use crate::contract_consent as consent;
use crate::contract_section::{
    WHOLE, asked_or_fetched, contract_editor, held, press_enter, press_fetch_again, status,
    typing_app,
};
use crate::support;

use apinata_app::command::{Command, Edit, Target};
use apinata_core::ScriptTrust;
use apinata_core::contract::ContractSetting;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use std::time::{Duration, Instant};
use support::*;
use wiremock::ResponseTemplate;

/// What the trust file keeps for `link`'s address once nothing more is under way.
pub fn kept_after_settling(cx: &mut TestAppContext, a: &consent::App, link: &str) -> Option<bool> {
    let until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < until {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    consent::kept_for(a, link)
}

pub fn type_link(cx: &mut TestAppContext, win: AnyWindowHandle, link: &str) {
    replace_input(cx, win, Some("config-contract"), "contract-source", link);
    press_enter(cx, win);
}

/// The settings' Save, by its key.
pub fn save(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.update_window(win, |_, w, cx| w.press(&key("s"), cx))
        .unwrap();
    cx.run_until_parked();
}

/// Changes the collection's docs, which has nothing to do with the link, and saves them.
pub fn save_other_change(cx: &mut TestAppContext, a: &consent::App) {
    let edit = Command::Edit {
        target: Target::Collection,
        edit: Edit::Docs("an unrelated change".into()),
    };
    for command in [edit, Command::Save(Target::Collection)] {
        a.s.ws.update(cx, |w, cx| w.send(&a.s.root, command, cx));
        cx.run_until_parked();
    }
    let text = std::fs::read_to_string(root_file(a)).unwrap();
    assert!(text.contains("an unrelated change"), "{text}");
}

/// Closes the collection and opens it again: the new session knows nothing typed.
pub fn reopen(cx: &mut TestAppContext, a: &consent::App) {
    a.s.ws.update(cx, |w, cx| w.close(&a.s.root, cx));
    cx.run_until_parked();
    a.s.ws.update(cx, |w, cx| w.open(a.s.root.clone(), cx));
    cx.run_until_parked();
}

fn root_file(a: &consent::App) -> std::path::PathBuf {
    a.s.root.join("opencollection.yml")
}

fn on_disk(a: &consent::App) -> ContractSetting {
    let written = apinata_core::Collection::open(&a.s.root).expect("opens");
    written.file().contract()
}

#[gpui_kit::test]
fn a_typed_link_fetched_then_discarded_leaves_its_host_unallowed(cx: &mut TestAppContext) {
    let (a, win, section) = typing_app(cx);
    replace_input(cx, win, Some("config-contract"), "contract-source", WHOLE);
    cx.run_until_parked();
    press_fetch_again(cx, win);
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert!(!consent::asked(cx, &a), "a typed link is not asked about");
    assert_eq!(consent::fetched(cx, &a).len(), 1);
    let revert = Command::Revert(Target::Collection);
    a.s.ws.update(cx, |w, cx| w.send(&a.s.root, revert, cx));
    cx.run_until_parked();
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None);
    // A link on that host that later comes with the file is asked about.
    consent::arrives(cx, &a, consent::LINK);
    consent::start_send(cx, &a);
    asked_or_fetched(cx, &a);
    assert!(consent::asked(cx, &a), "the pulled link is asked about");
    assert_eq!(
        consent::fetched(cx, &a).len(),
        1,
        "nothing more was fetched"
    );
    consent::answer(cx, &a, "contract-fetch-skip");
    finished(cx, &a.model);
}

#[gpui_kit::test]
fn a_typed_link_is_fetched_unasked_on_every_send_and_kept_for_none(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    for _ in 0..2 {
        consent::start_send(cx, &a);
        assert!(finished(cx, &a.model).contract.is_some());
        assert!(!consent::asked(cx, &a), "a typed link is not asked about");
    }
    assert_eq!(consent::fetched(cx, &a).len(), 1, "the description is kept");
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None);
    let typed = ContractSetting::new(true, Some(WHOLE.into()));
    assert_eq!(held(cx, &a.s.ws, &a.s.root), (typed, true), "still unsaved");
}

#[gpui_kit::test]
fn a_saved_typed_link_is_remembered_and_not_asked_about_after_reopening(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    save(cx, win);
    assert_eq!(on_disk(&a).source.as_deref(), Some(WHOLE));
    wait_real(cx, |_| consent::kept(&a) == Some(true));
    // A new session of the collection knows nothing typed, only what was kept.
    reopen(cx, &a);
    consent::start_send(cx, &a);
    assert!(finished(cx, &a.model).contract.is_some());
    assert!(!consent::asked(cx, &a), "a saved link is not asked about");
    assert_eq!(consent::fetched(cx, &a).len(), 1);
}

#[gpui_kit::test]
fn overwriting_the_file_with_a_typed_link_remembers_its_host(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    // Someone else changes the file meanwhile; the banner's Overwrite writes the draft over it.
    let theirs = format!("{ROOT}docs: theirs\n{}", on_with("openapi.json"));
    std::fs::write(root_file(&a), theirs).unwrap();
    let reload = Command::Reload(vec![root_file(&a)]);
    a.s.ws.update(cx, |w, cx| w.send(&a.s.root, reload, cx));
    cx.run_until_parked();
    let overwrite = Command::Overwrite(Target::Collection);
    a.s.ws.update(cx, |w, cx| w.send(&a.s.root, overwrite, cx));
    cx.run_until_parked();
    assert_eq!(on_disk(&a).source.as_deref(), Some(WHOLE));
    wait_real(cx, |_| consent::kept(&a) == Some(true));
}

#[gpui_kit::test]
fn a_save_that_meets_a_changed_file_remembers_nothing(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    // The file changed on disk and the collection has not seen it: the save is held.
    let theirs = format!("{ROOT}docs: theirs\n{}", on_with("openapi.json"));
    std::fs::write(root_file(&a), &theirs).unwrap();
    save(cx, win);
    assert_eq!(std::fs::read_to_string(root_file(&a)).unwrap(), theirs);
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_save_that_fails_remembers_nothing(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    let before = std::fs::read_to_string(root_file(&a)).unwrap();
    let file = ModeGuard::set(root_file(&a), 0o444);
    let dir = ModeGuard::set(&a.s.root, 0o555);
    if std::fs::write(a.s.root.join("probe"), "").is_ok() {
        // Permissions are not enforced for this user, so no write can be made to fail.
        return;
    }
    save(cx, win);
    assert_eq!(std::fs::read_to_string(root_file(&a)).unwrap(), before);
    let typed = ContractSetting::new(true, Some(WHOLE.into()));
    assert_eq!(held(cx, &a.s.ws, &a.s.root), (typed, true), "still unsaved");
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None);
    // The failed write used nothing up: the next one that succeeds remembers the link.
    drop((dir, file));
    save(cx, win);
    assert_eq!(on_disk(&a).source.as_deref(), Some(WHOLE));
    wait_real(cx, |_| consent::kept(&a) == Some(true));
}

#[gpui_kit::test]
fn a_saved_loopback_link_remembers_nothing(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    for link in [
        "http://localhost:9/openapi.json",
        "http://127.0.0.1:9/openapi.json",
    ] {
        type_link(cx, win, link);
        save(cx, win);
        assert_eq!(on_disk(&a).source.as_deref(), Some(link));
        assert_eq!(kept_after_settling(cx, &a, link), None, "{link}");
    }
}

#[gpui_kit::test]
fn saving_a_typed_link_replaces_a_kept_never(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    let (trust, root) = (a.trust.clone(), a.s.root.clone());
    let refused = consent::origin(consent::LINK);
    ScriptTrust::update(&trust, |t| {
        t.set_contract_fetch_origin(&root, &refused, Some(false))
    })
    .unwrap();
    assert_eq!(consent::kept(&a), Some(false));
    type_link(cx, win, WHOLE);
    save(cx, win);
    wait_real(cx, |_| consent::kept(&a) == Some(true));
}

#[gpui_kit::test]
fn saving_after_ticking_on_a_link_from_the_file_remembers_nothing(cx: &mut TestAppContext) {
    let off = format!(
        "extensions:\n  apinata:\n    contract:\n      enabled: false\n      source: \"{}\"\n",
        consent::LINK
    );
    let description = ResponseTemplate::new(200).set_body_string(SPEC);
    let a = consent::app_over(cx, GOOD, description, &off);
    let (win, _section) = contract_editor(cx, &a.s.ws, &a.s.root);
    cx.update_window(win, |_, w, cx| {
        w.within("config-contract").click("contract-enabled", cx)
    })
    .unwrap();
    cx.run_until_parked();
    let ticked = ContractSetting::new(true, Some(consent::LINK.into()));
    assert_eq!(held(cx, &a.s.ws, &a.s.root), (ticked.clone(), true));
    let save = Command::Save(Target::Collection);
    a.s.ws.update(cx, |w, cx| w.send(&a.s.root, save, cx));
    cx.run_until_parked();
    assert_eq!(on_disk(&a), ticked);
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None);
}

#[gpui_kit::test]
fn saving_another_file_while_a_typed_link_is_unsaved_remembers_nothing(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    let save = Command::Save(Target::Request(ip("a.yml")));
    a.s.ws.update(cx, |w, cx| w.send(&a.s.root, save, cx));
    cx.run_until_parked();
    let typed = ContractSetting::new(true, Some(WHOLE.into()));
    assert_eq!(held(cx, &a.s.ws, &a.s.root), (typed, true), "still unsaved");
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), None);
}

#[gpui_kit::test]
fn a_saved_typed_link_allows_its_address_and_nothing_else_on_the_host(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    save(cx, win);
    wait_real(cx, |_| consent::kept(&a) == Some(true));
    for other in [consent::OTHER_PORT, consent::HTTPS_LINK] {
        assert_eq!(consent::kept_for(&a, other), None, "{other}");
    }
    let text = std::fs::read_to_string(&a.trust).unwrap();
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let entries: Vec<&serde_json::Value> =
        file["collections"].as_object().unwrap().values().collect();
    assert_eq!(entries.len(), 1, "{text}");
    assert_eq!(
        entries[0]["contract_origins"],
        serde_json::json!(["http://specs.example.invalid"])
    );
}

#[gpui_kit::test]
fn a_saved_typed_link_tells_the_views_once_it_is_kept(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    let seen = consent::told(cx, &a);
    type_link(cx, win, WHOLE);
    assert!(!seen.borrow().contains(&Some(true)), "unsaved");
    save(cx, win);
    wait_real(cx, |_| seen.borrow().contains(&Some(true)));
}

#[gpui_kit::test]
fn a_later_save_leaves_a_never_chosen_after_the_typed_link_was_saved(cx: &mut TestAppContext) {
    let (a, win, _section) = typing_app(cx);
    type_link(cx, win, WHOLE);
    save(cx, win);
    wait_real(cx, |_| consent::kept(&a) == Some(true));
    let refused = consent::origin(consent::LINK);
    ScriptTrust::update(&a.trust, |t| {
        t.set_contract_fetch_origin(&a.s.root, &refused, Some(false))
    })
    .unwrap();
    save_other_change(cx, &a);
    assert_eq!(kept_after_settling(cx, &a, consent::LINK), Some(false));
}
