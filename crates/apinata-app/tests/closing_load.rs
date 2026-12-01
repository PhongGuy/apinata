//! A running load test holds the window's close behind the stop prompt, and only one load
//! test runs at a time across the app.

use crate::support;

use apinata_app::load_model::{LoadBound, LoadModel, LoadState};
use apinata_core::{ItemPath, TagFilter};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

fn long_load(cx: &mut TestAppContext, s: &Started) -> Entity<LoadModel> {
    let tab =
        s.ws.update(cx, |w, cx| w.open_runner(&s.root, ItemPath::root(), cx))
            .expect("a runner tab");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("run-mode-load", cx))
        .unwrap();
    frame(cx, s.win);
    let m = s
        .shell
        .read_with(cx, |v, cx| v.tab_area().read(cx).runner(tab).cloned())
        .expect("a runner view")
        .read_with(cx, |v, _| v.load_model().cloned())
        .expect("a scope tab has a load model");
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Duration(Duration::from_secs(60)), cx);
        m.set_delay_ms(50, cx);
        assert!(m.start(TagFilter::default(), false, cx));
    });
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Running { .. }))
    });
    m
}

fn running(cx: &mut TestAppContext) -> (Started, Entity<LoadModel>) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = long_load(cx, &s);
    std::mem::forget((server, col));
    (s, m)
}

#[gpui_kit::test]
fn closing_with_a_load_in_flight_asks_first(cx: &mut TestAppContext) {
    let (s, m) = running(cx);
    assert!(!VisualTestContext::from_window(s.win, cx).simulate_close());
    assert!(confirm_open(cx));
    answer_confirm(cx, "confirm-cancel");
    assert!(m.read_with(cx, |m, _| m.is_running()), "the load goes on");
    m.update(cx, |m, cx| m.cancel(cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
}

#[gpui_kit::test]
fn stop_and_close_cancels_the_load(cx: &mut TestAppContext) {
    let (s, m) = running(cx);
    assert!(!VisualTestContext::from_window(s.win, cx).simulate_close());
    answer_confirm(cx, "confirm-stop");
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
}

#[gpui_kit::test]
fn a_second_load_cannot_start_while_one_runs(cx: &mut TestAppContext) {
    let (s, m) = running(cx);
    let (ws, root) = (s.ws.clone(), s.root.clone());
    let other = cx.new(|_| LoadModel::new(ws, root, ItemPath::root()));
    assert!(!other.update(cx, |o, cx| o.start(TagFilter::default(), false, cx)));
    assert!(other.read_with(cx, |o, _| matches!(o.state(), LoadState::Idle)));
    assert!(!cx.update(|cx| LoadModel::slot_free(cx)));
    m.update(cx, |m, cx| m.cancel(cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert!(cx.update(|cx| LoadModel::slot_free(cx)));
    other.update(cx, |o, cx| o.set_bound(LoadBound::Iterations(1), cx));
    assert!(other.update(cx, |o, cx| o.start(TagFilter::default(), false, cx)));
    wait_real(cx, |cx| other.read_with(cx, |o, _| !o.is_running()));
}
