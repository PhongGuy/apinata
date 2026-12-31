//! Text typed in a preview tab keeps that tab: opening another request never takes the text away.

use crate::git_support::Sandbox;
use crate::held_boxes::{Held, act, boxes, collection, file, holding, show_in, type_folder_tag};
use crate::support;
use crate::typing_read_only::{allow_edits, read_only};

use apinata_app::keymap::SaveActive;
use apinata_app::tabs::TabId;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use support::*;

/// One click on the request `path` in the sidebar; returns the tab it shows.
fn click_row(cx: &mut TestAppContext, s: &Started, path: &str) -> TabId {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(row(path), cx))
        .unwrap();
    frame(cx, s.win);
    s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id)
}

fn is_open(cx: &mut TestAppContext, s: &Started, tab: TabId) -> bool {
    s.ws.read_with(cx, |w, _| w.tabs().get(tab).is_some())
}

/// Types the text of `held` in a preview tab, then clicks another request once. False when the
/// first tab is gone; otherwise it is shown again.
fn type_and_leave(cx: &mut TestAppContext, s: &Started, held: &Held) -> bool {
    let tab = click_row(cx, s, held.file);
    assert!(s.ws.read_with(cx, |w, _| w.tabs().get(tab).unwrap().preview));
    show_in(cx, s, held, tab);
    replace_input(cx, s.win, None, held.id.clone(), held.typed);
    let other = match held.file {
        "a.yml" => "echo.yml",
        _ => "a.yml",
    };
    let shown = click_row(cx, s, other);
    assert_ne!(shown, tab);
    let open = is_open(cx, s, tab);
    if open {
        s.ws.update(cx, |w, cx| w.update_tabs(cx, |t| t.activate(tab)));
        frame(cx, s.win);
    }
    open
}

#[gpui_kit::test]
fn a_read_only_folder_keeps_the_preview_tab_with_its_text(cx: &mut TestAppContext) {
    let mut lost = Vec::new();
    for held in boxes() {
        let (sb, col) = (Sandbox::new(), collection());
        let (s, _) = read_only(cx, &sb, &col);
        if !type_and_leave(cx, &s, &held) {
            lost.push(held.id.to_string());
            continue;
        }
        assert!(holding(cx, &s), "{}: the text is lost", held.id);
        assert_eq!(drawn_text(cx, s.win, held.id.clone()), held.typed);
        allow_edits(cx, &s);
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
    assert!(lost.is_empty(), "tabs replaced: {lost:?}");
}

#[gpui_kit::test]
fn a_branch_switch_keeps_the_preview_tab_with_its_text(cx: &mut TestAppContext) {
    let mut lost = Vec::new();
    for held in boxes() {
        http_ready(cx);
        let col = collection();
        let s = started(cx, &col);
        s.ws.update(cx, |w, cx| w.begin_switch(&s.root, cx));
        let open = type_and_leave(cx, &s, &held);
        s.ws.update(cx, |w, cx| w.end_switch(&s.root, cx));
        cx.run_until_parked();
        if !open {
            lost.push(held.id.to_string());
            continue;
        }
        assert_eq!(drawn_text(cx, s.win, held.id.clone()), held.typed);
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
    assert!(lost.is_empty(), "tabs replaced: {lost:?}");
}

#[gpui_kit::test]
fn a_folder_that_takes_edits_keeps_the_preview_tab_too(cx: &mut TestAppContext) {
    let mut lost = Vec::new();
    for held in boxes() {
        http_ready(cx);
        let col = collection();
        let s = started(cx, &col);
        if !type_and_leave(cx, &s, &held) {
            lost.push(held.id.to_string());
            continue;
        }
        act(cx, &s, SaveActive);
        assert!(file(&s, &held).contains(held.written), "{}", held.id);
    }
    assert!(lost.is_empty(), "tabs replaced: {lost:?}");
}

#[gpui_kit::test]
fn a_box_with_nothing_new_leaves_the_tab_a_preview(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection();
    let s = started(cx, &col);
    let title = &boxes()[0];
    let tab = click_row(cx, &s, title.file);
    show_in(cx, &s, title, tab);
    replace_input(cx, s.win, None, title.id.clone(), "hello");
    click_row(cx, &s, "a.yml");
    assert!(!is_open(cx, &s, tab));
}

#[gpui_kit::test]
fn folder_settings_with_a_typed_tag_are_not_replaced(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    let (s, _) = read_only(cx, &sb, &col);
    type_folder_tag(cx, &s);
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    click_row(cx, &s, "a.yml");
    click_row(cx, &s, "echo.yml");
    assert!(is_open(cx, &s, tab));
    assert!(holding(cx, &s));
}
