//! The runner tab's Load test mode: the users, bound, profile, delay and remote hosts inputs,
//! a line saying what the profile will do, Start and Cancel, the live figures of a run, its
//! figures over time, its final report, and the message of a run that could not start.

use std::time::Duration;

use apinata_core::{LoadCounts, LoadReport, LoadSnapshot, LoadStop, ProfileKind};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardItem, Entity, Role, ScrollHandle, SharedString, Subscription,
    TestSupportExt as _, Window, div, relative,
};

use crate::hidden_tokens::HiddenTokens as _;
use crate::load_chart::latency_ms;
use crate::load_figures::LoadFigures;
use crate::load_model::{
    HOLD, LoadBound, LoadModel, LoadState, ProfileFields, RAMP_UP, SPIKE_AT, SPIKE_FOR,
};
use crate::runner_export::{ExportWhat, save_export};
use crate::runner_model::RunnerModel;
use crate::runner_view::{RunnerView, option_label, option_row, option_slot};
use crate::scroll_follow::{FocusFollow, Followed};
use crate::style;
use crate::ui;
use crate::ui::LockButton as _;
use crate::ui::{RingRoom as _, RingSides, SolidRing as _};

const HOSTS_PLACEHOLDER: &str = "Hosts reached only by redirect or script, e.g. api.example.com";
// What a switch to a bound kind uses while its field holds no number.
const DEFAULT_SECONDS: u64 = 30;
const DEFAULT_ITERATIONS: u64 = 100;
// Start's hover text while another model holds the app's one load run.
const LOAD_BUSY: &str = "Another load test is running";
// An empty limit field judges nothing.
const LIMIT_PLACEHOLDER: &str = "None";
// An empty spike or peak field takes core's default.
const AUTO_PLACEHOLDER: &str = "Auto";
// The picker's profiles in order, each with its segment's text and id.
const PROFILES: [(ProfileKind, &str, &str); 4] = [
    (ProfileKind::Fixed, "Fixed", "load-profile-fixed"),
    (ProfileKind::RampUp, "Ramp-up", "load-profile-ramp-up"),
    (ProfileKind::Spike, "Spike", "load-profile-spike"),
    (ProfileKind::Peak, "Peak", "load-profile-peak"),
];

/// What the load panel keeps between frames: its text inputs, the figures over time and the
/// scroll position. Made on first render, since the inputs and figures need a window.
pub(crate) struct LoadInputs {
    users: Entity<InputState>,
    duration: Entity<InputState>,
    iterations: Entity<InputState>,
    ramp: Entity<InputState>,
    base_users: Entity<InputState>,
    spike_at: Entity<InputState>,
    spike_for: Entity<InputState>,
    rise: Entity<InputState>,
    hold: Entity<InputState>,
    fall: Entity<InputState>,
    delay: Entity<InputState>,
    hosts: Entity<InputState>,
    max_p95: Entity<InputState>,
    max_p99: Entity<InputState>,
    max_avg: Entity<InputState>,
    max_error: Entity<InputState>,
    min_rps: Entity<InputState>,
    figures: Entity<LoadFigures>,
    scroll: ScrollHandle,
    // Brings a control that Tab reaches below the fold into view.
    follow: FocusFollow,
    _subs: Vec<Subscription>,
}

// A whole number typed as digits only; anything else is not a number.
fn number(text: &str) -> Option<u64> {
    let text = text.trim();
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

// An optional field's text: `Some(None)` when empty clears the value, `Some(Some(n))` sets it,
// and `None` for text that is no number leaves the model as it was.
fn optional_number(text: &str) -> Option<Option<u64>> {
    if text.trim().is_empty() {
        return Some(None);
    }
    number(text).map(Some)
}

// As `optional_number`, but a limit of 0 is refused like any other bad text.
fn latency_limit(text: &str) -> Option<Option<u64>> {
    optional_number(text).filter(|&n| n != Some(0))
}

// Writes a seconds field's text to the profile field `slot` picks.
fn edit_secs(
    m: &mut LoadModel,
    text: &str,
    slot: fn(&mut ProfileFields) -> &mut Option<Duration>,
    cx: &mut Context<LoadModel>,
) {
    if let Some(n) = optional_number(text) {
        m.edit_profile(|f| *slot(f) = n.map(Duration::from_secs), cx);
    }
}

fn percent_limit(text: &str) -> Option<Option<f64>> {
    decimal_limit(text, |v| (0.0..=100.0).contains(&v))
}

fn rps_limit(text: &str) -> Option<Option<f64>> {
    decimal_limit(text, |v| v > 0.0)
}

// A decimal limit field: empty clears, a finite number `in_range` accepts sets.
fn decimal_limit(text: &str, in_range: fn(f64) -> bool) -> Option<Option<f64>> {
    let text = text.trim();
    if text.is_empty() {
        return Some(None);
    }
    let v: f64 = text.parse().ok()?;
    (v.is_finite() && in_range(v)).then_some(Some(v))
}

// An optional field's seed text: empty while it holds no value.
fn optional_text<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

impl LoadInputs {
    /// Inputs seeded from `model`, each edit written straight to it; a field that does not
    /// hold a number leaves the model as it was. The figures follow the model from here on.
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
        let fields = m.profile_fields();
        let secs = |d: Option<Duration>| (optional_text(d.map(|d| d.as_secs())), AUTO_PLACEHOLDER);
        let texts = [
            (m.users().to_string(), "10"),
            (seconds.to_string(), "30"),
            (count.to_string(), "100"),
            (m.ramp_up().as_secs().to_string(), "0"),
            (optional_text(fields.base_users), AUTO_PLACEHOLDER),
            secs(fields.spike_at),
            secs(fields.spike_for),
            secs(fields.rise),
            secs(fields.hold),
            secs(fields.fall),
            (m.delay_ms().to_string(), "0"),
            (m.remote_hosts().to_owned(), HOSTS_PLACEHOLDER),
            (optional_text(m.max_p95_ms()), LIMIT_PLACEHOLDER),
            (optional_text(m.max_p99_ms()), LIMIT_PLACEHOLDER),
            (optional_text(m.max_avg_ms()), LIMIT_PLACEHOLDER),
            (optional_text(m.max_error_pct()), LIMIT_PLACEHOLDER),
            (optional_text(m.min_rps()), LIMIT_PLACEHOLDER),
        ];
        let [
            users,
            duration,
            iterations,
            ramp,
            base_users,
            spike_at,
            spike_for,
            rise,
            hold,
            fall,
            delay,
            hosts,
            max_p95,
            max_p99,
            max_avg,
            max_error,
            min_rps,
        ] = texts.map(|(text, hint)| {
            crate::hidden_tokens::input(window, cx, |s| s.placeholder(hint).default_value(text))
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
        let focus = FocusFollow::default();
        let figures = cx.new(|cx| {
            let mut figures = LoadFigures::new(window, cx);
            figures.set_follow(focus.clone());
            figures
        });
        // Listing the points can recompute the plan, so it happens once per change to the model
        // and never while drawing.
        let follow = figures.update(cx, |figures, cx| {
            show_figures(figures, model, cx);
            cx.observe(model, |figures, model, cx| {
                show_figures(figures, &model, cx)
            })
        });
        let subs = vec![
            follow,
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
                &base_users,
                |m, t, cx| {
                    let n = optional_number(t).map(|n| n.map(usize::try_from).transpose());
                    if let Some(Ok(n)) = n {
                        m.edit_profile(|f| f.base_users = n, cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &spike_at,
                |m, t, cx| edit_secs(m, t, |f| &mut f.spike_at, cx),
                window,
                cx,
            ),
            watch(
                &spike_for,
                |m, t, cx| edit_secs(m, t, |f| &mut f.spike_for, cx),
                window,
                cx,
            ),
            watch(
                &rise,
                |m, t, cx| edit_secs(m, t, |f| &mut f.rise, cx),
                window,
                cx,
            ),
            watch(
                &hold,
                |m, t, cx| edit_secs(m, t, |f| &mut f.hold, cx),
                window,
                cx,
            ),
            watch(
                &fall,
                |m, t, cx| edit_secs(m, t, |f| &mut f.fall, cx),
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
            watch(
                &max_p95,
                |m, t, cx| {
                    if let Some(v) = latency_limit(t) {
                        m.set_max_p95_ms(v, cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &max_p99,
                |m, t, cx| {
                    if let Some(v) = latency_limit(t) {
                        m.set_max_p99_ms(v, cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &max_avg,
                |m, t, cx| {
                    if let Some(v) = latency_limit(t) {
                        m.set_max_avg_ms(v, cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &max_error,
                |m, t, cx| {
                    if let Some(v) = percent_limit(t) {
                        m.set_max_error_pct(v, cx);
                    }
                },
                window,
                cx,
            ),
            watch(
                &min_rps,
                |m, t, cx| {
                    if let Some(v) = rps_limit(t) {
                        m.set_min_rps(v, cx);
                    }
                },
                window,
                cx,
            ),
        ];
        LoadInputs {
            users,
            duration,
            iterations,
            ramp,
            base_users,
            spike_at,
            spike_for,
            rise,
            hold,
            fall,
            delay,
            hosts,
            max_p95,
            max_p99,
            max_avg,
            max_error,
            min_rps,
            figures,
            scroll: ScrollHandle::new(),
            follow: focus,
            _subs: subs,
        }
    }
}

fn show_figures(
    figures: &mut LoadFigures,
    model: &Entity<LoadModel>,
    cx: &mut Context<LoadFigures>,
) {
    let m = model.read(cx);
    let (points, cut) = (m.figures(), m.figures_cut());
    figures.set(points, cut, cx);
}

// Plain text that a screen reader reads out.
fn spoken(
    id: &'static str,
    text: impl Into<SharedString>,
) -> impl IntoElement + ParentElement + StatefulInteractiveElement + Styled {
    let text = text.into();
    div()
        .id(id)
        .test_support()
        .role(Role::Label)
        .aria_label(text.clone())
        // Screen readers name a `Label` node by its value.
        .aria_value(text)
}

/// The Start row over a scrolling body: the inputs in the runner's option columns with a preview
/// line under the profile's, a failed start's message, the live strip, a finished run's
/// headline, the figures over time and the report. Start narrows by the runner's tags and
/// tests-only switch.
pub(crate) fn panel(
    load: &Entity<LoadModel>,
    runner: &Entity<RunnerModel>,
    inputs: &LoadInputs,
    cx: &App,
) -> AnyElement {
    let m = load.read(cx);
    let followed = |id: &'static str, control: AnyElement| {
        let id = SharedString::from(format!("{id}-follow"));
        Followed::new(id, &inputs.follow, control)
    };
    // One option slot: the label is both the caption beside the input and its accessible name.
    let field = |state: &Entity<InputState>,
                 id: &'static str,
                 label_id: &'static str,
                 label: &'static str| {
        let input = ui::padded_input(
            Input::new(state)
                .hidden_tokens()
                .unmarked_badge(id, state, cx)
                .id(id)
                .aria_label(label)
                .w(style::FORM_INPUT_WIDTH)
                .bg(ui::field_fill(false, cx)),
            state,
        );
        let input = followed(id, input.into_any_element());
        option_slot(Some(option_label(label_id, label, cx)), input)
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
        field(
            &inputs.duration,
            "load-duration",
            "load-duration-label",
            "Duration (s)",
        )
    } else {
        field(
            &inputs.iterations,
            "load-iterations",
            "load-iterations-label",
            "Iterations",
        )
    };
    let picker = {
        let load = load.clone();
        // A profile without a segment selects none, so the picker never names a wrong one.
        let picked = (PROFILES.iter())
            .position(|(kind, ..)| *kind == m.profile())
            .unwrap_or(PROFILES.len());
        div()
            .id("load-profile-group")
            .test_support()
            .role(Role::Group)
            .aria_label("Profile")
            .child(
                ui::segmented(
                    "load-profile",
                    PROFILES.map(|(_, text, _)| text),
                    picked,
                    move |ix, _, cx| {
                        if let Some((kind, ..)) = PROFILES.get(*ix) {
                            load.update(cx, |m, cx| m.set_profile(*kind, cx));
                        }
                    },
                )
                .ids(PROFILES.map(|(.., id)| id)),
            )
    };
    let base_users = || {
        field(
            &inputs.base_users,
            "load-base-users",
            "load-base-users-label",
            "Base users",
        )
    };
    let profile_fields = match m.profile() {
        ProfileKind::RampUp => vec![field(&inputs.ramp, "load-ramp", "load-ramp-label", RAMP_UP)],
        ProfileKind::Spike => vec![
            base_users(),
            field(
                &inputs.spike_at,
                "load-spike-at",
                "load-spike-at-label",
                SPIKE_AT,
            ),
            field(
                &inputs.spike_for,
                "load-spike-for",
                "load-spike-for-label",
                SPIKE_FOR,
            ),
        ],
        ProfileKind::Peak => vec![
            base_users(),
            field(&inputs.rise, "load-rise", "load-rise-label", RAMP_UP),
            field(&inputs.hold, "load-hold", "load-hold-label", HOLD),
            field(
                &inputs.fall,
                "load-fall",
                "load-fall-label",
                "Ramp-down (s)",
            ),
        ],
        _ => Vec::new(),
    };
    // Cancel takes Start's place at once, planning included. Each ignores the second click of a
    // double click, which would undo what the first one did.
    let action = if m.is_running() {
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
            .on_click(move |event, _, cx| {
                if event.click_count() < 2 {
                    load.update(cx, |m, cx| m.cancel(cx));
                }
            })
    } else {
        let (load, runner) = (load.clone(), runner.clone());
        // Another model holding the app's one load run locks Start and says why on hover.
        let busy = !LoadModel::slot_free(cx);
        Button::new("load-start")
            .solid_ring(cx)
            .primary()
            .min_w(style::SEND_SLOT_WIDTH)
            .label("Start load test")
            .lock_filled(busy, cx)
            .when(busy, |b| b.tooltip(LOAD_BUSY))
            .on_click(move |event, _, cx| {
                if event.click_count() >= 2 {
                    return;
                }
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
                .role(Role::Alert)
                .aria_label(why.clone())
                .whitespace_normal()
                .text_color(cx.theme().danger)
                .child(why.clone()),
        ),
        _ => None,
    };
    let preview = m.preview();
    // A failed start already shows the refusal, so the preview does not repeat it.
    let repeated = matches!((m.state(), &preview), (LoadState::Failed(why), Err(p)) if why == p);
    let preview = (!repeated).then(|| {
        let (text, colour) = match preview {
            Ok(text) => (text, cx.theme().muted_foreground),
            Err(why) => (why, cx.theme().danger),
        };
        spoken("load-preview", text.clone())
            .w_full()
            .whitespace_normal()
            .text_color(colour)
            .child(text)
    });
    let (headline_row, report) = finished(m, runner, &inputs.follow, cx).unzip();
    let body = v_flex()
        .id("load-body")
        .test_support()
        .flex_1()
        .min_h_0()
        // An input's focus ring paints outside its box, where this clip would cut it. The left
        // side grows outward, so the inputs stay in line with the switch above.
        .ring_outset(RingSides::LEFT)
        .py(style::FOCUS_RING_ROOM)
        .pr(style::SCROLLBAR_GUTTER)
        .overflow_y_scroll()
        .track_scroll(&inputs.scroll)
        .gap_2()
        .child(
            option_row()
                .child(field(
                    &inputs.users,
                    "load-users",
                    "load-users-label",
                    "Users",
                ))
                .child(option_slot(
                    Some(option_label("load-bound-label", "Ends after", cx)),
                    followed("load-bound", bound_kind.into_any_element()),
                ))
                .child(limit),
        )
        .child(
            option_row()
                .child(option_slot(
                    Some(option_label("load-profile-label", "Profile", cx)),
                    followed("load-profile", picker.into_any_element()),
                ))
                .child(field(
                    &inputs.delay,
                    "load-delay",
                    "load-delay-label",
                    "Delay (ms)",
                )),
        )
        .when(!profile_fields.is_empty(), |panel| {
            panel.child(option_row().children(profile_fields))
        })
        .children(preview)
        .child(option_row().child(field(
            &inputs.hosts,
            "load-hosts",
            "load-hosts-label",
            "Remote hosts",
        )))
        .child(
            option_row()
                .child(field(
                    &inputs.max_p95,
                    "load-max-p95",
                    "load-max-p95-label",
                    "Max p95 (ms)",
                ))
                .child(field(
                    &inputs.max_p99,
                    "load-max-p99",
                    "load-max-p99-label",
                    "Max p99 (ms)",
                ))
                .child(field(
                    &inputs.max_avg,
                    "load-max-avg",
                    "load-max-avg-label",
                    "Max avg (ms)",
                ))
                .child(field(
                    &inputs.max_error,
                    "load-max-error-rate",
                    "load-max-error-rate-label",
                    "Max errors (%)",
                ))
                .child(field(
                    &inputs.min_rps,
                    "load-min-rps",
                    "load-min-rps-label",
                    "Min rps",
                )),
        )
        .children(error)
        .children(live(m, cx))
        .children(headline_row)
        // In one place in every state: an element is known by its path of ids, so moving the
        // figures would drop the keyboard focus on them when the run ends.
        .child(div().w_full().flex_none().child(inputs.figures.clone()))
        .children(report)
        .child(inputs.follow.watch(&inputs.scroll));
    v_flex()
        .id("load-panel")
        .test_support()
        .w_full()
        .flex_1()
        .min_h_0()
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
            v_flex()
                .relative()
                .w_full()
                .flex_1()
                .min_h_0()
                .child(body)
                .children(ui::scroll_bar_y("load-scrollbar", &inputs.scroll)),
        )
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
            ..
        }
        | LoadState::Stopping {
            snapshot,
            users,
            bound,
            ..
        } => (snapshot.as_ref(), *users, bound),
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
        // Not a live region: the figures change several times a second.
        spoken("load-live", text.clone())
            .flex()
            .flex_col()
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
    format!("{:.1}", latency_ms(d))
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

/// The headline's ending for a run judged against limits, and whether they all held:
/// "limits met", or "limits failed:" and the labels of those breached.
fn limits_suffix(r: &LoadReport) -> Option<(String, bool)> {
    if r.limits.is_empty() {
        return None;
    }
    let failed: Vec<&str> = r
        .limits
        .iter()
        .filter(|v| !v.passed)
        .map(|v| v.metric.label())
        .collect();
    Some(if failed.is_empty() {
        (" \u{b7} limits met".to_owned(), true)
    } else {
        (
            format!(" \u{b7} limits failed: {}", failed.join(", ")),
            false,
        )
    })
}

// A finished run's two parts, which the figures sit between: the headline with Copy and Export
// JSON, and the report exactly as the CLI prints it.
fn finished(
    m: &LoadModel,
    runner: &Entity<RunnerModel>,
    follow: &FocusFollow,
    cx: &App,
) -> Option<(AnyElement, AnyElement)> {
    let LoadState::Finished(report) = m.state() else {
        return None;
    };
    let text = report.to_text();
    let headline = headline(report);
    let suffix = limits_suffix(report);
    let label = match &suffix {
        Some((end, _)) => format!("{headline}{end}"),
        None => headline.clone(),
    };
    // The verdict on the limits reads in the success or danger colour after the base line.
    let verdict = suffix.map(|(end, met)| {
        let colour = if met {
            cx.theme().success
        } else {
            cx.theme().danger
        };
        div().text_color(colour).child(end)
    });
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
    let headline_row = h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            spoken("load-headline", label)
                .flex_1()
                .whitespace_normal()
                .child(h_flex().flex_wrap().child(headline).children(verdict)),
        )
        .child(Followed::new("load-copy-follow", follow, copy))
        .child(Followed::new("load-export-json-follow", follow, export));
    let report = spoken("load-report", text.clone())
        .w_full()
        .flex_none()
        .overflow_x_scroll()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(cx.theme().mono_font_size)
        .child(text);
    Some((headline_row.into_any_element(), report.into_any_element()))
}

#[cfg(test)]
mod tests {
    use super::{latency_limit, optional_number, percent_limit, rps_limit};

    #[test]
    fn an_empty_field_clears_and_a_bad_one_changes_nothing() {
        assert_eq!(optional_number(" "), Some(None));
        assert_eq!(optional_number(" 0 "), Some(Some(0)));
        for bad in ["soon", "1.5", "-3"] {
            assert_eq!(optional_number(bad), None, "{bad}");
        }
        assert_eq!(latency_limit(""), Some(None));
        assert_eq!(latency_limit(" 300 "), Some(Some(300)));
        for bad in ["fast", "0", "1.5", "-3"] {
            assert_eq!(latency_limit(bad), None, "{bad}");
        }
        assert_eq!(percent_limit(""), Some(None));
        assert_eq!(percent_limit("2.5"), Some(Some(2.5)));
        assert_eq!(percent_limit("0"), Some(Some(0.0)));
        assert_eq!(percent_limit("100"), Some(Some(100.0)));
        for bad in ["150", "-1", "NaN", "inf", "lots"] {
            assert_eq!(percent_limit(bad), None, "{bad}");
        }
        assert_eq!(rps_limit(""), Some(None));
        assert_eq!(rps_limit("40"), Some(Some(40.0)));
        for bad in ["0", "-2", "NaN", "inf", "fast"] {
            assert_eq!(rps_limit(bad), None, "{bad}");
        }
    }
}
