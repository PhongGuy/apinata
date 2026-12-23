//! The load chart: its data, and the elements that draw and name it.

use crate::support;

use apinata_app::load_chart::{ChartPoint, Seen, charts, p95_summary, users_summary, users_text};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, IntoElement, ParentElement as _, Render, Role,
    Styled as _, TestAppContext, Window, WindowOptions, div, point, px,
};
use std::time::Duration;
use support::*;

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn seen(end: u64, target: usize, active: usize, p95_ms: Option<f64>) -> ChartPoint {
    ChartPoint {
        end: s(end),
        target,
        seen: Some(Seen {
            active,
            sent: 20,
            error_pct: 0.0,
            p95_ms,
        }),
    }
}

struct Host(Vec<ChartPoint>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(charts(&self.0, cx))
    }
}

fn host(cx: &mut TestAppContext, points: Vec<ChartPoint>) -> AnyWindowHandle {
    support::init(cx);
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                cx.new(|_| Host(points))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    win
}

fn label(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> String {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.find(id).label().unwrap_or_default().to_owned()
    })
    .unwrap()
}

// Rests the pointer `share` of the way across the chart `id`, just inside its edges.
fn hover_at(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str, share: f32) {
    let b = bounds_of(cx, win, id);
    let x = (b.size.width.as_f32() * share).clamp(1., b.size.width.as_f32() - 1.);
    cx.update_window(win, |_, w, cx| {
        w.simulate_mouse_move(point(b.left() + px(x), b.center().y), cx);
    })
    .unwrap();
    frame(cx, win);
    frame(cx, win);
}

#[test]
fn the_summaries_say_what_the_charts_show() {
    let points = vec![
        seen(1, 4, 4, Some(12.14)),
        seen(2, 10, 9, None),
        ChartPoint {
            end: s(3),
            target: 10,
            seen: None,
        },
    ];
    assert_eq!(
        users_summary(&points),
        "Users over time to 3s: target up to 10, active up to 9"
    );
    assert_eq!(
        p95_summary(&points).as_deref(),
        Some("p95 latency over time to 3s: highest 12.1 ms")
    );
    assert_eq!(p95_summary(&points[1..]), None);
    assert_eq!(
        users_summary(&points[2..]),
        "Users over time to 3s: target up to 10"
    );
    assert_eq!(
        (users_text(1), users_text(4)),
        ("1 user".into(), "4 users".into())
    );
}

#[gpui_kit::test]
fn the_two_series_share_one_box_and_one_name(cx: &mut TestAppContext) {
    let mut points: Vec<_> = (1..=3).map(|n| seen(n, 4, 3, Some(8.0))).collect();
    points.extend((4..=10).map(|n| ChartPoint {
        end: s(n),
        target: 4,
        seen: None,
    }));
    let win = host(cx, points);
    let target = bounds_of(cx, win, "load-chart-target");
    let active = bounds_of(cx, win, "load-chart-active");
    assert_eq!(target, active);
    assert!(target.size.width.as_f32() > 0. && target.size.height.as_f32() > 0.);
    assert_eq!(
        label(cx, win, "load-chart-users"),
        "Users over time to 10s: target up to 4, active up to 3"
    );
    let p95 = bounds_of(cx, win, "load-chart-p95");
    assert_eq!((p95.left(), p95.right()), (target.left(), target.right()));
    assert!(p95.top() >= target.bottom());
    cx.update_window(win, |_, w, _| {
        assert_eq!(w.find("load-chart-users").role(), Some(Role::Image));
        assert_eq!(w.find("load-chart-p95").role(), Some(Role::Image));
        assert_eq!(w.find("load-chart-legend").label(), Some("Target, Active"));
        // The chart's own name tells the two series apart, so the colour key is not read again.
        assert_eq!(w.find("load-chart-legend").role(), None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_run_with_no_reply_yet_draws_no_latency(cx: &mut TestAppContext) {
    let planned = ChartPoint {
        end: s(1),
        target: 2,
        seen: None,
    };
    for points in [vec![seen(1, 2, 2, None)], vec![planned]] {
        let win = host(cx, points);
        assert!(present(cx, win, "load-chart-users"));
        assert!(!present(cx, win, "load-chart-p95"));
    }
}

#[gpui_kit::test]
fn hovering_the_users_chart_names_both_counts(cx: &mut TestAppContext) {
    let win = host(cx, (1..=6).map(|n| seen(n, 4, 3, Some(8.0))).collect());
    cx.update_window(win, |_, w, cx| w.hover("load-chart-users", cx))
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(label(cx, win, "load-chart-tip"), "3s: target 4, active 3");
}

#[gpui_kit::test]
fn hovering_the_latency_chart_names_the_p95_and_its_unit(cx: &mut TestAppContext) {
    let win = host(cx, (1..=6).map(|n| seen(n, 4, 3, Some(12.1437))).collect());
    cx.update_window(win, |_, w, cx| w.hover("load-chart-p95", cx))
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(
        label(cx, win, "load-chart-p95-tip"),
        "3s: p95 latency 12.1 ms"
    );
}

#[gpui_kit::test]
fn hovering_a_bucket_without_a_reply_says_so(cx: &mut TestAppContext) {
    let p95 = |n| (n != 3).then_some(8.0);
    let win = host(cx, (1..=6).map(|n| seen(n, 4, 3, p95(n))).collect());
    cx.update_window(win, |_, w, cx| w.hover("load-chart-p95", cx))
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(label(cx, win, "load-chart-p95-tip"), "3s: no replies");
}

#[gpui_kit::test]
fn hovering_a_planned_bucket_names_the_target_alone(cx: &mut TestAppContext) {
    let planned = |n| ChartPoint {
        end: s(n),
        target: 4,
        seen: None,
    };
    let win = host(cx, (1..=6).map(planned).collect());
    cx.update_window(win, |_, w, cx| w.hover("load-chart-users", cx))
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(label(cx, win, "load-chart-tip"), "3s: target 4");
}

#[gpui_kit::test]
fn a_run_of_one_bucket_keeps_its_charts_and_tips(cx: &mut TestAppContext) {
    let win = host(cx, vec![seen(1, 4, 3, Some(8.0))]);
    let target = bounds_of(cx, win, "load-chart-target");
    assert_eq!(target, bounds_of(cx, win, "load-chart-active"));
    for (chart, tip, text) in [
        (
            "load-chart-users",
            "load-chart-tip",
            "1s: target 4, active 3",
        ),
        (
            "load-chart-p95",
            "load-chart-p95-tip",
            "1s: p95 latency 8.0 ms",
        ),
    ] {
        cx.update_window(win, |_, w, cx| w.hover(chart, cx))
            .unwrap();
        frame(cx, win);
        frame(cx, win);
        assert_eq!(label(cx, win, tip), text);
    }
}

#[gpui_kit::test]
fn the_charts_edges_name_the_first_and_the_last_bucket(cx: &mut TestAppContext) {
    // The targets differ, so a tip that names the right time with a neighbour's value fails.
    let points = (1..=6)
        .map(|n| seen(n, 10 + n as usize, n as usize, Some(n as f64)))
        .collect();
    let win = host(cx, points);
    for (share, users, p95) in [
        (0., "1s: target 11, active 1", "1s: p95 latency 1.0 ms"),
        (1., "6s: target 16, active 6", "6s: p95 latency 6.0 ms"),
    ] {
        hover_at(cx, win, "load-chart-users", share);
        assert_eq!(label(cx, win, "load-chart-tip"), users);
        hover_at(cx, win, "load-chart-p95", share);
        assert_eq!(label(cx, win, "load-chart-p95-tip"), p95);
    }
}

#[gpui_kit::test]
fn the_hover_dot_sits_at_the_target_the_tip_names(cx: &mut TestAppContext) {
    // The target jumps at 3s, where the tip still names the bucket that ended there.
    let target = |n| if n > 3 { 20 } else { 2 };
    let win = host(cx, (1..=6).map(|n| seen(n, target(n), 2, None)).collect());
    hover_at(cx, win, "load-chart-users", 0.5);
    assert_eq!(label(cx, win, "load-chart-tip"), "3s: target 2, active 2");
    let chart = bounds_of(cx, win, "load-chart-users");
    let dots: Vec<f32> = cx
        .update_window(win, |_, w, cx| {
            let (scale, ring) = (w.scale_factor(), cx.theme().background);
            whole_quads(w)
                .into_iter()
                .filter(|q| q.border_widths.left.0 > 0. && q.border_color == ring)
                .map(|q| (q.bounds.origin.y.0 + q.bounds.size.height.0 / 2.) / scale)
                .collect()
        })
        .unwrap();
    let [dot] = dots[..] else {
        panic!("one hover dot: {dots:?}")
    };
    assert!(dot > chart.center().y.as_f32(), "2 of 20 users sits low");
}

#[gpui_kit::test]
fn the_latency_ticks_leave_room_for_their_labels(cx: &mut TestAppContext) {
    let win = host(cx, (1..=6).map(|n| seen(n, 4, 3, Some(8.0))).collect());
    let chart = bounds_of(cx, win, "load-chart-p95");
    let mut lines: Vec<f32> = cx
        .update_window(win, |_, w, cx| {
            let (scale, grid) = (w.scale_factor(), cx.theme().chart_grid);
            w.painted_quads()
                .into_iter()
                .filter(|q| q.background.as_solid() == Some(grid))
                .map(|q| (q.bounds.origin.y.0 + q.bounds.size.height.0 / 2.) / scale)
                .filter(|y| (chart.top().as_f32() - 1. ..chart.bottom().as_f32()).contains(y))
                .collect()
        })
        .unwrap();
    lines.sort_by(f32::total_cmp);
    lines.dedup();
    assert!(lines.len() >= 2, "a middle tick: {lines:?}");
    // One label sits above its line and the next below, so a gap holds two of them.
    for pair in lines.windows(2) {
        assert!(pair[1] - pair[0] >= 26., "{lines:?}");
    }
}
