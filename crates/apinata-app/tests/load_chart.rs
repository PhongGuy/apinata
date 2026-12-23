//! The load chart: its data, and the elements that draw and name it.

use crate::support;

use apinata_app::load_chart::{ChartPoint, Seen, charts, p95_summary, users_summary, users_text};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, IntoElement, ParentElement as _, Render, Role,
    Styled as _, TestAppContext, Window, WindowOptions, div,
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
    let win = host(cx, (1..=5).map(|n| seen(n, 4, 3, Some(8.0))).collect());
    cx.update_window(win, |_, w, cx| w.hover("load-chart-users", cx))
        .unwrap();
    frame(cx, win);
    frame(cx, win);
    assert_eq!(label(cx, win, "load-chart-tip"), "3s: target 4, active 3");
}

#[gpui_kit::test]
fn hovering_the_latency_chart_names_the_p95_and_its_unit(cx: &mut TestAppContext) {
    let win = host(cx, (1..=5).map(|n| seen(n, 4, 3, Some(12.1437))).collect());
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
    let win = host(cx, (1..=5).map(|n| seen(n, 4, 3, p95(n))).collect());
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
    let win = host(cx, (1..=5).map(planned).collect());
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
