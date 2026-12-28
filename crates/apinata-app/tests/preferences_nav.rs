//! The Preferences section list: order, jumping, the current-section highlight and search.

use crate::support;

use apinata_app::style::{SPACE_3, at_zoom};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Pixels, ScrollDelta, TestAppContext, point, px};
use support::*;

fn open_prefs(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| apinata_app::preferences::open(w, cx))
        .unwrap();
    frame(cx, s.win);
    frame(cx, s.win);
}

fn bounds(cx: &mut TestAppContext, s: &Started, id: &str) -> Bounds<Pixels> {
    let id = id.to_string();
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.find(id).bounds()
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, s: &Started, id: &str) {
    let id = id.to_string();
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.click(id, cx);
    })
    .unwrap();
    frame(cx, s.win);
    frame(cx, s.win);
}

fn scroll_rows(cx: &mut TestAppContext, s: &Started, dy: f32) {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.scroll(
            "preferences-rows",
            ScrollDelta::Pixels(point(px(0.), px(dy))),
            cx,
        )
    })
    .unwrap();
    frame(cx, s.win);
}

/// The sections whose list entry is marked selected.
fn highlighted(cx: &mut TestAppContext, s: &Started) -> Vec<&'static str> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        PREFS_PAGES
            .into_iter()
            .filter(|id| w.find(prefs_entry(id)).selected() == Some(true))
            .collect()
    })
    .unwrap()
}

/// The sections whose list entry is shown and enabled.
fn offered(cx: &mut TestAppContext, s: &Started) -> Vec<&'static str> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        PREFS_PAGES
            .into_iter()
            .filter(|id| {
                w.try_find(prefs_entry(id))
                    .is_some_and(|e| e.visible() && e.disabled() != Some(true))
            })
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_list_names_every_section_in_order_left_of_the_rows(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    let rows = bounds(cx, &s, "preferences-rows");
    let list = bounds(cx, &s, "prefs-nav");
    assert!(list.right() <= rows.left(), "{list:?} beside {rows:?}");
    let tops: Vec<_> = PREFS_PAGES
        .iter()
        .map(|id| bounds(cx, &s, &prefs_entry(id)).top())
        .collect();
    assert!(tops.windows(2).all(|p| p[0] < p[1]), "{tops:?}");
    assert_eq!(offered(cx, &s), PREFS_PAGES);
}

#[gpui_kit::test]
fn the_editor_settings_have_a_section_after_appearance(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    for row in [
        "pref-editor-font-family",
        "pref-editor-font",
        "pref-response-font",
        "pref-wrap-editors",
        "pref-line-numbers",
        "pref-editor-keymap",
    ] {
        prefs_show(cx, &s, row);
        cx.update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.within("prefs-editor").try_find(row).is_some(), "{row}");
        })
        .unwrap();
    }
    prefs_show(cx, &s, "pref-theme");
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let theme = w.within("prefs-appearance").try_find("pref-theme");
        assert!(theme.is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_click_brings_the_section_heading_to_the_top(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    let slack = at_zoom(SPACE_3, 1.0);
    for section in ["prefs-history", "prefs-scripts", "prefs-keyboard"] {
        click(cx, &s, &prefs_entry(section));
        let rows = bounds(cx, &s, "preferences-rows");
        let heading = bounds(cx, &s, &format!("{section}-heading"));
        assert!(
            heading.top() >= rows.top() - px(1.) && heading.top() <= rows.top() + slack,
            "{section}: heading {heading:?} against rows {rows:?}"
        );
    }
}

#[gpui_kit::test]
fn the_open_page_is_marked_and_a_search_marks_none(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    assert_eq!(highlighted(cx, &s), ["prefs-general"]);
    click(cx, &s, &prefs_entry("prefs-history"));
    assert_eq!(highlighted(cx, &s), ["prefs-history"]);
    replace_input(cx, s.win, None, "prefs-search", "tls");
    frame(cx, s.win);
    assert!(highlighted(cx, &s).is_empty());
    assert_eq!(offered(cx, &s), PREFS_PAGES, "every page stays in reach");
}

#[gpui_kit::test]
fn a_script_setting_is_found_under_its_page_heading(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    replace_input(cx, s.win, None, "prefs-search", "script time");
    frame(cx, s.win);
    assert!(present(cx, s.win, "pref-script-timeout"));
    assert!(present(cx, s.win, "prefs-scripts-heading"));
    assert!(!present(cx, s.win, "prefs-network"));
}

// A window too narrow for the whole dialog gives the room to the rows and drops the list.
#[gpui_kit::test]
fn the_list_hides_in_a_narrow_window(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(px(520.), px(800.)));
    open_prefs(cx, &s);
    for (width, shown) in [(520., false), (1280., true)] {
        gpui_kit::VisualTestContext::from_window(s.win, cx)
            .simulate_resize(gpui_kit::size(px(width), px(800.)));
        frame(cx, s.win);
        assert_eq!(present(cx, s.win, "prefs-nav"), shown, "at {width} px");
        assert!(present(cx, s.win, "preferences-rows"));
    }
}

// A window too short for the whole list keeps the list inside the dialog body, and the wheel
// over the list brings its last entry into view.
#[gpui_kit::test]
fn the_list_scrolls_in_a_short_window(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(px(1280.), px(300.)));
    open_prefs(cx, &s);
    let rows = bounds(cx, &s, "preferences-rows");
    let list = bounds(cx, &s, "prefs-nav");
    assert!(
        list.bottom() <= rows.bottom() + px(1.),
        "the list {list:?} ends with the rows {rows:?}"
    );
    let last = prefs_entry("prefs-updates");
    assert!(
        bounds(cx, &s, &last).bottom() > list.bottom() + px(1.),
        "the list overflows"
    );
    for _ in 0..20 {
        cx.update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.scroll(
                "prefs-nav",
                ScrollDelta::Pixels(point(px(0.), px(-100.))),
                cx,
            )
        })
        .unwrap();
    }
    frame(cx, s.win);
    let list = bounds(cx, &s, "prefs-nav");
    let shown = bounds(cx, &s, &last);
    assert!(
        shown.top() >= list.top() - px(1.) && shown.bottom() <= list.bottom() + px(1.),
        "the wheel shows {shown:?} inside {list:?}"
    );
}

// At 1280x360 and 200% the first heading must show above the fade, not under it.
#[gpui_kit::test]
fn the_first_heading_shows_in_a_short_window_at_200_percent(cx: &mut TestAppContext) {
    use apinata_app::app::AppState;
    let col = two_requests();
    let s = started(cx, &col);
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(px(1280.), px(360.)));
    cx.update(|cx| {
        let p = cx.global::<AppState>().settings.clone();
        p.update(cx, |p, cx| p.update(cx, |s| s.zoom = 2.0));
    });
    cx.run_until_parked();
    open_prefs(cx, &s);
    let rows = bounds(cx, &s, "preferences-rows");
    let heading = bounds(cx, &s, "prefs-general-heading");
    let fade = bounds(cx, &s, "prefs-scroll-fade");
    assert!(
        fade.size.height <= rows.size.height / 4. + px(1.),
        "the fade {fade:?} takes at most a quarter of the rows {rows:?}"
    );
    assert!(
        heading.bottom() <= fade.top() + px(1.),
        "the heading {heading:?} ends above the fade {fade:?}"
    );
}

// At 1280x360 and 200% the section list is hidden, so the wheel is the only way to
// Appearance. With its heading at the rows' top, the heading and the Theme row are both whole
// inside the rows box (the fade may soften the row, which is under it only by its last pixels).
#[gpui_kit::test]
fn the_appearance_heading_and_theme_row_show_whole_in_a_short_window(cx: &mut TestAppContext) {
    use apinata_app::app::AppState;
    let col = two_requests();
    let s = started(cx, &col);
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(px(1280.), px(360.)));
    cx.update(|cx| {
        let p = cx.global::<AppState>().settings.clone();
        p.update(cx, |p, cx| p.update(cx, |s| s.zoom = 2.0));
    });
    cx.run_until_parked();
    open_prefs(cx, &s);
    // Two passes: the first lands near, the second absorbs what the first left.
    for _ in 0..2 {
        let rows = bounds(cx, &s, "preferences-rows");
        let heading = bounds(cx, &s, "prefs-appearance-heading");
        scroll_rows(cx, &s, -f32::from(heading.top() - rows.top()));
    }
    let rows = bounds(cx, &s, "preferences-rows");
    let heading = bounds(cx, &s, "prefs-appearance-heading");
    let theme = bounds(cx, &s, "pref-theme");
    assert!(
        heading.top() >= rows.top() - px(1.) && heading.top() <= rows.top() + px(20.),
        "{heading:?} at the top of {rows:?}"
    );
    assert!(
        theme.bottom() <= rows.bottom() + px(1.),
        "Theme {theme:?} ends inside {rows:?}"
    );
}

/// The sections whose entry the frame just drawn marks selected, read without drawing again.
fn drawn_highlight(w: &gpui_kit::Window) -> Vec<&'static str> {
    PREFS_PAGES
        .into_iter()
        .filter(|id| w.find(prefs_entry(id)).selected() == Some(true))
        .collect()
}

/// The bounds of the text the last frame painted inside element `id`.
fn drawn_text_in(w: &gpui_kit::Window, id: &str) -> Vec<(String, Bounds<Pixels>)> {
    let id = gpui_kit::ElementId::Name(id.to_string().into());
    gpui_kit::base::test_support::texts(w)
        .into_iter()
        .filter(|t| t.path().contains(&id))
        .map(|t| (t.text().to_string(), t.bounds()))
        .collect()
}

// A click on an entry marks it in the very frame that answers the click, not a frame later.
#[gpui_kit::test]
fn a_click_highlights_its_entry_in_the_same_frame(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    for section in [
        "prefs-history",
        "prefs-scripts",
        "prefs-keyboard",
        "prefs-updates",
        "prefs-general",
    ] {
        let drawn = cx
            .update_window(s.win, |_, w, cx| {
                w.click(prefs_entry(section), cx);
                drawn_highlight(w)
            })
            .unwrap();
        assert_eq!(drawn, [section], "the frame after clicking {section}");
    }
}

// Each entry's name starts at the entry's left edge rather than sitting centred in it.
#[gpui_kit::test]
fn the_entries_read_from_the_left(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        // A short name shows it is not centred; every name, however long, starts at that inset.
        let mut inset = None;
        for id in PREFS_PAGES {
            let e = w.find(prefs_entry(id)).bounds();
            let texts = drawn_text_in(w, &prefs_entry(id));
            let (text, t) = texts.first().expect("the entry draws its name");
            let left = t.left() - e.left();
            if inset.is_none() {
                assert!(
                    left < (e.right() - t.right()) / 2.,
                    "{text:?} at {t:?} in {e:?}"
                );
            }
            let first = *inset.get_or_insert(left);
            assert!(
                (f32::from(left) - f32::from(first)).abs() < 0.5,
                "{text:?} at {t:?} in {e:?}"
            );
        }
    })
    .unwrap();
}
