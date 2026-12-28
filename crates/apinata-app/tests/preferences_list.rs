//! The list of Preferences pages: keys, names, hit counts and the search above it.

use crate::support;

use apinata_app::style::{PREFS_NAV_WIDTH, at_zoom};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Role, TestAppContext, px, size};
use support::*;

fn search(cx: &mut TestAppContext, s: &Started, text: &str) {
    replace_input(cx, s.win, None, "prefs-search", text);
    frame(cx, s.win);
}

fn page(cx: &mut TestAppContext, s: &Started) -> Vec<&'static str> {
    PREFS_PAGES
        .into_iter()
        .filter(|id| present(cx, s.win, *id))
        .collect()
}

fn name(cx: &mut TestAppContext, s: &Started, page: &str) -> String {
    let entry = prefs_entry(page);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.find(entry).label().unwrap_or_default().to_owned()
    })
    .unwrap()
}

fn resize(cx: &mut TestAppContext, s: &Started, width: f32, height: f32) {
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(size(px(width), px(height)));
    prefs_settle(cx, s);
}

#[gpui_kit::test]
fn the_list_is_a_named_list_box_with_one_selected_option(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let list = w.find("prefs-nav");
        assert_eq!(list.role(), Some(Role::ListBox));
        assert_eq!(list.label(), Some("Preferences pages"));
        for page in PREFS_PAGES {
            let entry = w.find(prefs_entry(page));
            assert_eq!(entry.role(), Some(Role::ListBoxOption), "{page}");
            let open = page == "prefs-general";
            assert_eq!(entry.selected(), Some(open), "{page}");
            let part = |what: &str| format!("{}-{what}", prefs_entry(page));
            assert!(w.try_find(part("icon")).is_some(), "{page} has an icon");
            assert_eq!(w.try_find(part("edge")).is_some(), open, "{page}");
            assert!(w.try_find(part("count")).is_none(), "{page}: no search");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn tab_goes_from_the_search_to_the_list_to_the_rows(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    press_key(cx, s.win, &secondary("f"));
    assert!(holds_focus(cx, s.win, "prefs-search"));
    press_key(cx, s.win, "tab");
    assert!(holds_focus(cx, s.win, "prefs-nav"));
    assert!(present(cx, s.win, "prefs-nav-ring"));
    press_key(cx, s.win, "tab");
    assert!(
        holds_focus(cx, s.win, "autosave"),
        "the page's first control"
    );
    assert!(!present(cx, s.win, "prefs-nav-ring"));
}

#[gpui_kit::test]
fn the_arrow_keys_open_pages_and_stop_at_the_ends(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    tab_to(cx, s.win, "prefs-nav");
    for (key, want) in [
        ("up", "prefs-general"),
        ("down", "prefs-appearance"),
        ("down", "prefs-editor"),
        ("up", "prefs-appearance"),
        ("end", "prefs-updates"),
        ("down", "prefs-updates"),
        ("home", "prefs-general"),
    ] {
        press_key(cx, s.win, key);
        assert_eq!(page(cx, &s), [want], "after {key}");
        assert!(holds_focus(cx, s.win, "prefs-nav"), "after {key}");
    }
}

#[gpui_kit::test]
fn a_click_moves_the_keys_to_the_list(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-scripts");
    assert!(holds_focus(cx, s.win, "prefs-nav"));
    press_key(cx, s.win, "down");
    assert_eq!(page(cx, &s), ["prefs-history"]);
}

#[gpui_kit::test]
fn a_search_counts_its_hits_on_each_page(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    assert_eq!(name(cx, &s, "prefs-network"), "Network");
    // The setting is hidden in System mode, so its covering row is the one match.
    search(cx, &s, "bypass");
    assert!(present(cx, s.win, "pref-proxy-bypass-hidden"));
    assert_eq!(name(cx, &s, "prefs-network"), "Network, 1 match");
    assert!(present(cx, s.win, "prefs-nav-network-count"));
    assert_eq!(name(cx, &s, "prefs-general"), "General, no matches");
    assert!(!present(cx, s.win, "prefs-nav-general-count"));
    // Every row of a page is found by the page's name.
    search(cx, &s, "general");
    assert_eq!(name(cx, &s, "prefs-general"), "General, 2 matches");
    // Only the note under the Network rows holds all three words.
    search(cx, &s, "apply next send");
    assert!(present(cx, s.win, "prefs-network-note"));
    assert_eq!(name(cx, &s, "prefs-network"), "Network, found in its note");
    assert!(!present(cx, s.win, "prefs-nav-network-count"));
}

#[gpui_kit::test]
fn keys_in_the_list_end_a_search(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    for (key, want) in [("enter", "prefs-general"), ("down", "prefs-appearance")] {
        search(cx, &s, "tls");
        tab_to(cx, s.win, "prefs-nav");
        press_key(cx, s.win, key);
        let query = view.read_with(cx, |v, cx| v.search().read(cx).value().to_string());
        assert_eq!(query, "", "{key}");
        assert_eq!(page(cx, &s), [want], "{key}");
    }
}

#[gpui_kit::test]
fn the_search_sits_over_the_list_and_beside_the_title_when_narrow(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    let field = bounds_of(cx, s.win, "prefs-search");
    let list = bounds_of(cx, s.win, "prefs-nav");
    assert!(field.bottom() <= list.top(), "{field:?} over {list:?}");
    assert_eq!(list.size.width, at_zoom(PREFS_NAV_WIDTH, 1.0));
    assert!(field.left() >= list.left() && field.right() <= list.right());
    search(cx, &s, "tls");
    resize(cx, &s, 700., 800.);
    let title = bounds_of(cx, s.win, "prefs-title");
    let field = bounds_of(cx, s.win, "prefs-search");
    assert!(field.left() > title.right() && field.top() < title.bottom());
    assert!(holds_focus(cx, s.win, "prefs-search"), "typing goes on");
    assert!(present(cx, s.win, "pref-verify-tls"), "the search is kept");
    assert!(!present(cx, s.win, "pref-autosave"));
}

// The hint must not cover the placeholder in the list's narrow field.
#[gpui_kit::test]
fn the_search_hint_leaves_the_placeholder_whole(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let field = w.find("prefs-search").bounds();
        let end = w
            .try_find("prefs-search-kbd")
            .map_or(field.right(), |hint| hint.bounds().left());
        let placeholder = "Search settings";
        let font_size = gpui_kit::rems(0.875).to_pixels(w.rem_size());
        let run = w.text_style().to_run(placeholder.len());
        let text = w
            .text_system()
            .shape_line(placeholder.into(), font_size, &[run], None)
            .width;
        assert!(
            text <= end - field.left(),
            "{text:?} in {field:?} to {end:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_keys_bring_the_last_entry_into_view_in_a_short_window(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 300.);
    open_prefs(cx, &s);
    tab_to(cx, s.win, "prefs-nav");
    press_key(cx, s.win, "end");
    let list = bounds_of(cx, s.win, "prefs-nav");
    let last = bounds_of(cx, s.win, "prefs-nav-updates");
    assert!(
        last.top() >= list.top() - px(1.) && last.bottom() <= list.bottom() + px(1.),
        "{last:?} in {list:?}"
    );
}

#[gpui_kit::test]
fn the_rows_keep_their_labels_beside_the_controls(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_settle(cx, &s);
    prefs_page(cx, &s, "prefs-network");
    let row = bounds_of(cx, s.win, "pref-body-cap");
    assert!(row.size.width >= px(630.), "{row:?}");
    let (label, control) = cx
        .update_window(s.win, |_, w, _| {
            let row = w.within("pref-body-cap");
            let part = |id: &'static str| row.find(id).bounds();
            (part("form-label"), part("form-control"))
        })
        .unwrap();
    assert!(control.left() >= label.right(), "{label:?} {control:?}");
}
