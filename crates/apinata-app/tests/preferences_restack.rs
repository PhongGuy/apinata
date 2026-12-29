//! The single Preferences column keeps its place when a width or zoom change lays its rows out
//! anew.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::preferences::PreferencesView;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Entity, Pixels, ScrollDelta, TestAppContext};
use gpui_kit::{point, px, size};
use support::*;

/// Changes the window's size and draws one frame, whose rows still stand as they stood before.
fn resize_once(cx: &mut TestAppContext, s: &Started, width: f32, height: f32) {
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(size(px(width), px(height)));
    frame(cx, s.win);
}

fn resize(cx: &mut TestAppContext, s: &Started, width: f32, height: f32) {
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(size(px(width), px(height)));
    prefs_settle(cx, s);
}

fn rows(cx: &mut TestAppContext, s: &Started) -> Bounds<Pixels> {
    bounds_of(cx, s.win, "preferences-rows")
}

/// How far the column is scrolled; its first section moves with nothing else.
fn scrolled(cx: &mut TestAppContext, s: &Started) -> Pixels {
    rows(cx, s).top() - bounds_of(cx, s.win, "prefs-general").top()
}

fn wheel(cx: &mut TestAppContext, s: &Started, by: f32) {
    cx.update_window(s.win, |_, w, cx| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(by)));
        w.scroll("preferences-rows", delta, cx)
    })
    .unwrap();
}

/// Whether the rows of `row` stand under their labels rather than beside them.
fn stacked(cx: &mut TestAppContext, s: &Started, row: &'static str) -> bool {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        let label = w.within(row).find("form-label").bounds();
        w.within(row).find("form-control").bounds().top() >= label.bottom()
    })
    .unwrap()
}

/// Asserts that the heading of `page` stands in the top quarter of the rows' view.
fn assert_at(cx: &mut TestAppContext, s: &Started, page: &str, when: &str) {
    let view = rows(cx, s);
    let heading = bounds_of(cx, s.win, format!("{page}-heading"));
    assert!(
        heading.top() >= view.top() - px(1.) && heading.top() <= view.top() + view.size.height / 4.,
        "{when}: {page} {heading:?} in {view:?}"
    );
}

/// Asserts that a window wide enough for the list opens `page`.
fn assert_opens(cx: &mut TestAppContext, s: &Started, width: f32, page: &str) {
    resize(cx, s, width, 800.);
    let drawn: Vec<_> = PREFS_PAGES
        .into_iter()
        .filter(|id| present(cx, s.win, *id))
        .collect();
    assert_eq!(drawn, [page]);
}

fn assert_inside(cx: &mut TestAppContext, s: &Started, id: &str, when: &str) {
    let view = rows(cx, s);
    let at = bounds_of(cx, s.win, id.to_owned());
    assert!(
        at.top() >= view.top() && at.bottom() <= view.bottom(),
        "{when}: {id} {at:?} in {view:?}"
    );
}

#[gpui_kit::test]
fn narrowing_twice_stays_at_the_open_page(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-mcp");
    resize(cx, &s, 679., 800.);
    assert_at(cx, &s, "prefs-mcp", "at 679");
    assert!(!stacked(cx, &s, "pref-request-timeout"));
    resize(cx, &s, 640., 480.);
    assert!(stacked(cx, &s, "pref-request-timeout"));
    assert_at(cx, &s, "prefs-mcp", "at 640");
    assert_opens(cx, &s, 1280., "prefs-mcp");
}

// The rows of the column are drawn for the first time here, so they stack a frame late.
#[gpui_kit::test]
fn narrowing_at_once_to_stacked_rows_shows_the_open_page(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-mcp");
    resize(cx, &s, 640., 480.);
    assert!(stacked(cx, &s, "pref-request-timeout"));
    assert_at(cx, &s, "prefs-mcp", "at 640");
    assert_opens(cx, &s, 1280., "prefs-mcp");
}

#[gpui_kit::test]
fn crossing_the_stacking_width_keeps_the_page_both_ways(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    for (zoom, wide, beside, under) in [(1.0, 1280., 700., 660.), (2.0, 1600., 1400., 1200.)] {
        set_prefs(cx, |p| p.zoom = zoom);
        resize(cx, &s, wide, 800.);
        open_prefs(cx, &s);
        prefs_page(cx, &s, "prefs-scripts");
        for (width, under_labels) in [(beside, false), (under, true), (beside, false)] {
            resize(cx, &s, width, 800.);
            assert_eq!(
                stacked(cx, &s, "pref-request-timeout"),
                under_labels,
                "{width} at {zoom}"
            );
            assert_at(cx, &s, "prefs-scripts", &format!("{width} at {zoom}"));
        }
        assert_opens(cx, &s, wide, "prefs-scripts");
        cx.update_window(s.win, |_, w, cx| w.close_dialog(cx))
            .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn a_zoom_change_keeps_the_page(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-scripts");
    resize(cx, &s, 700., 800.);
    for zoom in [1.5, 1.0] {
        set_prefs(cx, |p| p.zoom = zoom);
        prefs_settle(cx, &s);
        assert_eq!(stacked(cx, &s, "pref-request-timeout"), zoom > 1.);
        assert_at(cx, &s, "prefs-scripts", &format!("at {zoom}"));
    }
    assert_opens(cx, &s, 1280., "prefs-scripts");
}

fn ca_file(cx: &mut TestAppContext) -> Option<std::path::PathBuf> {
    cx.update(|cx| {
        let settings = cx.global::<AppState>().settings.read(cx);
        settings.get().ca_file.clone()
    })
}

/// Asserts that the half-typed path is whole in view, still has the keys and is not saved.
fn assert_drafting(
    cx: &mut TestAppContext,
    s: &Started,
    view: &Entity<PreferencesView>,
    when: &str,
) {
    assert_inside(cx, s, "ca-file", when);
    assert!(holds_focus(cx, s.win, "ca-file"), "{when}");
    let text = view.read_with(cx, |v, cx| v.input_text("ca-file", cx));
    assert_eq!(text.as_deref(), Some("/tmp/half"), "{when}");
    assert_eq!(ca_file(cx), None, "{when}");
}

// The field stands low on a long page, so the page's heading alone would leave it out of view.
#[gpui_kit::test]
fn a_half_typed_field_stays_in_view(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    let view = open_prefs(cx, &s);
    prefs_reveal(cx, &s, "ca-file");
    replace_input(cx, s.win, None, "ca-file", "/tmp/half");
    for (width, height) in [(700., 480.), (640., 480.), (700., 480.)] {
        resize(cx, &s, width, height);
        assert_drafting(cx, &s, &view, &format!("at {width}"));
    }
    set_prefs(cx, |p| p.zoom = 1.5);
    prefs_settle(cx, &s);
    assert_drafting(cx, &s, &view, "at 150%");
}

#[gpui_kit::test]
fn a_hand_scroll_after_a_resize_stays(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-scripts");
    resize(cx, &s, 700., 800.);
    // Settled first, then between the resize and the frame that would correct the place.
    resize(cx, &s, 660., 800.);
    let before = scrolled(cx, &s);
    wheel(cx, &s, 130.);
    let put = scrolled(cx, &s);
    assert_eq!(put, before - px(130.));
    prefs_settle(cx, &s);
    assert_eq!(scrolled(cx, &s), put);
    resize_once(cx, &s, 700., 800.);
    wheel(cx, &s, 90.);
    let put = scrolled(cx, &s);
    prefs_settle(cx, &s);
    assert_eq!(scrolled(cx, &s), put);
}

// Reading on from the middle of a page counts as the place too, not only its heading.
#[gpui_kit::test]
fn a_place_scrolled_to_by_hand_survives_a_resize(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    resize(cx, &s, 700., 800.);
    wheel(cx, &s, -900.);
    prefs_settle(cx, &s);
    let share = |cx: &mut TestAppContext| {
        let page = bounds_of(cx, s.win, "prefs-keyboard");
        (rows(cx, &s).top() - page.top()) / page.size.height
    };
    let before = share(cx);
    assert!(before > 0.1, "{before} of the page is above the view");
    resize(cx, &s, 660., 800.);
    let after = share(cx);
    assert!((before - after).abs() < 0.02, "{before} then {after}");
}

#[gpui_kit::test]
fn a_waiting_reveal_wins_over_the_place(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 800.);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-general");
    resize(cx, &s, 700., 800.);
    // The number of frames the reveal has had when the width changes.
    for frames in 0..=2 {
        resize(cx, &s, 700., 480.);
        let reveal = |cx: &mut TestAppContext, row: &str| {
            cx.update_window(s.win, |_, w, cx| {
                view.update(cx, |v, cx| assert!(v.reveal(row, w, cx)))
            })
            .unwrap()
        };
        reveal(cx, "pref-theme");
        prefs_settle(cx, &s);
        reveal(cx, "pref-ca-file");
        for _ in 0..frames {
            frame(cx, s.win);
            next_frame(cx, s.win);
        }
        resize(cx, &s, 640., 480.);
        assert!(stacked(cx, &s, "pref-request-timeout"));
        assert_inside(cx, &s, "pref-ca-file", &format!("after {frames} frames"));
        assert!(present(cx, s.win, "pref-ca-file-tint"));
    }
}

#[gpui_kit::test]
fn only_a_width_or_zoom_change_moves_the_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 700., 800.);
    open_prefs(cx, &s);
    prefs_settle(cx, &s);
    wheel(cx, &s, -700.);
    prefs_settle(cx, &s);
    let put = scrolled(cx, &s);
    assert!(put > px(600.));
    resize(cx, &s, 700., 600.);
    assert_eq!(scrolled(cx, &s), put, "a lower window");
    resize(cx, &s, 700., 800.);
    assert_eq!(scrolled(cx, &s), put, "a higher window");
    // More rows on the Network page.
    let network = bounds_of(cx, s.win, "prefs-network").size.height;
    set_prefs(cx, |p| {
        p.proxy.mode = apinata_app::settings::ProxyMode::Manual
    });
    prefs_settle(cx, &s);
    assert!(bounds_of(cx, s.win, "prefs-network").size.height > network);
    assert_eq!(scrolled(cx, &s), put, "more rows");
}
