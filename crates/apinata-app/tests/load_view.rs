//! The runner tab's Load test mode: the toggle, the inputs writing the model, and Start.

use crate::support;

use apinata_app::load_model::{LoadBound, LoadModel, LoadState};
use apinata_core::ItemPath;
use apinata_core::LoadLimits;
use apinata_core::ProfileKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Role, TestAppContext};
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

pub(crate) fn load_tab_and_runner(
    cx: &mut TestAppContext,
    s: &Started,
) -> (
    Entity<LoadModel>,
    Entity<apinata_app::runner_model::RunnerModel>,
) {
    let tab =
        s.ws.update(cx, |w, cx| w.open_runner(&s.root, ItemPath::root(), cx))
            .expect("a runner tab");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("run-mode-load", cx))
        .unwrap();
    frame(cx, s.win);
    let view = s
        .shell
        .read_with(cx, |v, cx| v.tab_area().read(cx).runner(tab).cloned())
        .expect("a runner view");
    view.read_with(cx, |v, _| {
        (
            v.load_model()
                .cloned()
                .expect("a scope tab has a load model"),
            v.model().clone(),
        )
    })
}

pub(crate) fn load_tab(cx: &mut TestAppContext, s: &Started) -> Entity<LoadModel> {
    load_tab_and_runner(cx, s).0
}

fn pick(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn a_selection_tab_has_no_load_mode(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    s.ws.update(cx, |w, cx| {
        w.open_runner_items(&s.root, vec![ItemPath::new("a.yml").unwrap()], cx)
    });
    frame(cx, s.win);
    assert!(present(cx, s.win, "run-start"));
    assert!(!present(cx, s.win, "run-mode"));
}

#[gpui_kit::test]
fn load_mode_swaps_the_run_options_for_the_load_inputs(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    load_tab(cx, &s);
    for id in [
        "load-users",
        "load-duration",
        "load-profile-fixed",
        "load-delay",
        "load-hosts",
        "load-start",
    ] {
        assert!(present(cx, s.win, id), "{id}");
    }
    assert!(!present(cx, s.win, "run-start"));
    assert!(!present(cx, s.win, "run-parallel"));
    cx.update_window(s.win, |_, w, cx| w.click("run-mode-run", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(present(cx, s.win, "run-start"));
    assert!(!present(cx, s.win, "load-start"));
}

#[gpui_kit::test]
fn the_inputs_write_the_model(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    pick(cx, &s, "load-profile-ramp-up");
    replace_input(cx, s.win, None, "load-users", "7");
    replace_input(cx, s.win, None, "load-duration", "45");
    replace_input(cx, s.win, None, "load-ramp", "5");
    replace_input(cx, s.win, None, "load-hosts", "api.example.com");
    frame(cx, s.win);
    m.read_with(cx, |m, _| {
        assert_eq!(m.users(), 7);
        assert_eq!(m.bound(), &LoadBound::Duration(Duration::from_secs(45)));
        assert_eq!(m.ramp_up(), Duration::from_secs(5));
        assert_eq!(m.remote_hosts(), "api.example.com");
    });
    cx.update_window(s.win, |_, w, cx| w.click("load-bound-iterations", cx))
        .unwrap();
    frame(cx, s.win);
    replace_input(cx, s.win, None, "load-iterations", "12");
    frame(cx, s.win);
    assert_eq!(
        m.read_with(cx, |m, _| m.bound().clone()),
        LoadBound::Iterations(12)
    );
    replace_input(cx, s.win, None, "load-users", "many");
    frame(cx, s.win);
    assert_eq!(m.read_with(cx, |m, _| m.users()), 7);
}

#[gpui_kit::test]
fn start_runs_a_local_load_test(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let (m, runner) = load_tab_and_runner(cx, &s);
    // Runner-only options never reach a load run: core would refuse a parallel plan.
    runner.update(cx, |r, cx| r.set_parallel(4, cx));
    m.update(cx, |m, cx| {
        m.set_users(2, cx);
        m.set_bound(LoadBound::Iterations(4), cx);
    });
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("load-start", cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_)))
    });
    assert_eq!(served(cx, &server).len(), 4);
}

#[gpui_kit::test]
fn a_failed_start_shows_cores_message(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    m.update(cx, |m, cx| m.set_users(0, cx));
    cx.update_window(s.win, |_, w, cx| w.click("load-start", cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Failed(_)))
    });
    frame(cx, s.win);
    assert!(present(cx, s.win, "load-error"));
}

// The element's accessibility label, which the load panel sets to its shown text.
fn element_text(cx: &mut TestAppContext, s: &Started, id: &'static str) -> String {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
    .unwrap_or_else(|| panic!("no label for {id}"))
}

// A plain text element is spoken only as a `Label` node, which is named by its value.
fn assert_spoken(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let text = w.find(id);
        assert_eq!(text.role(), Some(Role::Label), "{id}");
        assert_eq!(text.value(), text.label(), "{id}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_live_strip_shows_figures_and_cancel_stops(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    m.update(cx, |m, cx| {
        m.set_users(2, cx);
        m.set_bound(LoadBound::Duration(Duration::from_secs(60)), cx);
        m.set_delay_ms(20, cx);
    });
    cx.update_window(s.win, |_, w, cx| w.click("load-start", cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            matches!(
                m.state(),
                LoadState::Running {
                    snapshot: Some(_),
                    ..
                }
            )
        })
    });
    frame(cx, s.win);
    assert!(present(cx, s.win, "load-progress"));
    assert!(!present(cx, s.win, "load-start"));
    let live = element_text(cx, &s, "load-live");
    assert!(live.contains("/2 users"), "{live}");
    assert!(live.contains("p95"), "{live}");
    assert_spoken(cx, &s, "load-live");
    cx.update_window(s.win, |_, w, cx| w.click("load-cancel", cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_)))
    });
    frame(cx, s.win);
    assert!(element_text(cx, &s, "load-headline").contains("stopped: cancelled"));
}

#[gpui_kit::test]
fn the_report_is_the_cli_text(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Iterations(3), cx);
    });
    cx.update_window(s.win, |_, w, cx| w.click("load-start", cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_)))
    });
    frame(cx, s.win);
    let expected = m.read_with(cx, |m, _| match m.state() {
        LoadState::Finished(r) => r.to_text(),
        other => panic!("{other:?}"),
    });
    assert_eq!(
        element_text(cx, &s, "load-report").trim_end(),
        expected.trim_end()
    );
    assert_spoken(cx, &s, "load-headline");
    assert_spoken(cx, &s, "load-report");
    assert!(present(cx, s.win, "load-copy"));
    assert!(present(cx, s.win, "load-export-json"));
}

// Start's lock follows the app's one load slot even when another window takes or frees it,
// with no input to this tab in between.
#[gpui_kit::test]
fn the_start_lock_follows_the_slot_held_elsewhere(cx: &mut TestAppContext) {
    use apinata_app::load_model::LoadSlot;
    use std::cell::Cell;
    use std::rc::Rc;
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_runner(&s.root, ItemPath::root(), cx))
            .expect("a runner tab");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("run-mode-load", cx))
        .unwrap();
    frame(cx, s.win);
    let start_disabled = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, _| {
            w.find("load-start").disabled() == Some(true)
        })
        .unwrap()
    };
    assert!(!start_disabled(cx));
    let view = s
        .shell
        .read_with(cx, |v, cx| v.tab_area().read(cx).runner(tab).cloned())
        .expect("a runner view");
    let notified = Rc::new(Cell::new(0));
    let seen = notified.clone();
    let _watch = cx.update(|cx| cx.observe(&view, move |_, _| seen.set(seen.get() + 1)));
    // A holder in another window is any entity but this tab's load model.
    let elsewhere = s.ws.entity_id();
    cx.update(|cx| cx.set_global(LoadSlot(Some(elsewhere))));
    frame(cx, s.win);
    assert!(
        notified.get() > 0,
        "the runner view never redrew for the slot"
    );
    assert!(start_disabled(cx));
    cx.update(|cx| cx.set_global(LoadSlot(None)));
    frame(cx, s.win);
    assert!(!start_disabled(cx));
}

#[gpui_kit::test]
fn the_limit_inputs_write_the_model(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    for id in [
        "load-max-p95",
        "load-max-p99",
        "load-max-avg",
        "load-max-error-rate",
        "load-min-rps",
    ] {
        assert!(present(cx, s.win, id), "{id}");
    }
    replace_input(cx, s.win, None, "load-max-p95", "300");
    replace_input(cx, s.win, None, "load-max-p99", "500");
    replace_input(cx, s.win, None, "load-max-avg", "120");
    replace_input(cx, s.win, None, "load-max-error-rate", "2.5");
    replace_input(cx, s.win, None, "load-min-rps", "40");
    frame(cx, s.win);
    let ms = Duration::from_millis;
    m.read_with(cx, |m, _| {
        assert_eq!(
            (m.max_p95_ms(), m.max_p99_ms(), m.max_avg_ms()),
            (Some(300), Some(500), Some(120))
        );
        assert_eq!((m.max_error_pct(), m.min_rps()), (Some(2.5), Some(40.0)));
        assert_eq!(
            m.limits(),
            LoadLimits::new()
                .max_p95(ms(300))
                .max_p99(ms(500))
                .max_mean(ms(120))
                .max_error_rate(0.025)
                .min_rps(40.0)
        );
    });
    replace_input(cx, s.win, None, "load-max-p95", "");
    frame(cx, s.win);
    assert_eq!(m.read_with(cx, |m, _| m.max_p95_ms()), None);
}

#[gpui_kit::test]
fn the_headline_says_whether_the_limits_held(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Iterations(2), cx);
        m.set_max_p95_ms(Some(60_000), cx);
    });
    cx.update_window(s.win, |_, w, cx| w.click("load-start", cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_)))
    });
    frame(cx, s.win);
    let met = element_text(cx, &s, "load-headline");
    assert!(met.ends_with(" \u{b7} limits met"), "{met}");
    // No local mock completes a million requests per second.
    m.update(cx, |m, cx| m.set_min_rps(Some(1_000_000.0), cx));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("load-start", cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(
            cx,
            |m, _| matches!(m.state(), LoadState::Finished(r) if r.limits.len() == 2),
        )
    });
    frame(cx, s.win);
    let failed = element_text(cx, &s, "load-headline");
    assert!(failed.ends_with(" \u{b7} limits failed: rps"), "{failed}");
}

#[gpui_kit::test]
fn the_load_inputs_mark_hidden_characters(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    load_tab(cx, &s);
    pick(cx, &s, "load-profile-ramp-up");
    for id in [
        "load-users",
        "load-duration",
        "load-ramp",
        "load-delay",
        "load-hosts",
        "load-max-p95",
        "load-max-p99",
        "load-max-avg",
        "load-max-error-rate",
        "load-min-rps",
    ] {
        assert_marks_hidden(cx, s.win, id);
    }
    for (profile, ids) in [
        (
            "load-profile-spike",
            ["load-base-users", "load-spike-at", "load-spike-for"],
        ),
        ("load-profile-peak", ["load-rise", "load-hold", "load-fall"]),
    ] {
        pick(cx, &s, profile);
        for id in ids {
            assert_marks_hidden(cx, s.win, id);
        }
    }
}

#[gpui_kit::test]
fn each_profile_shows_its_own_named_fields(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    load_tab(cx, &s);
    let all: [(&'static str, &str); 7] = [
        ("load-ramp", "Ramp-up (s)"),
        ("load-base-users", "Base users"),
        ("load-spike-at", "Spike at (s)"),
        ("load-spike-for", "Spike for (s)"),
        ("load-rise", "Ramp-up (s)"),
        ("load-hold", "Hold (s)"),
        ("load-fall", "Ramp-down (s)"),
    ];
    let shown: [(&'static str, &[&str]); 4] = [
        ("load-profile-fixed", &[]),
        ("load-profile-ramp-up", &["load-ramp"]),
        (
            "load-profile-spike",
            &["load-base-users", "load-spike-at", "load-spike-for"],
        ),
        (
            "load-profile-peak",
            &["load-base-users", "load-rise", "load-hold", "load-fall"],
        ),
    ];
    for (profile, fields) in shown {
        pick(cx, &s, profile);
        for (id, name) in all {
            assert_eq!(
                present(cx, s.win, id),
                fields.contains(&id),
                "{profile}: {id}"
            );
            if fields.contains(&id) {
                assert_eq!(element_text(cx, &s, id), name);
            }
        }
    }
    assert_eq!(element_text(cx, &s, "load-profile-group"), "Profile");
    assert_eq!(element_text(cx, &s, "load-users"), "Users");
}

#[gpui_kit::test]
fn the_profile_fields_write_the_model_and_clear_to_auto(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    pick(cx, &s, "load-profile-spike");
    replace_input(cx, s.win, None, "load-base-users", "0");
    replace_input(cx, s.win, None, "load-spike-at", "4");
    replace_input(cx, s.win, None, "load-spike-for", "2");
    pick(cx, &s, "load-profile-peak");
    replace_input(cx, s.win, None, "load-rise", "5");
    replace_input(cx, s.win, None, "load-hold", "6");
    replace_input(cx, s.win, None, "load-fall", "7");
    frame(cx, s.win);
    let secs = |n| Some(Duration::from_secs(n));
    m.read_with(cx, |m, _| {
        let f = m.profile_fields();
        assert_eq!(f.base_users, Some(0));
        assert_eq!((f.spike_at, f.spike_for), (secs(4), secs(2)));
        assert_eq!((f.rise, f.hold, f.fall), (secs(5), secs(6), secs(7)));
    });
    replace_input(cx, s.win, None, "load-hold", "soon");
    frame(cx, s.win);
    assert_eq!(m.read_with(cx, |m, _| m.profile_fields().hold), secs(6));
    replace_input(cx, s.win, None, "load-hold", "");
    frame(cx, s.win);
    assert_eq!(m.read_with(cx, |m, _| m.profile_fields().hold), None);
}

#[gpui_kit::test]
fn the_arrow_keys_pick_a_profile(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    tab_to(cx, s.win, "load-profile-fixed");
    press_key(cx, s.win, "right");
    press_key(cx, s.win, "right");
    assert_eq!(m.read_with(cx, |m, _| m.profile()), ProfileKind::Spike);
    assert!(holds_focus(cx, s.win, "load-profile-spike"));
    press_key(cx, s.win, "left");
    assert_eq!(m.read_with(cx, |m, _| m.profile()), ProfileKind::RampUp);
}

#[gpui_kit::test]
fn the_preview_says_what_will_run_or_why_not(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    load_tab(cx, &s);
    assert_eq!(element_text(cx, &s, "load-preview"), "10 users until 30s");
    pick(cx, &s, "load-profile-spike");
    assert_eq!(
        element_text(cx, &s, "load-preview"),
        "1 user for 10s, then 10 users for 5s, then 1 user until 30s"
    );
    let wrong = "the profile lasts 70s, longer than the duration 30s";
    replace_input(cx, s.win, None, "load-spike-for", "60");
    frame(cx, s.win);
    assert_eq!(element_text(cx, &s, "load-preview"), wrong);
    pick(cx, &s, "load-start");
    assert_eq!(element_text(cx, &s, "load-error"), wrong);
    assert!(
        !present(cx, s.win, "load-preview"),
        "the message shows once"
    );
}

#[gpui_kit::test]
fn the_ramp_up_field_shapes_the_run(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    pick(cx, &s, "load-profile-ramp-up");
    replace_input(cx, s.win, None, "load-ramp", "5");
    frame(cx, s.win);
    assert_eq!(
        element_text(cx, &s, "load-preview"),
        "Rise from 0 to 10 users over 5s, then 10 users until 30s"
    );
    let ramp = m.read_with(cx, |m, _| m.options().shape().ramp_up);
    assert_eq!(ramp, Duration::from_secs(5));
}

// A label without a role gets no accessibility node, and a `Label` node is named by its value.
#[gpui_kit::test]
fn the_picker_preview_and_refusal_reach_assistive_tech(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    let role = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(s.win, |_, w, _| w.find(id).role())
            .unwrap()
    };
    assert_eq!(role(cx, "load-profile-group"), Some(Role::Group));
    assert_eq!(role(cx, "load-preview"), Some(Role::Label));
    let spoken = cx
        .update_window(s.win, |_, w, _| {
            w.find("load-preview").value().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(spoken.as_deref(), Some("10 users until 30s"));
    m.update(cx, |m, cx| m.set_users(0, cx));
    frame(cx, s.win);
    pick(cx, &s, "load-start");
    assert_eq!(role(cx, "load-error"), Some(Role::Alert));
}

#[gpui_kit::test]
fn a_profile_run_draws_live_and_ends_as_a_table(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    assert_eq!(
        element_text(cx, &s, "load-chart-users"),
        "Users over time to 30s: target up to 10",
        "the plan is drawn before the run"
    );
    m.update(cx, |m, cx| {
        m.set_users(4, cx);
        m.set_bound(LoadBound::Duration(Duration::from_secs(5)), cx);
        m.set_delay_ms(20, cx);
        m.set_profile(ProfileKind::Peak, cx);
    });
    frame(cx, s.win);
    pick(cx, &s, "load-start");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.points().is_empty()));
    assert!(m.read_with(cx, |m, _| m.is_running()));
    let live = element_text(cx, &s, "load-chart-users");
    assert!(
        live.starts_with("Users over time to 5s: target up to 4, active up to "),
        "{live}"
    );
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_)))
    });
    frame(cx, s.win);
    assert!(present(cx, s.win, "load-chart-users"));
    assert!(element_text(cx, &s, "load-report").contains("Per stage:"));
    tab_to(cx, s.win, "load-figures-table");
    press_key(cx, s.win, "enter");
    let row = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            let row = w.within("load-points").find(("row", 0usize));
            row.label().unwrap_or_default().to_owned()
        })
        .unwrap();
    assert!(
        row.starts_with("1s: target ") && row.contains(", active "),
        "{row}"
    );
}

#[gpui_kit::test]
fn focus_on_the_figures_survives_the_end_of_a_run(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Duration(Duration::from_secs(60)), cx);
        m.set_delay_ms(20, cx);
    });
    frame(cx, s.win);
    pick(cx, &s, "load-start");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.points().is_empty()));
    let focused = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.find("load-figures-table").focused()
        })
        .unwrap()
    };
    tab_to(cx, s.win, "load-figures-table");
    assert!(m.read_with(cx, |m, _| m.is_running()));
    m.update(cx, |m, cx| m.cancel(cx));
    assert_eq!(focused(cx), Some(true), "while stopping");
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_)))
    });
    frame(cx, s.win);
    assert_eq!(focused(cx), Some(true), "after the end");
    press_key(cx, s.win, "enter");
    assert!(present(cx, s.win, "load-points"));
}

#[gpui_kit::test]
fn a_short_window_scrolls_below_the_start_row(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    load_tab(cx, &s);
    let chart = bounds_of(cx, s.win, "load-chart-users").size.height;
    cx.simulate_window_resize(
        s.win,
        gpui_kit::size(gpui_kit::px(640.), gpui_kit::px(480.)),
    );
    pick(cx, &s, "load-profile-peak");
    frame(cx, s.win);
    assert!(present(cx, s.win, "load-scrollbar"));
    let start = bounds_of(cx, s.win, "load-start");
    let body = bounds_of(cx, s.win, "load-body");
    assert!(
        start.bottom() <= body.top(),
        "Start sits above what scrolls"
    );
    let shrunk = bounds_of(cx, s.win, "load-chart-users").size.height;
    assert_eq!(shrunk, chart, "the chart scrolls instead of shrinking");
    let visible = cx
        .update_window(s.win, |_, w, _| w.find("load-start").visible())
        .unwrap();
    assert!(visible);
}

fn shrink(cx: &mut TestAppContext, s: &Started) {
    cx.simulate_window_resize(
        s.win,
        gpui_kit::size(gpui_kit::px(640.), gpui_kit::px(480.)),
    );
    frame(cx, s.win);
}

// Whether `id` lies wholly inside the part of the load body that shows.
fn in_view(cx: &mut TestAppContext, s: &Started, id: &'static str) -> bool {
    let body = bounds_of(cx, s.win, "load-body");
    let at = bounds_of(cx, s.win, id);
    at.top() >= body.top() && at.bottom() <= body.bottom()
}

#[gpui_kit::test]
fn tab_brings_every_load_control_into_view(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    load_tab(cx, &s);
    shrink(cx, &s);
    pick(cx, &s, "load-profile-peak");
    for id in ["load-min-rps", "load-figures-chart"] {
        assert!(!in_view(cx, &s, id), "{id} starts below the fold");
    }
    for id in [
        "load-users",
        "load-bound-duration",
        "load-duration",
        "load-profile-peak",
        "load-delay",
        "load-base-users",
        "load-rise",
        "load-hold",
        "load-fall",
        "load-hosts",
        "load-max-p95",
        "load-max-p99",
        "load-max-avg",
        "load-max-error-rate",
        "load-min-rps",
        "load-figures-chart",
    ] {
        tab_to(cx, s.win, id);
        assert!(in_view(cx, &s, id), "{id}");
    }
    press_key(cx, s.win, "right");
    assert!(in_view(cx, &s, "load-figures-table"));
    tab_to(cx, s.win, "table");
    assert!(in_view(cx, &s, "load-points"));
    tab_to(cx, s.win, "load-users");
    assert!(in_view(cx, &s, "load-users"), "back to the top");
}

#[gpui_kit::test]
fn tab_brings_the_report_buttons_into_view(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Iterations(2), cx);
    });
    shrink(cx, &s);
    pick(cx, &s, "load-start");
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_)))
    });
    frame(cx, s.win);
    for id in ["load-copy", "load-export-json"] {
        assert!(!in_view(cx, &s, id), "{id} starts below the fold");
    }
    for id in ["load-copy", "load-export-json"] {
        tab_to(cx, s.win, id);
        assert!(in_view(cx, &s, id), "{id}");
    }
}

#[gpui_kit::test]
fn cancel_shows_while_the_hosts_are_confirmed(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://127.0.0.1:9", "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    m.update(cx, |m, cx| m.set_remote_hosts("api.example.com".into(), cx));
    pick(cx, &s, "load-start");
    wait_real(cx, confirm_open);
    frame(cx, s.win);
    assert!(m.read_with(cx, |m, _| matches!(m.state(), LoadState::Confirming)));
    assert!(present(cx, s.win, "load-cancel"));
    assert!(!present(cx, s.win, "load-start"));
    answer_confirm(cx, "load-confirm-cancel");
    frame(cx, s.win);
    assert!(present(cx, s.win, "load-start"));
}
