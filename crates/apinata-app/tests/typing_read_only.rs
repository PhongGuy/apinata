//! Text typed in a folder the team has read-only: nothing can be sent there, so the box keeps the
//! text until it can be saved, or Discard or closing drops it.

use crate::git_support::Sandbox;
use crate::held_boxes::{
    act, boxes, collection, file, holding, tabs, type_folder_tag, type_in, typed,
};
use crate::support;

use std::sync::Arc;
use std::time::Duration;

use apinata_app::keymap::SaveActive;
use apinata_app::tab_area::CloseTab;
use apinata_app::workspace::WorkspaceEvent;
use apinata_core::MemoryStore;
use apinata_core::team::Role;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use support::team::*;
use support::*;

/// The app over `col`, shared with a team that lets this person only read.
fn read_only(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    col: &tempfile::TempDir,
) -> (Started, Arc<MemoryStore>) {
    http_ready(cx);
    shared_origin(sb, col.path());
    let (s, store) = team_started(cx, sb, col, |_, _| {});
    start_team_as(cx, sb, &s, Role::Read, Duration::from_millis(50));
    (s, store)
}

/// The team lets this person edit from here on.
fn allow_edits(cx: &mut TestAppContext, s: &Started) {
    (s.ws).update(cx, |w, cx| w.set_team_role(&s.root, Role::Write, cx));
    wait_for(cx, "the folder to take edits", |cx| {
        (s.ws).read_with(cx, |w, _| !w.is_team_read_only(&s.root))
    });
}

#[gpui_kit::test]
fn a_box_keeps_its_text_and_saves_it_once_that_is_allowed(cx: &mut TestAppContext) {
    for held in boxes() {
        let (sb, col) = (Sandbox::new(), collection());
        let (s, _) = read_only(cx, &sb, &col);
        let before = file(&s, &held);
        type_in(cx, &s, &held);
        cx.simulate_keystrokes(s.win, "enter");
        frame(cx, s.win);
        act(cx, &s, SaveActive);
        assert!(holding(cx, &s), "{}: taken from its box", held.id);
        assert_eq!(drawn_text(cx, s.win, held.id.clone()), held.typed);
        assert_eq!(file(&s, &held), before, "{}", held.id);
        allow_edits(cx, &s);
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
}

#[gpui_kit::test]
fn closing_asks_and_can_drop_the_text(cx: &mut TestAppContext) {
    for held in boxes() {
        let (sb, col) = (Sandbox::new(), collection());
        let (s, _) = read_only(cx, &sb, &col);
        type_in(cx, &s, &held);
        act(cx, &s, CloseTab);
        answer_confirm(cx, "confirm-save");
        settle(cx);
        assert_eq!(tabs(cx, &s), 1, "{}: nothing was saved", held.id);
        assert!(holding(cx, &s), "{}: the text is lost", held.id);
        act(cx, &s, CloseTab);
        answer_confirm(cx, "confirm-discard");
        settle(cx);
        assert_eq!(tabs(cx, &s), 0, "{}", held.id);
    }
}

#[gpui_kit::test]
fn a_new_message_does_not_take_the_place_of_a_typed_title(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let title = &boxes()[0];
    type_in(cx, &s, title);
    cx.update_window(s.win, |_, w, cx| w.click("ws-message-add", cx))
        .unwrap();
    frame(cx, s.win);
    let shown = drawn_text(cx, s.win, title.id.clone());
    assert_eq!(shown, title.typed);
    assert!(holding(cx, &s));
}

#[gpui_kit::test]
fn a_folders_tag_stays_in_its_box(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    type_folder_tag(cx, &s);
    cx.simulate_keystrokes(s.win, "enter");
    act(cx, &s, SaveActive);
    assert!(holding(cx, &s));
    assert_eq!(drawn_text(cx, s.win, "tag-text"), "slow");
}

// A comma sends a tag as Enter does.
#[gpui_kit::test]
fn tags_typed_with_commas_stay_whole_and_are_all_saved_later(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let tag = &boxes()[4];
    type_in(cx, &s, tag);
    type_at_end(cx, s.win, None, "tag-text", ",");
    type_at_end(cx, s.win, None, "tag-text", "new");
    frame(cx, s.win);
    assert_eq!(drawn_text(cx, s.win, "tag-text"), "slow,new");
    allow_edits(cx, &s);
    act(cx, &s, SaveActive);
    let text = file(&s, tag);
    assert!(
        text.contains("- slow\n") && text.contains("- new\n"),
        "{text}"
    );
}

#[gpui_kit::test]
fn a_click_on_delete_does_not_drop_a_typed_call_title(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let title = &boxes()[3];
    type_in(cx, &s, title);
    cx.update_window(s.win, |_, w, cx| w.click("mcp-call-delete", cx))
        .unwrap();
    frame(cx, s.win);
    assert_eq!(drawn_text(cx, s.win, title.id.clone()), title.typed);
    assert!(holding(cx, &s));
}

#[gpui_kit::test]
fn a_branch_switch_leaves_the_text_in_its_box(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        let before = file(&s, &held);
        s.ws.update(cx, |w, cx| w.begin_switch(&s.root, cx));
        cx.simulate_keystrokes(s.win, "enter");
        frame(cx, s.win);
        act(cx, &s, SaveActive);
        assert!(holding(cx, &s), "{}: taken from its box", held.id);
        assert_eq!(drawn_text(cx, s.win, held.id.clone()), held.typed);
        assert_eq!(file(&s, &held), before, "{}", held.id);
        s.ws.update(cx, |w, cx| w.end_switch(&s.root, cx));
        cx.run_until_parked();
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
}

#[gpui_kit::test]
fn only_text_that_would_change_something_is_told_of(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    let tag = &boxes()[4];
    type_in(cx, &s, tag);
    let seen = events(cx, &s.ws);
    let told = || {
        (seen.borrow().iter())
            .filter(|e| matches!(e, WorkspaceEvent::TeamReadOnly { .. }))
            .count()
    };
    replace_input(cx, s.win, None, "tag-text", " ,");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert_eq!(told(), 0, "nothing typed would become a tag");
    assert_eq!(drawn_text(cx, s.win, "tag-text"), "");
    replace_input(cx, s.win, None, "tag-text", "slow");
    cx.simulate_keystrokes(s.win, "enter");
    act(cx, &s, SaveActive);
    assert_eq!(told(), 1, "a refused tag is told of once");
}
