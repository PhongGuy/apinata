//! The settings' unsaved mark and Save button while the Contract source is being typed.

use crate::contract_cache::{ON, PETS, SPEC, tree};
use crate::support;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::config_editor::{ConfigEditor, ConfigSection};
use apinata_app::tabs::TabKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use support::*;

const SAVED: &str = "openapi.json";

/// The real app with the collection's settings in the first tab, open on the Contract section
/// with the caret in the source box, which shows the saved `openapi.json`.
fn typing(cx: &mut TestAppContext) -> (tempfile::TempDir, Started, Entity<ConfigEditor>) {
    http_ready(cx);
    let col = tree("http://127.0.0.1:1", ON, SPEC, PETS);
    let s = started(cx, &col);
    let tab = (s.ws).update(cx, |w, cx| {
        w.open_settings(&s.root, TabKind::Collection, cx)
    });
    let tab = tab.expect("a settings tab");
    frame(cx, s.win);
    let area = s.shell.read_with(cx, |sh, _| sh.tab_area().clone());
    let ed = area
        .read_with(cx, |a, _| a.config_editor(tab).cloned())
        .expect("the editor");
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Contract, cx));
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.within("config-contract").click("contract-source", cx)
    })
    .unwrap();
    frame(cx, s.win);
    (col, s, ed)
}

fn keys(cx: &mut TestAppContext, s: &Started, keys: &str) {
    cx.simulate_keystrokes(s.win, keys);
    cx.run_until_parked();
}

/// Selects all and types `text`, a key at a time, returning whether Save showed after each.
fn retype(cx: &mut TestAppContext, s: &Started, text: &str) -> Vec<bool> {
    keys(cx, s, &key("a"));
    text.chars()
        .map(|c| {
            keys(cx, s, &c.to_string());
            saves(cx, s)
        })
        .collect()
}

// Only what the app itself chose to redraw counts, so no frame is forced here.
fn saves(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.run_until_parked();
    cx.update_window(s.win, |_, w, _| w.try_find("config-save-button").is_some())
        .unwrap()
}

#[gpui_kit::test]
fn save_shows_from_the_first_key_typed_over_the_saved_source(cx: &mut TestAppContext) {
    let (_col, s, _ed) = typing(cx);
    assert!(!saves(cx, &s), "nothing changed yet");
    assert_eq!(retype(cx, &s, "missing.json"), [true; 12]);
    // The saved value typed out again is no change, and only then.
    let mut back = retype(cx, &s, SAVED);
    assert_eq!(
        back.pop(),
        Some(false),
        "the saved value reads as unchanged"
    );
    assert_eq!(back, [true; 11]);
}

#[gpui_kit::test]
fn the_saved_source_retyped_over_a_committed_one_reads_as_unchanged(cx: &mut TestAppContext) {
    let (_col, s, _ed) = typing(cx);
    retype(cx, &s, "missing.json");
    keys(cx, &s, "enter");
    assert!(saves(cx, &s), "a committed change");
    assert_eq!(retype(cx, &s, SAVED).pop(), Some(false));
    // Another setting that is still changed keeps the settings changed.
    let edit = Edit::Docs("changed".into());
    let target = Target::Collection;
    (s.ws).update(cx, |w, cx| {
        w.send(&s.root, Command::Edit { target, edit }, cx)
    });
    assert!(saves(cx, &s));
}

#[gpui_kit::test]
fn the_save_button_writes_the_source_still_being_typed(cx: &mut TestAppContext) {
    let (_col, s, _ed) = typing(cx);
    retype(cx, &s, "missing.json");
    cx.update_window(s.win, |_, w, cx| w.click("config-save-button", cx))
        .unwrap();
    cx.run_until_parked();
    let written = apinata_core::Collection::open(&s.root).expect("opens");
    assert_eq!(
        written.file().contract().source.as_deref(),
        Some("missing.json")
    );
    assert!(!saves(cx, &s), "saved");
}

/// The source the collection holds, and the one its file does.
fn sources(cx: &mut TestAppContext, s: &Started) -> (Option<String>, Option<String>) {
    cx.run_until_parked();
    let held = view(cx, s).contract.clone().expect("a setting").source;
    let written = apinata_core::Collection::open(&s.root).expect("opens");
    (held, written.file().contract().source)
}

fn view(cx: &mut TestAppContext, s: &Started) -> std::sync::Arc<apinata_app::snapshot::ConfigView> {
    cx.run_until_parked();
    let snapshot = s.ws.read_with(cx, |w, cx| w.snapshot(&s.root, cx));
    snapshot.expect("open").content.collection.clone()
}

fn both(source: &str) -> (Option<String>, Option<String>) {
    (Some(source.into()), Some(source.into()))
}

#[gpui_kit::test]
fn typing_marks_the_settings_without_sending_the_source(cx: &mut TestAppContext) {
    let (_col, s, _ed) = typing(cx);
    retype(cx, &s, "missing.json");
    assert!(saves(cx, &s));
    assert_eq!(sources(cx, &s), both(SAVED));
    assert!(!view(cx, &s).dirty);
}

#[gpui_kit::test]
fn the_mark_stays_between_enter_and_its_echo(cx: &mut TestAppContext) {
    let (_col, s, ed) = typing(cx);
    retype(cx, &s, "missing.json");
    let marked = cx
        .update_window(s.win, |_, w, cx| {
            w.press("enter", cx);
            // The collection has not answered yet: nothing has run since the key.
            ed.read(cx).shows_changes(cx)
        })
        .unwrap();
    assert!(marked);
    assert!(saves(cx, &s));
}

#[gpui_kit::test]
fn closing_the_settings_asks_about_the_source_and_each_answer_holds(cx: &mut TestAppContext) {
    for (answer, after, open) in [
        ("confirm-cancel", both(SAVED), true),
        ("confirm-discard", both(SAVED), false),
        ("confirm-save", both("missing.json"), false),
    ] {
        let (_col, s, ed) = typing(cx);
        retype(cx, &s, "missing.json");
        cx.dispatch_action(s.win, apinata_app::tab_area::CloseTab);
        cx.run_until_parked();
        assert_eq!(sources(cx, &s), both(SAVED), "asking commits nothing");
        answer_confirm(cx, answer);
        frame(cx, s.win);
        assert_eq!(sources(cx, &s), after, "{answer}");
        let tabs = s.ws.read_with(cx, |w, _| w.tabs().entries().len());
        assert_eq!(tabs == 1, open, "{answer}");
        if open {
            // The text is still in the box, and a tab in front of it leaves its dot in the strip.
            assert!(ed.read_with(cx, |e, cx| e.holds_unsent(cx)));
            open_tab(cx, &s.ws, &s.root, "a.yml");
            frame(cx, s.win);
            assert!(present(cx, s.win, ("dirty", 0usize)));
        }
    }
}

#[gpui_kit::test]
fn closing_asks_while_the_saved_source_is_typed_over_a_committed_one(cx: &mut TestAppContext) {
    let (_col, s, _ed) = typing(cx);
    retype(cx, &s, "missing.json");
    keys(cx, &s, "enter");
    retype(cx, &s, SAVED);
    assert!(!saves(cx, &s));
    // The committed source is still an unsaved edit, which no close may leave behind unasked.
    cx.dispatch_action(s.win, apinata_app::tab_area::CloseTab);
    cx.run_until_parked();
    answer_confirm(cx, "confirm-discard");
    assert_eq!(sources(cx, &s), both(SAVED));
    assert!(!view(cx, &s).dirty);
}

#[gpui_kit::test]
fn save_all_writes_the_source_still_being_typed(cx: &mut TestAppContext) {
    let (_col, s, _ed) = typing(cx);
    retype(cx, &s, "missing.json");
    cx.dispatch_action(s.win, apinata_app::tab_area::SaveAll);
    assert_eq!(sources(cx, &s), both("missing.json"));
    assert!(!saves(cx, &s));
}

/// Both ways to discard: the tab's own command and the button beside Save.
fn ask_to_discard(cx: &mut TestAppContext, s: &Started, button: bool) {
    if button {
        cx.update_window(s.win, |_, w, cx| w.click("config-discard-button", cx))
            .unwrap();
    } else {
        cx.dispatch_action(s.win, apinata_app::keymap::DiscardChanges);
    }
    cx.run_until_parked();
}

#[gpui_kit::test]
fn discarding_a_source_only_typed_commits_nothing_whatever_the_answer(cx: &mut TestAppContext) {
    for button in [false, true] {
        let (_col, s, ed) = typing(cx);
        let section = ed.read_with(cx, |e, _| e.contract().cloned()).unwrap();
        let shown = |cx: &mut TestAppContext| section.read_with(cx, |c, cx| c.setting(cx).source);
        retype(cx, &s, "missing.json");
        ask_to_discard(cx, &s, button);
        frame(cx, s.win);
        assert_eq!(sources(cx, &s), both(SAVED), "asking commits nothing");
        answer_confirm(cx, "confirm-cancel");
        frame(cx, s.win);
        assert_eq!(sources(cx, &s), both(SAVED), "nor does Cancel");
        assert_eq!(shown(cx).as_deref(), Some("missing.json"));
        assert!(saves(cx, &s), "still there to save");
        ask_to_discard(cx, &s, button);
        answer_confirm(cx, "confirm-discard");
        frame(cx, s.win);
        assert_eq!(sources(cx, &s), both(SAVED));
        assert_eq!(shown(cx).as_deref(), Some(SAVED));
        assert!(!saves(cx, &s));
        // The prompt over, leaving the box commits again.
        cx.update_window(s.win, |_, w, cx| {
            w.within("config-contract").click("contract-source", cx)
        })
        .unwrap();
        retype(cx, &s, "missing.json");
        cx.update_window(s.win, |_, w, cx| w.blur(cx)).unwrap();
        frame(cx, s.win);
        assert_eq!(sources(cx, &s).0.as_deref(), Some("missing.json"));
    }
}

#[gpui_kit::test]
fn closing_the_window_asks_about_the_source_and_save_writes_it(cx: &mut TestAppContext) {
    let (_col, s, _ed) = typing(cx);
    retype(cx, &s, "missing.json");
    assert!(!VisualTestContext::from_window(s.win, cx).simulate_close());
    cx.run_until_parked();
    assert_eq!(sources(cx, &s), both(SAVED), "asking commits nothing");
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    let written = apinata_core::Collection::open(&s.root).expect("opens");
    let source = written.file().contract().source;
    assert_eq!(source.as_deref(), Some("missing.json"));
}
