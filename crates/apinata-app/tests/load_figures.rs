//! The load figures: one set of points, read as a chart or as a table.

use crate::support;

use apinata_app::load_chart::{ChartPoint, Seen};
use apinata_app::load_figures::LoadFigures;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, Role, TestAppContext, WindowOptions};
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
