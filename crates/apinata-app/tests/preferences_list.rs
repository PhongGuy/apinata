//! The list of Preferences pages: keys, names, hit counts and the search above it.

use crate::support;

use apinata_app::style::{PREFS_NAV_WIDTH, at_zoom};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Pixels, Role, ScrollDelta, TestAppContext};
use gpui_kit::{point, px, size};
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

/// Asserts that the list shows its focus ring clear of the open entry, whose accent bar it must
/// not cover, and returns the ring's box: the band is painted around it.
fn ring_around(cx: &mut TestAppContext, s: &Started, page: &str) -> Bounds<Pixels> {
    let ring = bounds_of(cx, s.win, "prefs-nav-ring");
    let edge = bounds_of(cx, s.win, format!("{}-edge", prefs_entry(page)));
    let (bands, scale) = cx
        .update_window(s.win, |_, w, _| (whole_quads(w), w.scale_factor()))
        .unwrap();
    // The band's quad reaches past the box on every side; what it paints is its border.
    let band = bands
        .iter()
        .find(|q| {
            let left = q.bounds.origin.x.0 / scale;
            let top = q.bounds.origin.y.0 / scale;
            let right = left + q.bounds.size.width.0 / scale;
            let past = |by: f32| (by - 3.).abs() < 0.6;
            q.border_widths.left.0 > 0.
                && past(ring.left().as_f32() - left)
                && past(ring.top().as_f32() - top)
                && past(right - ring.right().as_f32())
        })
        .expect("the band around the ring's box is painted");
    let left = (band.bounds.origin.x.0 + band.border_widths.left.0) / scale;
    let top = (band.bounds.origin.y.0 + band.border_widths.top.0) / scale;
    let bottom =
        (band.bounds.origin.y.0 + band.bounds.size.height.0 - band.border_widths.bottom.0) / scale;
    let list = bounds_of(cx, s.win, "prefs-nav");
    let seen = edge.intersect(&list);
    assert!(
        seen.left().as_f32() >= left - 0.1
            && seen.top().as_f32() >= top - 0.1
            && seen.bottom().as_f32() <= bottom + 0.1,
        "the band ends at {left}, {top}, {bottom}, over {seen:?}"
    );
    ring
}

#[gpui_kit::test]
fn a_click_shows_no_ring_and_an_arrow_key_brings_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-scripts");
    assert!(holds_focus(cx, s.win, "prefs-nav"));
    assert!(!present(cx, s.win, "prefs-nav-ring"), "after a click");
    press_key(cx, s.win, "down");
    ring_around(cx, &s, "prefs-history");
    prefs_page(cx, &s, "prefs-network");
    assert!(!present(cx, s.win, "prefs-nav-ring"), "after another click");
    press_key(cx, s.win, "home");
    ring_around(cx, &s, "prefs-general");
    // A key that has nowhere to go still says where the keys go.
    prefs_page(cx, &s, "prefs-general");
    assert!(!present(cx, s.win, "prefs-nav-ring"));
    press_key(cx, s.win, "up");
    ring_around(cx, &s, "prefs-general");
}

#[gpui_kit::test]
fn the_ring_encloses_only_the_entries(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    open_prefs(cx, &s);
    press_key(cx, s.win, &secondary("f"));
    press_key(cx, s.win, "tab");
    let ring = ring_around(cx, &s, "prefs-general");
    let first = bounds_of(cx, s.win, prefs_entry("prefs-general"));
    let last = bounds_of(cx, s.win, prefs_entry("prefs-updates"));
    assert_eq!((ring.top(), ring.bottom()), (first.top(), last.bottom()));
    assert_eq!((ring.left(), ring.right()), (first.left(), first.right()));
    let rows = bounds_of(cx, s.win, "preferences-rows");
    assert!(ring.bottom() < rows.bottom() - px(100.), "a tall window");
}

#[gpui_kit::test]
fn the_ring_stays_inside_a_list_that_scrolls(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 300.);
    open_prefs(cx, &s);
    press_key(cx, s.win, &secondary("f"));
    press_key(cx, s.win, "tab");
    for (key, page) in [("end", "prefs-updates"), ("home", "prefs-general")] {
        press_key(cx, s.win, key);
        let ring = ring_around(cx, &s, page);
        let list = bounds_of(cx, s.win, "prefs-nav");
        let rows = bounds_of(cx, s.win, "preferences-rows");
        assert!(
            ring.top() >= list.top() && ring.bottom() <= list.bottom(),
            "{ring:?} in {list:?}"
        );
        assert!(ring.bottom() + px(3.) <= rows.bottom(), "the band is whole");
    }
    // The wheel leaves the open entry half out of view, and the band off its bar.
    cx.update_window(s.win, |_, w, cx| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(-14.)));
        w.scroll("prefs-nav", delta, cx)
    })
    .unwrap();
    frame(cx, s.win);
    ring_around(cx, &s, "prefs-general");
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
