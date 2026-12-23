//! The load figures: one set of points, read as a chart or as a table.

use crate::support;

use apinata_app::load_chart::{ChartPoint, Seen};
use apinata_app::load_figures::LoadFigures;
use apinata_app::theme;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, Hsla, Role, TestAppContext, WindowOptions,
};
use std::time::Duration;
use support::*;

fn points() -> Vec<ChartPoint> {
    let seen = |end, active, p95_ms| ChartPoint {
        end: Duration::from_secs(end),
        target: 4,
        seen: Some(Seen {
            active,
            sent: 20,
            error_pct: 2.5,
            p95_ms,
        }),
    };
    vec![
        seen(1, 3, Some(12.14)),
        seen(2, 4, None),
        // A few milliseconds over still reads as a whole second.
        ChartPoint {
            end: Duration::from_millis(3003),
            target: 1,
            seen: None,
        },
    ]
}

fn figures(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<LoadFigures>) {
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| LoadFigures::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    (win, view)
}

fn row_label(cx: &mut TestAppContext, win: AnyWindowHandle, ix: usize) -> Option<String> {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.within("load-points")
            .try_find(("row", ix))
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn show_table(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.update_window(win, |_, w, cx| w.click("load-figures-table", cx))
        .unwrap();
    frame(cx, win);
}

#[gpui_kit::test]
fn nothing_shows_before_the_first_point(cx: &mut TestAppContext) {
    let (win, view) = figures(cx);
    assert!(!present(cx, win, "load-figures"));
    view.update(cx, |f, cx| f.set(points(), false, cx));
    assert!(present(cx, win, "load-chart-users"));
    assert!(!present(cx, win, "load-points"));
    assert!(!present(cx, win, "load-figures-cut"));
}

#[gpui_kit::test]
fn the_table_reads_every_point_out(cx: &mut TestAppContext) {
    let (win, view) = figures(cx);
    view.update(cx, |f, cx| f.set(points(), false, cx));
    show_table(cx, win);
    assert!(!present(cx, win, "load-chart-users"));
    assert_eq!(
        row_label(cx, win, 0).as_deref(),
        Some("1s: target 4, active 3, sent 20, errors 2.5%, p95 12.1 ms")
    );
    assert_eq!(
        row_label(cx, win, 1).as_deref(),
        Some("2s: target 4, active 4, sent 20, errors 2.5%, no replies")
    );
    assert_eq!(
        row_label(cx, win, 2).as_deref(),
        Some("3s: target 1, not reached yet")
    );
    assert_eq!(row_label(cx, win, 3), None);
}

#[gpui_kit::test]
fn the_table_follows_new_points_and_moves_by_keyboard(cx: &mut TestAppContext) {
    let (win, view) = figures(cx);
    view.update(cx, |f, cx| f.set(points()[..1].to_vec(), false, cx));
    show_table(cx, win);
    assert_eq!(row_label(cx, win, 1), None);
    view.update(cx, |f, cx| f.set(points(), false, cx));
    assert!(row_label(cx, win, 2).is_some());
    tab_to(cx, win, "table");
    press_key(cx, win, "down");
    let selected = cx
        .update_window(win, |_, w, _| {
            (0..3usize).any(|ix| w.find(("row", ix)).selected() == Some(true))
        })
        .unwrap();
    assert!(selected, "an arrow key selects a row");
}

#[gpui_kit::test]
fn a_run_past_the_last_bucket_says_so(cx: &mut TestAppContext) {
    let (win, view) = figures(cx);
    view.update(cx, |f, cx| f.set(points()[..2].to_vec(), true, cx));
    let note = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let note = w.find("load-figures-cut");
            // A `Label` node is named by its value.
            assert_eq!(note.role(), Some(Role::Label));
            assert_eq!(note.value(), note.label());
            note.label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(
        note.as_deref(),
        Some("The figures over time stop at 2s. The report covers the whole run.")
    );
}

#[gpui_kit::test]
fn fewer_points_drop_a_selection_past_the_last_row(cx: &mut TestAppContext) {
    let (win, view) = figures(cx);
    view.update(cx, |f, cx| f.set(points(), false, cx));
    show_table(cx, win);
    tab_to(cx, win, "table");
    press_key(cx, win, "end");
    let selected = |cx: &mut TestAppContext, ix: usize| {
        cx.update_window(win, |_, w, _| w.find(("row", ix)).selected())
            .unwrap()
    };
    assert_eq!(selected(cx, 2), Some(true));
    view.update(cx, |f, cx| f.set(points()[..1].to_vec(), false, cx));
    press_key(cx, win, "up");
    assert_eq!(selected(cx, 0), Some(true), "one key reaches a row again");
}

const THEMES: [&str; 4] = [theme::DARK, theme::LIGHT, theme::HC_DARK, theme::HC_LIGHT];

// What the last frame painted in row `ix`: its fills as wide as the row, and the colours of
// the narrow bars on its leading edge.
fn row_paint(cx: &mut TestAppContext, win: AnyWindowHandle, ix: usize) -> (Vec<Hsla>, Vec<Hsla>) {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        let scale = w.scale_factor();
        let row = w.within("load-points").find(("row", ix)).bounds();
        let (left, top) = (row.left().as_f32() * scale, row.top().as_f32() * scale);
        let (width, height) = (row.size.width.as_f32(), row.size.height.as_f32());
        let (mut fills, mut bars) = (Vec::new(), Vec::new());
        for q in whole_quads(w) {
            // The row's rule is a strip of a quad as tall as the row, so only what shows counts.
            let shown = q.bounds.intersect(&q.content_mask.bounds);
            let (o, s) = (shown.origin, shown.size);
            let inside = (o.x.0 - left).abs() < 1.
                && (o.y.0 - top).abs() < 1.
                && (s.height.0 / scale - height).abs() < 2.;
            let Some(colour) = q.background.as_solid().filter(|c| c.a > 0.) else {
                continue;
            };
            if inside && (s.width.0 / scale - width).abs() < 1. {
                fills.push(colour);
            } else if inside && s.width.0 / scale <= 4. {
                bars.push(colour);
            }
        }
        (fills, bars)
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_selected_row_stands_out_in_every_theme(cx: &mut TestAppContext) {
    let (win, view) = figures(cx);
    view.update(cx, |f, cx| f.set(points(), false, cx));
    show_table(cx, win);
    tab_to(cx, win, "table");
    press_key(cx, win, "home");
    let mut fails = Vec::new();
    for name in THEMES {
        use_theme(cx, name);
        cx.update_window(win, |_, w, cx| w.hover(("row", 1usize), cx))
            .unwrap();
        let (selected, bars) = row_paint(cx, win, 0);
        let (hovered, hovered_bars) = row_paint(cx, win, 1);
        let (page, text) = cx.update(|cx| (cx.theme().table, cx.theme().foreground));
        let over = |fills: &[Hsla]| fills.iter().fold(page, |under, c| under.blend(*c));
        let (fill, hover) = (over(&selected), over(&hovered));
        let bar = bars.first().copied().unwrap_or(fill);
        let floor = if matches!(name, theme::HC_DARK | theme::HC_LIGHT) {
            7.0
        } else {
            4.5
        };
        for (what, ratio, least) in [
            ("fill on page", contrast(fill, page), 1.3),
            ("bar on page", contrast(bar, page), 3.0),
            ("bar on fill", contrast(bar, fill), 3.0),
            ("bar on a hovered row", contrast(bar, hover), 3.0),
            ("text on fill", contrast(text, fill), floor),
        ] {
            eprintln!("{name} {what}: {ratio:.2}");
            if ratio < least {
                fails.push(format!("{name} {what}: {ratio:.2} under {least}"));
            }
        }
        eprintln!("{name} fill on hover: {:.2}", contrast(fill, hover));
        assert_ne!(fill, hover, "{name}");
        assert_ne!(hover, page, "{name}: the pointer rests on the second row");
        assert!(
            hovered_bars.is_empty(),
            "{name}: only a selected row has a bar"
        );
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[gpui_kit::test]
fn the_selected_rows_bar_follows_the_selection(cx: &mut TestAppContext) {
    let (win, view) = figures(cx);
    view.update(cx, |f, cx| f.set(points(), false, cx));
    show_table(cx, win);
    tab_to(cx, win, "table");
    let marked = |cx: &mut TestAppContext, n: usize| -> Vec<usize> {
        (0..n)
            .filter(|ix| !row_paint(cx, win, *ix).1.is_empty())
            .collect()
    };
    assert!(marked(cx, 3).is_empty());
    press_key(cx, win, "home");
    assert_eq!(marked(cx, 3), [0]);
    press_key(cx, win, "down");
    assert_eq!(marked(cx, 3), [1]);
    view.update(cx, |f, cx| f.set(points()[..1].to_vec(), false, cx));
    assert!(
        marked(cx, 1).is_empty(),
        "a dropped selection takes its bar along"
    );
}
