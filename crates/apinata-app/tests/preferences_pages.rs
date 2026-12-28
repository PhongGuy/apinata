//! Preferences shows one page at a time, and changing the page loses nothing.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::confirm::{ask, delete_ask};
use apinata_app::executor::proxy_password_key;
use apinata_app::preferences::PreferencesView;
use apinata_app::settings::{ProxyMode, Settings};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{App, AppContext as _, Entity, ScrollDelta, TestAppContext, Window, point, px};
use support::*;

/// Each page with an element that every platform and state draws on it.
const ROWS: [(&str, &str); 9] = [
    ("prefs-general", "pref-autosave"),
    ("prefs-appearance", "pref-theme"),
    ("prefs-editor", "pref-editor-font"),
    ("prefs-network", "pref-verify-tls"),
    ("prefs-scripts", "pref-run-scripts"),
    ("prefs-history", "pref-history-limit"),
    ("prefs-mcp", "pref-mcp-command"),
    ("prefs-keyboard", "prefs-keyboard-list"),
    ("prefs-updates", "pref-updates-unavailable"),
];

fn drawn(cx: &mut TestAppContext, s: &Started) -> Vec<&'static str> {
    PREFS_PAGES
        .into_iter()
        .filter(|id| present(cx, s.win, *id))
        .collect()
}

fn search(cx: &mut TestAppContext, s: &Started, text: &str) {
    replace_input(cx, s.win, None, "prefs-search", text);
    prefs_settle(cx, s);
}

// Sets the search from code, so no click moves the focus first, then runs `also` in the same step.
fn set_search(
    cx: &mut TestAppContext,
    s: &Started,
    view: &Entity<PreferencesView>,
    text: &str,
    also: impl FnOnce(&mut Window, &mut App),
) {
    let field = view.read_with(cx, |v, _| v.search().clone());
    cx.update_window(s.win, |_, w, cx| {
        field.update(cx, |i, cx| i.set_value(text.to_owned(), w, cx));
        also(w, cx)
    })
    .unwrap();
}

fn ask_on_top(w: &mut Window, cx: &mut App) {
    drop(ask(delete_ask("x", None), w, cx));
}

// The dialog on top answers Escape, and Preferences under it keeps its search.
fn top_dialog_has_the_keys(cx: &mut TestAppContext, s: &Started, view: &Entity<PreferencesView>) {
    prefs_settle(cx, s);
    assert!(present(cx, s.win, "confirm-cancel"));
    assert!(!holds_focus(cx, s.win, "prefs-search"));
    press_key(cx, s.win, "escape");
    prefs_settle(cx, s);
    assert!(!present(cx, s.win, "confirm-cancel"), "Escape closed it");
    let query = view.read_with(cx, |v, cx| v.search().read(cx).value().to_string());
    assert_eq!(query, "single preview");
}

fn type_over(cx: &mut TestAppContext, s: &Started, id: &'static str, text: &str) {
    prefs_reveal(cx, s, id);
    replace_input(cx, s.win, None, id, text);
    frame(cx, s.win);
}

fn settings(cx: &mut TestAppContext) -> Settings {
    cx.update(|cx| cx.global::<AppState>().settings.read(cx).get().clone())
}

#[gpui_kit::test]
fn each_page_shows_alone_and_has_a_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    assert_eq!(drawn(cx, &s), ["prefs-general"], "General opens first");
    for (page, row) in ROWS {
        prefs_page(cx, &s, page);
        assert_eq!(drawn(cx, &s), [page]);
        assert!(present(cx, s.win, row), "{row} on {page}");
    }
}

#[gpui_kit::test]
fn a_page_opens_at_its_top(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    for _ in 0..10 {
        cx.update_window(s.win, |_, w, cx| {
            let down = ScrollDelta::Pixels(point(px(0.), px(-400.)));
            w.scroll("preferences-rows", down, cx)
        })
        .unwrap();
    }
    prefs_page(cx, &s, "prefs-network");
    let rows = bounds_of(cx, s.win, "preferences-rows");
    let heading = bounds_of(cx, s.win, "prefs-network-heading");
    assert!(heading.top() >= rows.top(), "{heading:?} in {rows:?}");
}

#[gpui_kit::test]
fn a_search_shows_every_page_and_its_end_returns_to_the_page(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-scripts");
    search(cx, &s, "theme");
    assert!(present(cx, s.win, "pref-light-theme"));
    assert!(present(cx, s.win, "prefs-appearance-heading"));
    assert!(!present(cx, s.win, "pref-run-scripts"));
    search(cx, &s, "");
    assert_eq!(drawn(cx, &s), ["prefs-scripts"]);
}

#[gpui_kit::test]
fn a_click_on_a_page_ends_the_search(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    search(cx, &s, "theme");
    prefs_page(cx, &s, "prefs-history");
    assert_eq!(drawn(cx, &s), ["prefs-history"]);
    let query = view.read_with(cx, |v, cx| v.search().read(cx).value().to_string());
    assert_eq!(query, "");
}

#[gpui_kit::test]
fn typed_text_is_saved_when_the_page_changes(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    type_over(cx, &s, "history-limit", "7");
    prefs_page(cx, &s, "prefs-general");
    assert_eq!(settings(cx).history_limit, 7);
    type_over(cx, &s, "history-limit", "8");
    search(cx, &s, "theme");
    assert_eq!(settings(cx).history_limit, 8, "a search saves it too");
}

#[gpui_kit::test]
fn a_refused_value_stays_and_is_still_named(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    let before = settings(cx).history_limit;
    type_over(cx, &s, "history-limit", "x");
    prefs_page(cx, &s, "prefs-general");
    assert_eq!(settings(cx).history_limit, before);
    let unsaved = view.read_with(cx, |v, _| v.unsaved());
    assert_eq!(unsaved.len(), 1, "{unsaved:?}");
    assert!(unsaved[0].starts_with("Not saved: Responses kept per request"));
    prefs_page(cx, &s, "prefs-history");
    let text = view.read_with(cx, |v, cx| v.input_text("history-limit", cx));
    assert_eq!(text.as_deref(), Some("x"));
    assert!(present(cx, s.win, "history-limit-error"));
}

#[gpui_kit::test]
fn a_typed_password_is_stored_when_the_page_changes(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::Manual);
    open_prefs(cx, &s);
    type_over(cx, &s, "global-proxy-password", "pw-typed");
    prefs_page(cx, &s, "prefs-general");
    let store = cx.update(|cx| cx.global::<AppState>().secrets.clone());
    let stored = store.get(&proxy_password_key()).unwrap();
    assert!(
        stored.as_deref() == Some("pw-typed"),
        "the typed password is in the store"
    );
    prefs_page(cx, &s, "prefs-network");
    prefs_reveal(cx, &s, "global-proxy-password");
    let shown = cx
        .update_window(s.win, |_, w, _| {
            w.find("global-proxy-password").value().map(str::to_owned)
        })
        .unwrap();
    assert!(
        shown.is_none_or(|v| v.is_empty()),
        "the field is empty again"
    );
}

#[gpui_kit::test]
fn a_left_keyboard_page_takes_no_more_keys(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    tab_to(cx, s.win, "prefs-keyboard-list");
    set_search(cx, &s, &view, "single preview", |_, _| {});
    prefs_settle(cx, &s);
    assert!(present(cx, s.win, "pref-preview-tabs"));
    assert!(!present(cx, s.win, "prefs-keyboard-list"));
    assert!(holds_focus(cx, s.win, "prefs-search"));
    press_key(cx, s.win, "delete");
    assert_eq!(keymap_overrides(cx), overrides(&[]), "nothing was unbound");
}

#[gpui_kit::test]
fn a_control_that_stays_drawn_keeps_the_focus(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    tab_to(cx, s.win, "prefs-keyboard-list");
    set_search(cx, &s, &view, "save", |_, _| {});
    prefs_settle(cx, &s);
    assert!(present(cx, s.win, "pref-autosave"), "results show");
    assert!(holds_focus(cx, s.win, "prefs-keyboard-list"));
    tab_to(cx, s.win, "prefs-nav");
    set_search(cx, &s, &view, "single preview", |_, _| {});
    prefs_settle(cx, &s);
    assert!(holds_focus(cx, s.win, "prefs-nav"));
    tab_to(cx, s.win, "prefs-search");
    set_search(cx, &s, &view, "", |_, _| {});
    prefs_settle(cx, &s);
    assert_eq!(drawn(cx, &s), ["prefs-keyboard"]);
    assert!(holds_focus(cx, s.win, "prefs-search"));
}

#[gpui_kit::test]
fn a_dialog_opened_in_the_same_step_keeps_the_focus(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    tab_to(cx, s.win, "prefs-keyboard-list");
    set_search(cx, &s, &view, "single preview", ask_on_top);
    top_dialog_has_the_keys(cx, &s, &view);
}

#[gpui_kit::test]
fn a_dialog_opened_before_the_next_frame_keeps_the_focus(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    tab_to(cx, s.win, "prefs-keyboard-list");
    // The results are drawn by the end of this step, with the list gone from them.
    set_search(cx, &s, &view, "single preview", |_, _| {});
    cx.update_window(s.win, |_, w, cx| ask_on_top(w, cx))
        .unwrap();
    top_dialog_has_the_keys(cx, &s, &view);
}

fn wheel_down(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| {
        let down = ScrollDelta::Pixels(point(px(0.), px(-900.)));
        w.scroll("preferences-rows", down, cx)
    })
    .unwrap();
    prefs_settle(cx, s);
}

fn assert_at_top(cx: &mut TestAppContext, s: &Started, heading: &'static str) {
    let rows = bounds_of(cx, s.win, "preferences-rows");
    let at = bounds_of(cx, s.win, heading);
    assert!(
        at.top() >= rows.top() && at.top() < rows.top() + px(40.),
        "{heading}: {at:?} in {rows:?}"
    );
}

#[gpui_kit::test]
fn a_search_from_a_scrolled_page_starts_at_its_first_result(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    wheel_down(cx, &s);
    search(cx, &s, "t");
    assert_at_top(cx, &s, "prefs-general-heading");
}

#[gpui_kit::test]
fn the_end_of_a_scrolled_search_shows_the_page_from_its_top(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    search(cx, &s, "t");
    wheel_down(cx, &s);
    press_key(cx, s.win, "escape");
    prefs_settle(cx, &s);
    assert_eq!(drawn(cx, &s), ["prefs-keyboard"]);
    assert_at_top(cx, &s, "prefs-keyboard-heading");
}
