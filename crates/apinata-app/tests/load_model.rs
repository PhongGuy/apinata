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

#[gpui_kit::test]
fn a_host_found_after_the_token_fetch_asks_for_remote_hosts(cx: &mut TestAppContext) {
    // The token names the request's host, so only the check after the fetch can see it.
    http_ready(cx);
    let body = serde_json::json!({"access_token": "api.remote.test", "token_type": "Bearer"});
    let server = mock_server(cx, ResponseTemplate::new(200).set_body_json(body));
    let file = format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://{{{{$oauth2.main.access_token}}}}/r\"\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: cs\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        server.uri()
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &file)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| m.set_bound(LoadBound::Iterations(1), cx));
    start(cx, &m);
    let LoadState::Failed(why) = finished(cx, &m) else {
        panic!("not failed")
    };
    assert!(why.contains("not confirmed"), "{why}");
    assert!(
        why.ends_with("Add these hosts to Remote hosts and start again."),
        "{why}"
    );
    assert!(!why.contains("api.remote.test"), "{why}");
}

#[gpui_kit::test]
fn the_app_report_matches_a_direct_core_run(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| {
        m.set_users(3, cx);
        m.set_bound(LoadBound::Iterations(30), cx);
    });
    start(cx, &m);
    let LoadState::Finished(app) = finished(cx, &m) else {
        panic!("not finished")
    };

    let root = std::fs::canonicalize(col.path()).unwrap();
    let collection = apinata_core::Collection::open(root.clone()).expect("collection");
    let plan = collection.plan(&root).expect("plan");
    let ctx = apinata_core::VarContext::new(&collection, apinata_core::ContextOptions::new())
        .expect("context");
    let exec = std::sync::Arc::new(
        apinata_core::Executor::new(apinata_core::ExecOptions::new()).expect("executor"),
    );
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let direct = handle
        .block_on(apinata_core::run_load(
            plan,
            ctx,
            exec,
            apinata_core::RunOptions::new(),
            apinata_core::LoadOptions::new(3).iterations(30),
            apinata_core::CancelHandle::new(),
            Box::new(|_| {}),
        ))
        .expect("report");
    assert_eq!(app.counts.sent, direct.counts.sent);
    assert_eq!(app.counts.passed, direct.counts.passed);
    assert_eq!(app.by_request.len(), direct.by_request.len());
    let sections = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| !l.starts_with(' ') && l.contains(':'))
            .map(|l| l.split(':').next().unwrap().to_owned())
            .collect()
    };
    assert_eq!(sections(&app.to_text()), sections(&direct.to_text()));
}

#[gpui_kit::test]
fn a_load_run_leaves_grpc_items_out(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let g = grpc_echo(cx);
    let p = "protos/echo.proto";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (p, ECHO_PROTO),
        ("a.yml", &request("A", &format!("{}/a", server.uri()))),
        (
            "g.yml",
            &echo_item(
                "G",
                &g.url(false),
                "Unary",
                "unary",
                p,
                &["{\"text\":\"hi\"}"],
            ),
        ),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let m = load(cx, &ws, &root);
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Iterations(2), cx);
    });
    start(cx, &m);
    let LoadState::Finished(report) = finished(cx, &m) else {
        panic!("not finished")
    };
    assert_eq!(report.counts.sent, 2);
    assert_eq!(m.read_with(cx, |m, _| m.plan_requests()), 1);
    let text = report.to_text();
    assert!(
        text.contains("g.yml: load tests do not run gRPC requests"),
        "{text}"
    );
    assert!(g.seen.all().is_empty(), "the load run called the gRPC item");
}
