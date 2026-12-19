//! The runner tab's Load test mode: the toggle, the inputs writing the model, and Start.

use crate::support;

use apinata_app::load_model::{LoadBound, LoadModel, LoadState};
use apinata_core::ItemPath;
use apinata_core::LoadLimits;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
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
        "load-ramp",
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
}
