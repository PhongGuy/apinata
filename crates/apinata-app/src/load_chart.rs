//! The load test chart: the planned target and the measured active users over one time axis,
//! with p95 latency below, and the sentences that name both for assistive tech.

use std::time::Duration;

use apinata_core::load_secs;

use gpui_kit::component::chart::{AreaChart, LineChart};
use gpui_kit::component::plot::AxisLabelPlacement;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Hsla, Role, SharedString, TestSupportExt as _, div, transparent_black,
};

use crate::style;

// Labels along the time axis, from the first bucket to the last.
const TIME_LABELS: usize = 5;

/// One bucket of a run: the planned target at its end and, once closed, what was measured.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartPoint {
    /// When the bucket ends, after the run began.
    pub end: Duration,
    /// The users the profile wants at that time.
    pub target: usize,
    /// What the run measured in the bucket; `None` while it is only planned.
    pub seen: Option<Seen>,
}

/// What a run measured in one closed bucket.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    /// The users running at the bucket's end.
    pub active: usize,
    /// Requests that completed in the bucket.
    pub sent: u64,
    /// The share of them that failed, in percent.
    pub error_pct: f64,
    /// The p95 latency of the bucket's replies in milliseconds; `None` when there were none.
    pub p95_ms: Option<f64>,
}

/// A latency in milliseconds, for every figure the load panel shows.
pub(crate) fn latency_ms(d: Duration) -> f64 {
    // Whole microseconds first: seconds times 1000 can drift across a rounding edge.
    d.as_micros() as f64 / 1000.0
}

/// "1 user" or "4 users".
pub fn users_text(n: usize) -> String {
    match n {
        1 => "1 user".to_owned(),
        n => format!("{n} users"),
    }
}

/// The users chart in one sentence: its time span, the highest target and, once a bucket has
/// closed, the most users that were active.
pub fn users_summary(points: &[ChartPoint]) -> String {
    let target = points.iter().map(|p| p.target).max().unwrap_or(0);
    let mut text = format!(
        "Users over time to {}: target up to {target}",
        end_text(points)
    );
    if let Some(active) = measured(points).map(|s| s.active).max() {
        text.push_str(&format!(", active up to {active}"));
    }
    text
}

/// The latency chart in one sentence: its time span and the highest p95. `None` when no bucket
/// had a reply.
pub fn p95_summary(points: &[ChartPoint]) -> Option<String> {
    let highest = measured(points).filter_map(|s| s.p95_ms).reduce(f64::max)?;
    Some(format!(
        "p95 latency over time to {}: highest {highest:.1} ms",
        end_text(points)
    ))
}

fn measured(points: &[ChartPoint]) -> impl Iterator<Item = &Seen> {
    points.iter().filter_map(|p| p.seen.as_ref())
}

fn end_text(points: &[ChartPoint]) -> String {
    load_secs(points.last().map_or(Duration::ZERO, |p| p.end))
}

// A point with its time label made once, since the charts ask for it on every pass.
#[derive(Clone)]
struct Row {
    label: SharedString,
    target: usize,
    active: Option<usize>,
    p95: Option<f64>,
}

impl Row {
    fn new(point: &ChartPoint) -> Self {
        Self {
            label: load_secs(point.end).into(),
            target: point.target,
            active: point.seen.as_ref().map(|s| s.active),
            p95: point.seen.as_ref().and_then(|s| s.p95_ms),
        }
    }

    fn users_tip(&self) -> SharedString {
        let mut text = format!("{}: target {}", self.label, self.target);
        if let Some(active) = self.active {
            text.push_str(&format!(", active {active}"));
        }
        text.into()
    }

    fn p95_tip(&self) -> SharedString {
        match self.p95 {
            Some(ms) => format!("{}: p95 latency {ms:.1} ms", self.label),
            None => format!("{}: no replies", self.label),
        }
        .into()
    }
}

// Whether a series has exactly one value to draw. A line needs two, so this one gets a dot.
fn is_lone(values: impl IntoIterator<Item = Option<f64>>) -> bool {
    values.into_iter().flatten().take(2).count() == 1
}

// The users axis ends on a multiple of its four steps, so every tick is a whole user.
fn user_axis_top(most: usize) -> usize {
    most.max(1).next_multiple_of(4)
}

/// The legend, the users chart and, once a bucket had a reply, the latency chart. Both span
/// the same width, so a time sits at the same x in each.
pub fn charts(points: &[ChartPoint], cx: &App) -> AnyElement {
    let rows: Vec<Row> = points.iter().map(Row::new).collect();
    let closed: Vec<Row> = points
        .iter()
        .zip(&rows)
        .take_while(|(p, _)| p.seen.is_some())
        .map(|(_, row)| row.clone())
        .collect();
    let latency = p95_summary(points).map(|name| p95_chart(closed.clone(), rows.len(), name, cx));
    v_flex()
        .w_full()
        .gap_2()
        .child(legend(cx))
        .child(users_chart(points, rows, closed, cx))
        .children(latency)
        .into_any_element()
}

// The colour key. It has no role on purpose: the chart's spoken summary already names both series.
fn legend(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let entry = |colour: Hsla, word: &'static str| {
        h_flex()
            .gap_1()
            .items_center()
            .child(div().size(style::DOT).flex_none().bg(colour))
            .child(word)
    };
    h_flex()
        .id("load-chart-legend")
        .test_support()
        .aria_label("Target, Active")
        .gap_3()
        .text_size(style::TEXT_SMALL)
        .child(entry(theme.chart_2, "Target"))
        .child(entry(theme.chart_1, "Active"))
}

// Two charts of the same geometry on top of each other: the target as a filled step, the
// active users as a line over it. Only the lower one answers the mouse.
fn users_chart(
    points: &[ChartPoint],
    rows: Vec<Row>,
    closed: Vec<Row>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let most = points
        .iter()
        .map(|p| p.target.max(p.seen.as_ref().map_or(0, |s| s.active)))
        .max()
        .unwrap_or(0);
    let (n, top) = (rows.len(), user_axis_top(most) as f64);
    let target = if is_lone(rows.iter().map(|r| Some(r.target as f64))) {
        lone_target(rows, top, cx).into_any_element()
    } else {
        AreaChart::new(rows)
            .x(|r: &Row| r.label.clone())
            .y(|r: &Row| r.target as f64)
            .stroke(theme.chart_2)
            .fill(theme.chart_2.opacity(0.25))
            .step_after()
            .y_domain(0., top)
            .y_padding(0., 0.)
            .y_axis(true)
            .y_axis_label_placement(AxisLabelPlacement::Inside)
            .point_count(n)
            .x_tick_count(TIME_LABELS)
            .appear(false)
            .tooltip_content(|r: &Row, _, _| tip("load-chart-tip", r.users_tip()))
            .into_any_element()
    };
    let lone_active = is_lone(closed.iter().map(|r| r.active.map(|n| n as f64)));
    // The x axis stays on, without labels: turning it off would change the plot's height.
    let mut active = LineChart::new(closed)
        .x(|r: &Row| r.label.clone())
        .y(|r: &Row| r.active.map_or(f64::NAN, |n| n as f64))
        .stroke(theme.chart_1)
        .linear()
        .y_domain(0., top)
        .y_padding(0., 0.)
        .grid(false)
        .point_count(n)
        .x_tick_count(0)
        .interactive(false)
        .appear(false);
    if lone_active {
        active = active.dot();
    }
    div()
        .id("load-chart-users")
        .test_support()
        .role(Role::Image)
        .aria_label(users_summary(points))
        .relative()
        .w_full()
        .h(style::LOAD_CHART_HEIGHT)
        .child(layer("load-chart-target", target))
        .child(layer("load-chart-active", active))
}

// An area over one point has no width, so a run of one bucket shows its target as a dot. The
// dashed line keeps the level in view where the active users' dot covers it.
fn lone_target(rows: Vec<Row>, top: f64, cx: &App) -> impl IntoElement + use<> {
    let level = rows.first().map_or(0., |r| r.target as f64);
    LineChart::new(rows)
        .x(|r: &Row| r.label.clone())
        .y(|r: &Row| r.target as f64)
        .stroke(cx.theme().chart_2)
        .dot()
        .reference_line(level)
        .y_domain(0., top)
        .y_padding(0., 0.)
        .y_axis(true)
        .y_axis_label_placement(AxisLabelPlacement::Inside)
        .x_tick_count(TIME_LABELS)
        .appear(false)
        .tooltip_content(|r: &Row, _, _| tip("load-chart-tip", r.users_tip()))
}

// The kit shows no tip where a line has no value, so an unseen line that puts such a bucket at
// zero answers the mouse. Both start at zero and share their highest value, so they line up.
fn p95_chart(closed: Vec<Row>, n: usize, name: String, cx: &App) -> impl IntoElement + use<> {
    let hover = LineChart::new(closed.clone())
        .x(|r: &Row| r.label.clone())
        .y(|r: &Row| r.p95.unwrap_or(0.))
        .stroke(transparent_black())
        .linear()
        .y_padding(0., 0.)
        .grid(false)
        .point_count(n)
        .x_tick_count(0)
        .appear(false)
        .tooltip_content(|r: &Row, _, _| tip("load-chart-p95-tip", r.p95_tip()));
    let lone = is_lone(closed.iter().map(|r| r.p95));
    let mut line = LineChart::new(closed)
        .x(|r: &Row| r.label.clone())
        .y(|r: &Row| r.p95.unwrap_or(f64::NAN))
        .stroke(cx.theme().chart_3)
        .linear()
        .y_padding(0., 0.)
        .y_axis(true)
        .y_axis_label_placement(AxisLabelPlacement::Inside)
        .y_tick_format(|ms| format!("{ms:.1}"))
        .point_count(n)
        .x_tick_count(TIME_LABELS)
        .interactive(false)
        .appear(false);
    if lone {
        line = line.dot();
    }
    v_flex()
        .w_full()
        .gap_1()
        .child(div().text_size(style::TEXT_SMALL).child("p95 (ms)"))
        .child(
            div()
                .id("load-chart-p95")
                .test_support()
                .role(Role::Image)
                .aria_label(name)
                .relative()
                .w_full()
                .h(style::LOAD_P95_HEIGHT)
                .child(div().absolute().inset_0().child(line))
                .child(div().absolute().inset_0().child(hover)),
        )
}

fn layer(id: &'static str, chart: impl IntoElement) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .absolute()
        .inset_0()
        .child(chart)
}

fn tip(id: &'static str, text: SharedString) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::{is_lone, latency_ms};
    use std::time::Duration;

    #[test]
    fn a_latency_keeps_its_whole_microseconds() {
        let text = |us| format!("{:.1}", latency_ms(Duration::from_micros(us)));
        for us in (50..20_000).step_by(100) {
            assert_eq!(text(us), format!("{:.1}", us as f64 / 1000.0), "{us} us");
        }
    }

    #[test]
    fn only_a_series_with_exactly_one_value_is_lone() {
        assert!(is_lone([Some(4.)]));
        assert!(is_lone([None, Some(8.), None]), "gaps do not count");
        assert!(!is_lone([None, None]));
        assert!(!is_lone([]));
        assert!(!is_lone([Some(4.), None, Some(4.)]), "a line joins these");
    }
}
