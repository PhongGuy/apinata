//! Text typed in a preview tab keeps that tab: opening another request never takes the text away.

use crate::discard_drops_typing::{REQUEST_OAUTH2, leaks, type_keys};
use crate::git_support::Sandbox;
use crate::held_boxes::{Held, act, boxes, collection, file, holding, show_in, type_folder_tag};
use crate::support;
use crate::typing_read_only::{allow_edits, read_only};
use crate::typing_shown::SECRET;

use std::sync::Arc;

use apinata_app::command::Target;
use apinata_app::keymap::SaveActive;
use apinata_app::oauth2_editor::OAuth2Field;
use apinata_app::request_editor::Section;
use apinata_app::snapshot::Waiting;
use apinata_app::tabs::TabId;
use apinata_core::MemoryStore;
use gpui_kit::component::input::InputState;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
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

/// A request `a.yml` whose client secret is `secret`, and another one.
fn with_secret(secret: &str) -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &REQUEST_OAUTH2.replace("{{old}}", secret)),
        ("b.yml", &request("b", "http://127.0.0.1:9/b")),
    ])
}

/// Shows the client secret of `a.yml` in a preview tab: the tab and the box.
fn preview_secret(cx: &mut TestAppContext, s: &Started) -> (TabId, Entity<InputState>) {
    let tab = click_row(cx, s, "a.yml");
    assert!(s.ws.read_with(cx, |w, _| w.tabs().get(tab).unwrap().preview));
    let ed = editor_of(cx, s, tab);
    ed.update(cx, |e, cx| e.show(Section::Auth, cx));
    frame(cx, s.win);
    let input = ed.read_with(cx, |e, cx| {
        let oauth2 = e.auth().read(cx).oauth2().clone();
        oauth2.read(cx).input(OAuth2Field::ClientSecret).clone()
    });
    (tab, input)
}

fn waiting(cx: &mut TestAppContext, s: &Started) -> Option<Waiting> {
    ws_snap(cx, &s.ws, &s.root).waiting(&Target::Request(ip("a.yml")))
}

#[gpui_kit::test]
fn a_typed_secret_keeps_its_tab_and_is_stored_only_by_a_save(cx: &mut TestAppContext) {
    http_ready(cx);
    let (col, store) = (with_secret("{{old}}"), Arc::new(MemoryStore::new()));
    let s = started_with_store(cx, &col, store.clone());
    let (tab, input) = preview_secret(cx, &s);
    replace_input(cx, s.win, None, "oauth2-client-secret", "");
    type_keys(cx, &s, &input, SECRET);
    click_row(cx, &s, "b.yml");
    settle(cx);
    assert!(is_open(cx, &s, tab), "the tab is replaced");
    assert!(!holding(cx, &s), "not sent when left");
    assert_eq!(waiting(cx, &s), Some(Waiting::Edits));
    assert_eq!(leaks(col.path(), &store, SECRET), Vec::<String>::new());
    s.ws.update(cx, |w, cx| w.update_tabs(cx, |t| t.activate(tab)));
    frame(cx, s.win);
    act(cx, &s, SaveActive);
    settle(cx);
    assert_eq!(waiting(cx, &s), None);
    let stored = leaks(col.path(), &store, SECRET);
    assert!(!stored.is_empty(), "the save stored nothing");
    assert!(stored.iter().all(|at| !at.ends_with("a.yml")), "{stored:?}");
}

#[gpui_kit::test]
fn a_secret_typed_in_a_read_only_folder_stays_in_its_preview_tab(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_secret("{{old}}"));
    let (s, store) = read_only(cx, &sb, &col);
    let (tab, input) = preview_secret(cx, &s);
    type_keys(cx, &s, &input, SECRET);
    click_row(cx, &s, "b.yml");
    assert!(is_open(cx, &s, tab), "the tab is replaced");
    let kept = input.read_with(cx, |i, _| i.value().ends_with(SECRET));
    assert!(kept, "the secret left its box");
    assert_eq!(waiting(cx, &s), Some(Waiting::Typing));
    assert_eq!(leaks(col.path(), &store, SECRET), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_secret_box_with_nothing_new_leaves_the_tab_a_preview(cx: &mut TestAppContext) {
    for secret in ["", "{{old}}"] {
        http_ready(cx);
        let col = with_secret(secret);
        let s = started(cx, &col);
        let (tab, _) = preview_secret(cx, &s);
        replace_input(cx, s.win, None, "oauth2-client-secret", secret);
        click_row(cx, &s, "b.yml");
        assert!(!is_open(cx, &s, tab), "{secret:?} keeps the tab");
    }
}
