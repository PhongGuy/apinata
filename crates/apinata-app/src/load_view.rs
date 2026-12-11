//! The runner tab's Load test mode: the users, bound, ramp-up, delay and remote hosts inputs,
//! Start and Cancel, the live figures of a run, its final report, and the message of a run
//! that could not start.

use std::time::Duration;

use apinata_core::{LoadCounts, LoadReport, LoadSnapshot, LoadStop};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Entity, Subscription, TestSupportExt as _, Window, div,
    relative,
};

use crate::load_model::{LoadBound, LoadModel, LoadState};
use crate::runner_export::{ExportWhat, save_export};
use crate::runner_model::RunnerModel;
use crate::runner_view::{RunnerView, option_label, option_row, option_slot};
use crate::style;
use crate::ui;
use crate::ui::LockButton as _;
use crate::ui::SolidRing as _;

const HOSTS_PLACEHOLDER: &str = "Hosts reached only by redirect or script, e.g. api.example.com";
// What a switch to a bound kind uses while its field holds no number.
const DEFAULT_SECONDS: u64 = 30;
const DEFAULT_ITERATIONS: u64 = 100;
// Start's hover text while another model holds the app's one load run.
const LOAD_BUSY: &str = "Another load test is running";

/// The load panel's text inputs, made on first render since they need a window.
pub(crate) struct LoadInputs {
    users: Entity<InputState>,
    duration: Entity<InputState>,
    iterations: Entity<InputState>,
    ramp: Entity<InputState>,
    delay: Entity<InputState>,
    hosts: Entity<InputState>,
    _subs: [Subscription; 6],
}

// A whole number typed as digits only; anything else is not a number.
fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

impl LoadInputs {
    /// Inputs seeded from `model`, each edit written straight to it; a field that does not
    /// hold a number leaves the model as it was.
    pub(crate) fn new(
        model: &Entity<LoadModel>,
        window: &mut Window,
        cx: &mut Context<RunnerView>,
    ) -> Self {
        let m = model.read(cx);
        let (seconds, count) = match m.bound() {
            LoadBound::Duration(d) => (d.as_secs(), DEFAULT_ITERATIONS),
            LoadBound::Iterations(n) => (DEFAULT_SECONDS, *n),
        };
        let texts = [
            (m.users().to_string(), "10"),
            (seconds.to_string(), "30"),
            (count.to_string(), "100"),
            (m.ramp_up().as_secs().to_string(), "0"),
            (m.delay_ms().to_string(), "0"),
            (m.remote_hosts().to_owned(), HOSTS_PLACEHOLDER),
        ];
        let [users, duration, iterations, ramp, delay, hosts] = texts.map(|(text, hint)| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .default_value(text)
            })
        });
        let watch = |input: &Entity<InputState>,
                     push: fn(&mut LoadModel, &str, &mut Context<LoadModel>),
                     window: &mut Window,
                     cx: &mut Context<RunnerView>| {
            let model = model.clone();
            cx.subscribe_in(input, window, move |_, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    model.update(cx, |m, cx| push(m, &text, cx));
                }
            })
        };
        let subs = [
            watch(
                &users,
                |m, t, cx| {
                    if let Some(n) = number(t).and_then(|n| usize::try_from(n).ok()) {
                        m.set_users(n, cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &duration,
                |m, t, cx| {
                    if let Some(s) = number(t) {
                        m.set_bound(LoadBound::Duration(Duration::from_secs(s)), cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &iterations,
                |m, t, cx| {
                    if let Some(n) = number(t) {
                        m.set_bound(LoadBound::Iterations(n), cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &ramp,
                |m, t, cx| {
                    if let Some(s) = number(t) {
                        m.set_ramp_up(Duration::from_secs(s), cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &delay,
                |m, t, cx| {
                    if let Some(ms) = number(t) {
                        m.set_delay_ms(ms, cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &hosts,
                |m, t, cx| m.set_remote_hosts(t.to_owned(), cx),
                window,
                cx,
            ),
        ];
        LoadInputs {
            users,
            duration,
            iterations,
            ramp,
            delay,
            hosts,
            _subs: subs,
        }
    }
}

/// The Start row, then the inputs in the runner's option columns, then a failed start's
/// message. Start narrows by the runner's tags and tests-only switch.
pub(crate) fn panel(
    load: &Entity<LoadModel>,
    runner: &Entity<RunnerModel>,
    inputs: &LoadInputs,
    cx: &App,
) -> AnyElement {
    let m = load.read(cx);
    let field = |state: &Entity<InputState>, id: &'static str| {
        ui::padded_input(
            Input::new(state)
                .id(id)
                .w(style::FORM_INPUT_WIDTH)
                .bg(ui::field_fill(false, cx)),
            state,
        )
    };
    let by_time = matches!(m.bound(), LoadBound::Duration(_));
    // A switch of kind takes the number already in that kind's field.
    let bound_kind = {
        let (load, duration, iterations) = (
            load.clone(),
            inputs.duration.clone(),
            inputs.iterations.clone(),
        );
        ui::segmented(
            "load-bound",
            ["Duration", "Iterations"],
            usize::from(!by_time),
            move |ix, _, cx| {
                let bound = if *ix == 0 {
                    let s = number(&duration.read(cx).value()).unwrap_or(DEFAULT_SECONDS);
                    LoadBound::Duration(Duration::from_secs(s))
                } else {
                    let n = number(&iterations.read(cx).value()).unwrap_or(DEFAULT_ITERATIONS);
                    LoadBound::Iterations(n)
                };
                load.update(cx, |m, cx| m.set_bound(bound, cx));
            },
        )
        .ids(["load-bound-duration", "load-bound-iterations"])
    };
    let limit = if by_time {
        option_slot(
            Some(option_label("load-duration-label", "Duration (s)", cx)),
            field(&inputs.duration, "load-duration"),
        )
    } else {
        option_slot(
            Some(option_label("load-iterations-label", "Iterations", cx)),
            field(&inputs.iterations, "load-iterations"),
        )
    };
    // Start gives way to Cancel once the users are running.
    let action = if matches!(
        m.state(),
        LoadState::Running { .. } | LoadState::Stopping { .. }
    ) {
        let stopping = matches!(m.state(), LoadState::Stopping { .. });
        let load = load.clone();
        Button::new("load-cancel")
            .solid_ring(cx)
            .min_w(style::SEND_SLOT_WIDTH)
            .label(if stopping {
                "Stopping\u{2026}"
            } else {
                "Cancel"
            })
            .lock(stopping, cx)
            .on_click(move |_, _, cx| load.update(cx, |m, cx| m.cancel(cx)))
    } else {
        let (load, runner) = (load.clone(), runner.clone());
        // Another model holding the app's one load run locks Start and says why on hover.
        let busy = !m.is_running() && !LoadModel::slot_free(cx);
        Button::new("load-start")
            .solid_ring(cx)
            .primary()
            .min_w(style::SEND_SLOT_WIDTH)
            .label("Start load test")
            .lock_filled(m.is_running() || busy, cx)
            .when(busy, |b| b.tooltip(LOAD_BUSY))
            .on_click(move |_, _, cx| {
                let r = runner.read(cx);
                let (filter, tests_only) = (r.tag_filter(), r.tests_only());
                load.update(cx, |m, cx| {
                    m.start(filter, tests_only, cx);
                });
            })
    };
    let error = match m.state() {
        LoadState::Failed(why) => Some(
            div()
                .id("load-error")
                .test_support()
                .aria_label(why.clone())
                .whitespace_normal()
                .text_color(cx.theme().danger)
                .child(why.clone()),
        ),
        _ => None,
    };
    v_flex()
        .id("load-panel")
        .test_support()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .id("load-actions")
                .test_support()
                .w_full()
                .flex_none()
                .justify_end()
                .child(action),
        )
        .child(
            option_row()
                .child(option_slot(
                    Some(option_label("load-users-label", "Users", cx)),
                    field(&inputs.users, "load-users"),
                ))
                .child(option_slot(
                    Some(option_label("load-bound-label", "Ends after", cx)),
                    bound_kind,
                ))
                .child(limit),
        )
        .child(
            option_row()
                .child(option_slot(
                    Some(option_label("load-ramp-label", "Ramp-up (s)", cx)),
                    field(&inputs.ramp, "load-ramp"),
                ))
                .child(option_slot(
                    Some(option_label("load-delay-label", "Delay (ms)", cx)),
                    field(&inputs.delay, "load-delay"),
                )),
        )
        .child(option_row().child(option_slot(
            Some(option_label("load-hosts-label", "Remote hosts", cx)),
            field(&inputs.hosts, "load-hosts"),
        )))
        .children(error)
        .children(live(m, cx))
        .children(finished(m, runner, cx))
        .into_any_element()
}

// The live strip of a running or stopping run: a bar of how far it is toward its bound over
// one line of figures.
fn live(m: &LoadModel, cx: &App) -> Option<AnyElement> {
    let (snapshot, users, bound) = match m.state() {
        LoadState::Running {
            snapshot,
            users,
            bound,
        } => (snapshot.as_ref(), *users, bound),
        LoadState::Stopping { snapshot } => (snapshot.as_ref(), m.users(), m.bound()),
        _ => return None,
    };
    let done = snapshot.map_or(0.0, |s| progress(s, bound, m.plan_requests()));
    let text = live_text(snapshot, users);
    let bar = div()
        .id("load-progress")
        .test_support()
        .w_full()
        .h_1()
        .rounded_full()
        .bg(cx.theme().muted)
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(relative(done))
                .bg(cx.theme().primary),
        );
    Some(
        v_flex()
            .id("load-live")
            .test_support()
            .aria_label(text.clone())
            .w_full()
            .gap_1()
            .child(bar)
            .child(div().whitespace_normal().child(text))
            .into_any_element(),
    )
}

/// How far a run is toward its bound, from 0 to 1: elapsed time against a duration, or
/// requests sent against every iteration's requests.
fn progress(s: &LoadSnapshot, bound: &LoadBound, plan_requests: usize) -> f32 {
    let share = match bound {
        LoadBound::Duration(d) if d.is_zero() => 1.0,
        LoadBound::Duration(d) => s.elapsed.as_secs_f64() / d.as_secs_f64(),
        LoadBound::Iterations(n) => {
            let all = n.saturating_mul(plan_requests as u64);
            if all == 0 {
                0.0
            } else {
                s.counts.sent as f64 / all as f64
            }
        }
    };
    share.clamp(0.0, 1.0) as f32
}

fn live_text(snapshot: Option<&LoadSnapshot>, users: usize) -> String {
    let Some(s) = snapshot else {
        return format!("Starting {users} users\u{2026}");
    };
    let l = &s.latency;
    format!(
        "{}/{users} users \u{b7} {} sent \u{b7} {:.1}/s \u{b7} {:.1}% errors \u{b7} \
         p50 {} ms \u{b7} p95 {} ms \u{b7} p99 {} ms",
        s.active_users,
        s.counts.sent,
        per_second(&s.counts, s.elapsed),
        error_percent(&s.counts),
        ms(l.p50),
        ms(l.p95),
        ms(l.p99),
    )
}

// Requests that reached a verdict per second; interrupted ones are left out.
fn per_second(c: &LoadCounts, elapsed: Duration) -> f64 {
    let secs = elapsed.as_secs_f64();
    if secs == 0.0 {
        0.0
    } else {
        c.completed() as f64 / secs
    }
}

fn error_percent(c: &LoadCounts) -> f64 {
    c.error_rate() * 100.0
}

fn ms(d: Duration) -> String {
    format!("{:.1}", d.as_micros() as f64 / 1000.0)
}

/// The one line over a finished run's report: requests, rate, error rate and p95, then why it
/// stopped when it did not run to its bound.
fn headline(r: &LoadReport) -> String {
    let mut text = format!(
        "{} requests \u{b7} {:.1}/s \u{b7} {:.1}% errors \u{b7} p95 {} ms",
        r.counts.sent,
        r.requests_per_second(),
        error_percent(&r.counts),
        ms(r.latency.p95),
    );
    match &r.stop {
        LoadStop::Completed => {}
        LoadStop::Cancelled => text.push_str(" \u{b7} stopped: cancelled"),
        LoadStop::HostRefused { host } => {
            text.push_str(&format!(" \u{b7} stopped: host refused {host}"));
        }
        LoadStop::CaptureListener { port } => {
            text.push_str(&format!(" \u{b7} stopped: capture listener on port {port}"));
        }
        _ => text.push_str(" \u{b7} stopped"),
    }
    text
}

// A finished run: the headline, Copy and Export JSON, then the report exactly as the CLI
// prints it.
fn finished(m: &LoadModel, runner: &Entity<RunnerModel>, cx: &App) -> Option<AnyElement> {
    let LoadState::Finished(report) = m.state() else {
        return None;
    };
    let text = report.to_text();
    let headline = headline(report);
    let copy = {
        let text = text.clone();
        Button::new("load-copy")
            .solid_ring(cx)
            .label("Copy")
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
            })
    };
    let export = {
        let (report, runner) = (report.clone(), runner.clone());
        Button::new("load-export-json")
            .solid_ring(cx)
            .label("Export JSON")
            .on_click(move |_, window, cx| {
                let root = runner.read(cx).root().to_path_buf();
                let report = report.clone();
                let what = ExportWhat {
                    file_name: "load-report.json",
                    prompt: "export the load report",
                    failure: "Could not export the load report",
                };
                save_export(&root, what, move || report.to_json(), window, cx);
            })
    };
    Some(
        v_flex()
            .id("load-result")
            .test_support()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id("load-headline")
                            .test_support()
                            .aria_label(headline.clone())
                            .flex_1()
                            .whitespace_normal()
                            .child(headline),
                    )
                    .child(copy)
                    .child(export),
            )
            .child(
                div()
                    .id("load-report")
                    .test_support()
                    .aria_label(text.clone())
                    .w_full()
                    .overflow_x_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .child(text),
            )
            .into_any_element(),
    )
}
