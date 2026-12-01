//! The runner tab's Load test mode: the users, bound, ramp-up, delay and remote hosts inputs,
//! the Start button, and the message of a run that could not start.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, Subscription, TestSupportExt as _, Window, div};

use crate::load_model::{LoadBound, LoadModel, LoadState};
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
    let start = {
        let (load, runner) = (load.clone(), runner.clone());
        Button::new("load-start")
            .solid_ring(cx)
            .primary()
            .min_w(style::SEND_SLOT_WIDTH)
            .label("Start load test")
            .lock_filled(m.is_running(), cx)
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
                .child(start),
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
        .into_any_element()
}
