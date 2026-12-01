//! The load panel's model: a local load run from plan to report, live ticks, cancel and drop.

use crate::support;

use apinata_app::load_model::{LoadBound, LoadModel, LoadState};
use apinata_app::workspace::Workspace;
use apinata_core::{LoadStop, TagFilter};
use gpui_kit::{AppContext, Entity, TestAppContext};
use std::path::Path;
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

pub(crate) fn load(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
    root: &Path,
) -> Entity<LoadModel> {
    let (ws, root) = (ws.clone(), root.to_path_buf());
    cx.new(|_| LoadModel::new(ws, root, ip("")))
}

pub(crate) fn start(cx: &mut TestAppContext, m: &Entity<LoadModel>) {
    assert!(m.update(cx, |m, cx| m.start(TagFilter::default(), false, cx)));
}

pub(crate) fn finished(cx: &mut TestAppContext, m: &Entity<LoadModel>) -> LoadState {
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    m.read_with(cx, |m, _| m.state().clone())
}

#[gpui_kit::test]
fn a_local_load_run_ends_with_the_cli_report(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| {
        m.set_users(3, cx);
        m.set_bound(LoadBound::Iterations(12), cx);
    });
    start(cx, &m);
    let LoadState::Finished(report) = finished(cx, &m) else {
        panic!("not finished")
    };
    assert_eq!(report.counts.sent, 12);
    assert_eq!(report.counts.passed, 12);
    assert!(matches!(report.stop, LoadStop::Completed));
    assert!(report.to_text().contains("closed model"));
    assert_eq!(served(cx, &server).len(), 12);
}

#[gpui_kit::test]
fn ticks_update_the_live_snapshot(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| {
        m.set_users(2, cx);
        m.set_bound(LoadBound::Duration(Duration::from_secs(4)), cx);
        m.set_delay_ms(20, cx);
    });
    start(cx, &m);
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Running { snapshot: Some(s), .. } if s.counts.sent > 0))
    });
    assert!(matches!(finished(cx, &m), LoadState::Finished(_)));
}

#[gpui_kit::test]
fn cancel_ends_with_a_partial_report(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| {
        m.set_users(2, cx);
        m.set_bound(LoadBound::Duration(Duration::from_secs(60)), cx);
        m.set_delay_ms(20, cx);
    });
    start(cx, &m);
    wait_real(cx, |cx| !served(cx, &server).is_empty());
    m.update(cx, |m, cx| m.cancel(cx));
    assert!(m.read_with(cx, |m, _| matches!(
        m.state(),
        LoadState::Stopping { .. } | LoadState::Finished(_)
    )));
    let LoadState::Finished(report) = finished(cx, &m) else {
        panic!("not finished")
    };
    assert!(matches!(report.stop, LoadStop::Cancelled));
    assert!(report.counts.sent > 0);
}

#[gpui_kit::test]
fn dropping_the_model_stops_the_users(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| {
        m.set_users(2, cx);
        m.set_bound(LoadBound::Duration(Duration::from_secs(60)), cx);
        m.set_delay_ms(20, cx);
    });
    start(cx, &m);
    wait_real(cx, |cx| !served(cx, &server).is_empty());
    cx.update(|_| drop(m));
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(500));
    let after = served(cx, &server).len();
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(served(cx, &server).len(), after);
}

#[gpui_kit::test]
fn a_bad_user_count_fails_with_cores_message(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| m.set_users(0, cx));
    start(cx, &m);
    let LoadState::Failed(why) = finished(cx, &m) else {
        panic!("not failed")
    };
    assert!(why.contains('0'), "{why}");
    assert!(served(cx, &server).is_empty());
}
