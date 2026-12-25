//! Per-run host consent for a load test: the question, its answers, and its place before the
//! script trust question.

use crate::support;

use apinata_app::load_model::{LoadBound, LoadModel, LoadState, load_hosts_ask, parse_hosts};
use apinata_app::settings::ProxyMode;
use apinata_core::SecretStore as _;
use apinata_core::{ItemPath, ProfileKind, TagFilter};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::time::Duration;
use support::*;
use wiremock::ResponseTemplate;

#[test]
fn the_remote_hosts_field_splits_on_commas_and_space() {
    assert_eq!(
        parse_hosts(" a.example, b.example\nc.example ,, a.example "),
        ["a.example", "b.example", "c.example"]
    );
    assert!(parse_hosts("  ,  ").is_empty());
}

#[test]
fn the_question_names_every_host_and_defaults_to_cancel() {
    let hosts = ["api.example.com".to_owned(), "auth.example.com".to_owned()];
    let ask = load_hosts_ask(
        &hosts,
        20,
        &LoadBound::Duration(Duration::from_secs(60)),
        ProfileKind::RampUp,
        Duration::from_secs(10),
    );
    assert_eq!(ask.title.as_ref(), "Send load to 2 remote hosts?");
    let detail = ask.detail.expect("detail");
    let detail: &str = &detail;
    assert!(detail.contains("api.example.com\n"), "{detail}");
    assert!(detail.contains("auth.example.com"), "{detail}");
    assert!(
        detail.contains("20 users, for 60 s, ramp-up 10 s"),
        "{detail}"
    );
    let ids: Vec<&str> = ask.choices.iter().map(|c| c.id).collect();
    assert_eq!(ids, ["load-confirm-cancel", "load-confirm-start"]);
    assert_eq!((ask.default, ask.cancel), (0, 0));
    let one = load_hosts_ask(
        &hosts[..1],
        1,
        &LoadBound::Iterations(12),
        ProfileKind::Fixed,
        Duration::ZERO,
    );
    assert_eq!(one.title.as_ref(), "Send load to 1 remote host?");
    assert!(
        one.detail
            .expect("detail")
            .contains("1 users, for 12 iterations, ramp-up 0 s")
    );
    let spike = load_hosts_ask(
        &hosts,
        20,
        &LoadBound::Duration(Duration::from_secs(60)),
        ProfileKind::Spike,
        Duration::from_secs(10),
    );
    let detail = spike.detail.expect("detail");
    let detail: &str = &detail;
    assert!(
        detail.ends_with("up to 20 users, for 60 s, spike profile"),
        "{detail}"
    );
}

fn model(cx: &mut TestAppContext, s: &Started, hosts: &str) -> Entity<LoadModel> {
    let (ws, root) = (s.ws.clone(), s.root.clone());
    let m = cx.new(|_| LoadModel::new(ws, root, ItemPath::root()));
    m.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Iterations(2), cx);
        m.set_remote_hosts(hosts.to_owned(), cx);
        assert!(m.start(TagFilter::default(), false, cx));
    });
    m
}

#[gpui_kit::test]
fn a_named_remote_host_is_asked_and_start_runs(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = model(cx, &s, "api.example.com");
    wait_real(cx, confirm_open);
    assert!(m.read_with(cx, |m, _| matches!(m.state(), LoadState::Confirming)));
    assert!(
        served(cx, &server).is_empty(),
        "nothing is sent before consent"
    );
    answer_confirm(cx, "load-confirm-start");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    let sent = m.read_with(cx, |m, _| match m.state() {
        LoadState::Finished(r) => r.counts.sent,
        other => panic!("{other:?}"),
    });
    assert_eq!(sent, 2);
}

#[gpui_kit::test]
fn the_question_lists_the_plans_the_proxy_files_and_the_typed_hosts(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection_for("http://api.example", "");
    let s = started(cx, &col);
    let mut settings = test_settings();
    settings.proxy.mode = ProxyMode::Pac;
    settings.proxy.pac_source = "http://pac.example/p.pac".into();
    let store = apinata_core::MemoryStore::new();
    cx.update(|cx| apinata_app::executor::install(&settings, &store, cx))
        .unwrap();
    let m = model(cx, &s, "typed.example");
    wait_real(cx, confirm_open);
    let detail = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.find("confirm-detail").label().map(str::to_owned)
        })
        .unwrap()
        .expect("the question lists its hosts");
    for host in ["api.example", "pac.example", "typed.example"] {
        assert!(detail.contains(host), "{host}: {detail}");
    }
    answer_confirm(cx, "load-confirm-cancel");
    assert!(m.read_with(cx, |m, _| matches!(m.state(), LoadState::Idle)));
}

#[gpui_kit::test]
fn cancelling_consent_sends_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = model(cx, &s, "api.example.com");
    wait_real(cx, confirm_open);
    answer_confirm(cx, "load-confirm-cancel");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert!(m.read_with(cx, |m, _| matches!(m.state(), LoadState::Idle)));
    assert!(served(cx, &server).is_empty());
}

// The dialog outlives the load test it asked for, so its answer must reach nothing.
#[gpui_kit::test]
fn a_yes_after_the_load_test_was_cancelled_sends_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = model(cx, &s, "api.example.com");
    let idle = |cx: &mut TestAppContext| {
        m.read_with(cx, |m, _| matches!(m.state(), LoadState::Idle))
            && cx.update(|cx| LoadModel::slot_free(cx))
    };
    wait_real(cx, confirm_open);
    m.update(cx, |m, cx| m.cancel(cx));
    assert!(idle(cx));
    answer_confirm(cx, "load-confirm-start");
    // A request already handed to the network would reach the local server within this.
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    assert!(served(cx, &server).is_empty());
    assert!(idle(cx));

    assert!(m.update(cx, |m, cx| m.start(TagFilter::default(), false, cx)));
    wait_real(cx, confirm_open);
    assert!(m.read_with(cx, |m, _| matches!(m.state(), LoadState::Confirming)));
    assert!(served(cx, &server).is_empty());
    answer_confirm(cx, "load-confirm-cancel");
    assert!(idle(cx));
}

#[gpui_kit::test]
fn cancelling_consent_records_no_script_trust(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(
        &server.uri(),
        "runtime:\n  scripts:\n    - type: before-request\n      code: \"bru.setVar('x', 1)\"\n",
    );
    let s = started(cx, &col);
    let m = model(cx, &s, "api.example.com");
    wait_real(cx, confirm_open);
    frame(cx, s.win);
    assert!(
        present(cx, s.win, "load-confirm-start"),
        "consent is asked first"
    );
    assert!(!present(cx, s.win, "script-trust-run"));
    answer_confirm(cx, "load-confirm-cancel");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    let trust = apinata_core::ScriptTrust::load(s.files.path().join("script-trust.json")).unwrap();
    assert_eq!(trust.decision(&s.root), None);
}

#[gpui_kit::test]
fn a_local_plan_asks_nothing(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = model(cx, &s, "");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert!(!confirm_open(cx));
    assert!(m.read_with(cx, |m, _| matches!(m.state(), LoadState::Finished(_))));
}

#[gpui_kit::test]
fn a_secret_valued_host_fails_before_the_question(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: host\n    secret: true\n",
        ),
        ("a.yml", &request("a", "http://{{host}}/ok")),
    ]);
    let store = std::sync::Arc::new(apinata_core::MemoryStore::new());
    let root = std::fs::canonicalize(col.path()).unwrap();
    store
        .set(
            &apinata_core::SecretKey::new(root, "dev", "host"),
            "hidden-origin.example",
        )
        .unwrap();
    let s = started_with_store(cx, &col, store);
    s.ws.update(cx, |w, cx| {
        w.select_environment(&s.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let m = model(cx, &s, "");
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.is_running()));
    assert!(!confirm_open(cx));
    let why = m.read_with(cx, |m, _| match m.state() {
        LoadState::Failed(why) => why.clone(),
        other => panic!("{other:?}"),
    });
    assert_eq!(
        why,
        "a load run cannot reach a host taken from a secret variable"
    );
}
