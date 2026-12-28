//! A narrow window shows all Preferences pages in one column, and crossing that width keeps
//! the page, the draft and the focus.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::preferences::PreferencesView;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, ScrollDelta, TestAppContext, point, px, size};
use support::*;

fn drawn(cx: &mut TestAppContext, s: &Started) -> Vec<&'static str> {
    PREFS_PAGES
        .into_iter()
        .filter(|id| present(cx, s.win, *id))
        .collect()
}

fn resize(cx: &mut TestAppContext, s: &Started, width: f32) {
    gpui_kit::VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(width), px(800.)));
    prefs_settle(cx, s);
}

fn history_limit(cx: &mut TestAppContext) -> u32 {
    cx.update(|cx| {
        cx.global::<AppState>()
            .settings
            .read(cx)
            .get()
            .history_limit
    })
}

#[gpui_kit::test]
fn the_pages_become_one_column_and_back_on_the_same_page(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    // The last pages are too short to reach the top of the column, and are kept all the same.
    for page in ["prefs-scripts", "prefs-history", "prefs-updates"] {
        prefs_page(cx, &s, page);
        resize(cx, &s, 719.);
        assert_eq!(drawn(cx, &s), PREFS_PAGES, "from {page}");
        assert!(!present(cx, s.win, "prefs-nav"));
        let rows = bounds_of(cx, s.win, "preferences-rows");
        let heading = bounds_of(cx, s.win, format!("{page}-heading"));
        assert!(
            heading.top() >= rows.top() - px(1.) && heading.bottom() <= rows.bottom(),
            "{page} is in view: {heading:?} in {rows:?}"
        );
        resize(cx, &s, 721.);
        assert_eq!(drawn(cx, &s), [page]);
        assert!(present(cx, s.win, "prefs-nav"));
    }
}

#[gpui_kit::test]
fn widening_opens_the_page_scrolled_to(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-history");
    resize(cx, &s, 700.);
    for _ in 0..40 {
        cx.update_window(s.win, |_, w, cx| {
            let up = ScrollDelta::Pixels(point(px(0.), px(400.)));
            w.scroll("preferences-rows", up, cx)
        })
        .unwrap();
    }
    prefs_settle(cx, &s);
    resize(cx, &s, 1280.);
    assert_eq!(drawn(cx, &s), ["prefs-general"]);
    let rows = bounds_of(cx, s.win, "preferences-rows");
    let heading = bounds_of(cx, s.win, "prefs-general-heading");
    assert!(heading.top() >= rows.top(), "{heading:?} in {rows:?}");
}

// "1" may be the start of "10", so a changed width must not store it.
#[gpui_kit::test]
fn a_draft_stays_a_draft_when_the_width_changes(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    let before = history_limit(cx);
    assert_ne!(before, 1);
    prefs_page(cx, &s, "prefs-history");
    replace_input(cx, s.win, None, "history-limit", "1");
    for width in [700., 1280.] {
        resize(cx, &s, width);
        let text = view.read_with(cx, |v, cx| v.input_text("history-limit", cx));
        assert_eq!(text.as_deref(), Some("1"), "at {width}");
        assert_eq!(history_limit(cx), before, "at {width}");
        assert!(holds_focus(cx, s.win, "history-limit"), "at {width}");
    }
}

#[gpui_kit::test]
fn zooming_in_can_turn_the_pages_into_one_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280.);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-history");
    replace_input(cx, s.win, None, "history-limit", "1");
    let before = history_limit(cx);
    set_prefs(cx, |p| p.zoom = 2.0);
    prefs_settle(cx, &s);
    assert_eq!(drawn(cx, &s), PREFS_PAGES);
    assert!(holds_focus(cx, s.win, "history-limit"));
    let text = view.read_with(cx, |v, cx| v.input_text("history-limit", cx));
    assert_eq!(text.as_deref(), Some("1"));
    assert_eq!(history_limit(cx), before);
}

#[gpui_kit::test]
fn the_search_takes_a_focus_that_widening_would_strand(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 700.);
    open_prefs(cx, &s);
    prefs_settle(cx, &s);
    // Tab does not scroll the column, so General stays at the top.
    tab_to(cx, s.win, "history-limit");
    resize(cx, &s, 1280.);
    assert_eq!(drawn(cx, &s), ["prefs-general"]);
    assert!(holds_focus(cx, s.win, "prefs-search"));
}

#[gpui_kit::test]
fn widening_opens_the_section_that_fills_the_view(cx: &mut TestAppContext) {
    const BAND: f32 = 24.;
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 700.);
    open_prefs(cx, &s);
    prefs_settle(cx, &s);
    // Two passes: the first lands near the band, the second on it.
    for _ in 0..2 {
        let rows = bounds_of(cx, s.win, "preferences-rows");
        let above = bounds_of(cx, s.win, "prefs-appearance");
        let by = rows.top() + px(BAND) - above.bottom();
        cx.update_window(s.win, |_, w, cx| {
            let delta = ScrollDelta::Pixels(point(px(0.), by));
            w.scroll("preferences-rows", delta, cx)
        })
        .unwrap();
        prefs_settle(cx, &s);
    }
    let rows = bounds_of(cx, s.win, "preferences-rows");
    let band = bounds_of(cx, s.win, "prefs-appearance").bottom() - rows.top();
    assert!((band - px(BAND)).abs() <= px(1.), "{band:?} of the section");
    resize(cx, &s, 1280.);
    assert_eq!(drawn(cx, &s), ["prefs-editor"]);
}

/// Asserts that typing reaches the search and that no key was recorded.
fn assert_no_recording(cx: &mut TestAppContext, s: &Started, view: &Entity<PreferencesView>) {
    cx.update_window(s.win, |_, w, cx| w.click("prefs-search", cx))
        .unwrap();
    cx.simulate_keystrokes(s.win, "t l s");
    let query = view.read_with(cx, |v, cx| v.search().read(cx).value().to_string());
    assert_eq!(query, "tls");
    cx.simulate_keystrokes(s.win, "ctrl-alt-shift-f9");
    prefs_settle(cx, s);
    assert!(keymap_overrides(cx).is_empty(), "nothing was recorded");
}

// Tab does not scroll the column, so General stays the page while a shortcut records.
fn record_the_first(cx: &mut TestAppContext, s: &Started) {
    tab_to(cx, s.win, "prefs-keyboard-list");
    press_key(cx, s.win, "enter");
    let keys = key_label(cx, s, "collection.open");
    assert_eq!(
        keys.as_deref(),
        Some("Press a shortcut, or Escape to cancel")
    );
}

#[gpui_kit::test]
fn widening_away_from_a_recording_ends_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 700.);
    let view = open_prefs(cx, &s);
    record_the_first(cx, &s);
    resize(cx, &s, 1280.);
    assert_eq!(drawn(cx, &s), ["prefs-general"]);
    assert_no_recording(cx, &s, &view);
}

#[gpui_kit::test]
fn zooming_out_away_from_a_recording_ends_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set_prefs(cx, |p| p.zoom = 2.0);
    resize(cx, &s, 1280.);
    let view = open_prefs(cx, &s);
    record_the_first(cx, &s);
    set_prefs(cx, |p| p.zoom = 1.0);
    prefs_settle(cx, &s);
    assert_eq!(drawn(cx, &s), ["prefs-general"]);
    assert_no_recording(cx, &s, &view);
}

#[gpui_kit::test]
fn a_reveal_away_from_a_recording_ends_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280.);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    record_the_first(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        view.update(cx, |v, cx| assert!(v.reveal("pref-theme", w, cx)))
    })
    .unwrap();
    prefs_settle(cx, &s);
    assert_no_recording(cx, &s, &view);
}

#[gpui_kit::test]
fn a_recording_whose_row_stays_drawn_goes_on(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280.);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    record_the_first(cx, &s);
    resize(cx, &s, 700.);
    cx.simulate_keystrokes(s.win, "ctrl-alt-shift-f9");
    prefs_settle(cx, &s);
    assert!(keymap_overrides(cx).contains_key("collection.open"));
}
