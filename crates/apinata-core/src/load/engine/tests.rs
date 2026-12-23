use super::*;
use crate::ContextOptions;
use crate::ScriptOptions;
use crate::load::LoadErrorKind;
use crate::load::testkit::{
    ROOT, load_in, names, oauth2_cc, ok_server, pac_path, plain, recorded, req, write_tree,
};
use crate::load::{LoadLimits, LoadMetric};
use crate::load::{LoadProfile, LoadStage};
use std::collections::BTreeSet;
use wiremock::matchers::path;
use wiremock::matchers::path_regex;
use wiremock::matchers::{header, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The longest any engine test may take before it fails instead of hanging the queue.
const BOUND: Duration = Duration::from_secs(10);

async fn bounded<F: std::future::Future>(run: F) -> F::Output {
    tokio::time::timeout(BOUND, run)
        .await
        .expect("the load run hung")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_iteration_bound_is_the_total_across_users() {
    let s = ok_server().await;
    let u = s.uri();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{u}/a"), "")),
        ("b.yml", &req("b", 2, &format!("{u}/b"), "")),
        ("c.yml", &req("c", 3, &format!("{u}/c"), "")),
    ]);
    let load = LoadOptions::new(7).iterations(21);
    let run = load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    );
    let (report, events) = tokio::time::timeout(BOUND, run).await.unwrap();
    let report = report.unwrap();
    assert_eq!(
        (report.counts.sent, report.counts.passed, report.iterations),
        (63, 63, 21)
    );
    assert_eq!(report.stop, LoadStop::Completed);
    let per: Vec<u64> = report.by_request.iter().map(|r| r.counts.sent).collect();
    assert_eq!(per, [21, 21, 21]);
    assert_eq!(s.received_requests().await.unwrap().len(), 63);
    assert!(
        matches!(events.first(), Some(LoadEvent::Started { users: 7 })),
        "{events:?}"
    );
    assert!(
        matches!(events.last(), Some(LoadEvent::Finished(sum)) if sum.counts.sent == 63),
        "{events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_to_an_unconfirmed_host_stops_the_run_with_a_partial_report() {
    let s = MockServer::start().await;
    let port = s.address().port();
    Mock::given(path("/away"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("http://remote.test:{port}/ok")),
        )
        .mount(&s)
        .await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    let u = s.uri();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{u}/ok"), "")),
        ("b.yml", &req("b", 2, &format!("{u}/away"), "")),
    ]);
    let (parent, lookup) = recorded(None);
    let load = LoadOptions::new(2).iterations(1000);
    let run = load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        parent,
        CancelHandle::new(),
    );
    let (report, _) = tokio::time::timeout(BOUND, run).await.unwrap();
    let report = report.unwrap();
    assert_eq!(
        report.stop,
        LoadStop::HostRefused {
            host: "remote.test".into()
        }
    );
    assert!(
        report.counts.sent >= 2 && report.counts.sent < 2000,
        "{:?}",
        report.counts
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.kind == Some(LoadErrorKind::Refused)),
        "{:?}",
        report.errors
    );
    assert!(names(&lookup).is_empty(), "{:?}", names(&lookup));
    assert_eq!(report.exit_code(), 1);
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

async fn delayed(delay: Duration) -> MockServer {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_delay(delay))
        .mount(&s)
        .await;
    s
}

fn single(s: &MockServer) -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{}/a", s.uri()), "")),
    ])
}

fn ticks(events: &[LoadEvent]) -> Vec<LoadSnapshot> {
    events
        .iter()
        .filter_map(|e| match e {
            LoadEvent::Tick(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

const PICK: &str = "runtime:\n  scripts:\n    - type: before-request\n      code: \"if (!bru.getVar('me')) bru.setVar('me', bru.interpolate('u{{iteration}}'));\"\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_user_sees_only_its_own_cookie_and_variable() {
    let s = MockServer::start().await;
    Mock::given(path_regex("^/login/"))
        .respond_with(|r: &wiremock::Request| {
            let me = r
                .url
                .path()
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_owned();
            ResponseTemplate::new(200)
                .insert_header("set-cookie", format!("sid={me}; Path=/").as_str())
                .set_delay(Duration::from_millis(10))
        })
        .mount(&s)
        .await;
    Mock::given(path_regex("^/check/"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(10)))
        .mount(&s)
        .await;
    let u = s.uri();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "login.yml",
            &req("login", 1, &format!("{u}/login/{{{{me}}}}"), PICK),
        ),
        (
            "check.yml",
            &req("check", 2, &format!("{u}/check/{{{{me}}}}"), ""),
        ),
    ]);
    // A duration, not a count, so every user is sure to draw: all seven start at once.
    let run = RunOptions::new().scripts(ScriptOptions::new().enabled(true));
    let load = LoadOptions::new(7).duration(Duration::from_secs(2));
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        run,
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let counts = report.unwrap().counts;
    assert!(
        counts.passed >= 14 && counts.failed + counts.errored + counts.interrupted == 0,
        "{counts:?}"
    );
    let mut users = BTreeSet::new();
    for r in s
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().starts_with("/check/"))
    {
        let me = r
            .url
            .path()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        let cookie = r.headers.get("cookie").and_then(|v| v.to_str().ok());
        assert_eq!(cookie, Some(format!("sid={me}").as_str()), "{}", r.url);
        users.insert(me);
    }
    assert_eq!(users.len(), 7, "{users:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duration_ends_the_run_with_nothing_cut() {
    let s = ok_server().await;
    let dir = single(&s);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(2).duration(ms(300)),
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert!(
        report.elapsed >= ms(300) && report.elapsed < ms(1500),
        "{:?}",
        report.elapsed
    );
    assert!(
        report.counts.sent > 0 && report.counts.interrupted == 0,
        "{:?}",
        report.counts
    );
    assert_eq!(report.stop, LoadStop::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_still_in_flight_after_the_grace_are_interrupted() {
    let s = delayed(Duration::from_secs(30)).await;
    let dir = single(&s);
    let load = LoadOptions::new(2)
        .duration(Duration::from_secs(1))
        .grace(ms(100));
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert_eq!((report.counts.sent, report.counts.interrupted), (2, 2));
    assert!(
        report.elapsed < Duration::from_secs(4),
        "{:?}",
        report.elapsed
    );
    assert_eq!(report.stop, LoadStop::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_returns_a_partial_report() {
    let s = delayed(Duration::from_secs(30)).await;
    let dir = single(&s);
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        later.cancel();
    });
    let load = LoadOptions::new(2).duration(Duration::from_secs(60));
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        cancel,
    ))
    .await;
    let report = report.unwrap();
    assert_eq!(report.stop, LoadStop::Cancelled);
    assert_eq!(report.counts.interrupted, 2);
    assert!(
        report.elapsed < Duration::from_secs(4),
        "{:?}",
        report.elapsed
    );
    assert_eq!(report.exit_code(), 130);
}

// A cancel also ends every user's delay, so the channel can close in the same wake as the
// cancel; whichever branch the select happens to pick, the run must still report Cancelled.
#[tokio::test(flavor = "current_thread")]
async fn a_cancel_that_ends_every_user_at_once_is_still_reported_as_cancelled() {
    let s = ok_server().await;
    let dir = single(&s);
    for round in 1..=50 {
        let cancel = CancelHandle::new();
        let later = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ms(30)).await;
            later.cancel();
        });
        let load = LoadOptions::new(2).duration(Duration::from_secs(30));
        let (report, _) = bounded(load_in(
            dir.path(),
            ContextOptions::new(),
            RunOptions::new().delay(ms(20)),
            load,
            plain(),
            cancel,
        ))
        .await;
        assert_eq!(report.unwrap().stop, LoadStop::Cancelled, "round {round}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ticks_arrive_at_the_tick_interval_between_start_and_finish() {
    let s = ok_server().await;
    let dir = single(&s);
    let tick = ms(50);
    let load = LoadOptions::new(1).duration(ms(500)).tick(tick);
    let (report, events) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let seen = ticks(&events);
    let most = report.unwrap().elapsed.as_millis() / tick.as_millis() + 2;
    assert!(
        (2..=most).contains(&(seen.len() as u128)),
        "{} of {most}",
        seen.len()
    );
    assert!(
        seen.windows(2)
            .all(|w| w[0].elapsed <= w[1].elapsed && w[0].counts.sent <= w[1].counts.sent)
    );
    assert!(
        matches!(events.first(), Some(LoadEvent::Started { .. }))
            && matches!(events.last(), Some(LoadEvent::Finished(_)))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn users_ramp_up_and_the_peak_is_reported() {
    let s = ok_server().await;
    let dir = single(&s);
    let load = LoadOptions::new(4)
        .ramp_up(ms(800))
        .duration(ms(1500))
        .tick(ms(50));
    let (report, events) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let seen = ticks(&events);
    assert!(seen[0].active_users <= 2, "{:?}", seen[0]);
    assert_eq!(seen.iter().map(|t| t.active_users).max(), Some(4));
    assert_eq!(report.unwrap().peak_users, 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deadline_during_a_long_delay_ends_the_user_at_once() {
    let s = ok_server().await;
    let u = s.uri();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{u}/a"), "")),
        ("b.yml", &req("b", 2, &format!("{u}/b"), "")),
    ]);
    let run = RunOptions::new().delay(Duration::from_secs(10));
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        run,
        LoadOptions::new(1).duration(Duration::from_secs(1)),
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert!(
        report.elapsed < Duration::from_secs(4),
        "{:?}",
        report.elapsed
    );
    assert_eq!((report.counts.sent, report.counts.interrupted), (1, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_run_stops_every_user() {
    let s = delayed(ms(20)).await;
    let dir = single(&s);
    let load = LoadOptions::new(2).duration(Duration::from_secs(60));
    let run = load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    );
    assert!(tokio::time::timeout(ms(300), run).await.is_err());
    tokio::time::sleep(ms(200)).await;
    let before = s.received_requests().await.unwrap().len();
    assert!(before > 0);
    tokio::time::sleep(ms(300)).await;
    assert_eq!(s.received_requests().await.unwrap().len(), before);
}

const TOKEN: &str = "tok-4f1c-SECRET";

async fn provider(s: &MockServer, fetches: u64) {
    let body =
        serde_json::json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(fetches)
        .mount(s)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_token_is_fetched_through_the_gate_for_every_user() {
    let s = MockServer::start().await;
    provider(&s, 1).await;
    Mock::given(method("GET"))
        .and(path("/r"))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .respond_with(ResponseTemplate::new(200))
        .expect(8)
        .mount(&s)
        .await;
    let token = format!("http://auth.remote.test:{}/token", s.address().port());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req("a", 1, &format!("{}/r", s.uri()), &oauth2_cc(&token)),
        ),
    ]);
    let (parent, lookup) = recorded(None);
    let load = LoadOptions::new(4)
        .iterations(8)
        .confirm_hosts(["auth.remote.test".to_owned()]);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        parent,
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(report.unwrap().counts.passed, 8);
    assert_eq!(names(&lookup), ["auth.remote.test"]);
    s.verify().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unconfirmed_token_host_is_refused_before_anything_is_sent() {
    let s = MockServer::start().await;
    let token = format!("http://auth.remote.test:{}/token", s.address().port());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req("a", 1, &format!("{}/r", s.uri()), &oauth2_cc(&token)),
        ),
    ]);
    let (parent, lookup) = recorded(None);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(2).iterations(2),
        parent,
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(
        report.unwrap_err(),
        LoadError::UnconfirmedHosts {
            hosts: vec!["auth.remote.test".into()]
        }
    );
    assert!(names(&lookup).is_empty() && s.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_seen_only_after_the_pre_fetch_is_still_refused_before_the_ramp() {
    let s = MockServer::start().await;
    provider(&s, 1).await;
    let port = s.address().port();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req(
                "a",
                1,
                &format!("http://api.remote.test:{port}/r"),
                &oauth2_cc(&format!("{}/token", s.uri())),
            ),
        ),
    ]);
    let (parent, lookup) = recorded(None);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(2).iterations(2),
        parent,
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(
        report.unwrap_err(),
        LoadError::UnconfirmedHosts {
            hosts: vec!["api.remote.test".into()]
        }
    );
    assert!(names(&lookup).is_empty(), "{:?}", names(&lookup));
    let resource = s
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/r")
        .count();
    assert_eq!(resource, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grant_that_needs_a_sign_in_fails_fast_as_auth() {
    let s = ok_server().await;
    let code = "  auth:\n    type: oauth2\n    flow: authorization_code\n    authorizationUrl: \"http://127.0.0.1:9/authorize\"\n    accessTokenUrl: \"http://127.0.0.1:9/token\"\n    callbackUrl: \"http://localhost:9/cb\"\n    credentials:\n      clientId: app\n      clientSecret: s\n    tokenConfig:\n      id: code\n";
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{}/r", s.uri()), code)),
    ]);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(2).iterations(4),
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert_eq!(report.counts.errored, 4);
    assert!(
        report
            .errors
            .iter()
            .all(|e| e.kind == Some(LoadErrorKind::Auth)),
        "{:?}",
        report.errors
    );
    assert!(
        report.errors[0].message.contains("browser sign-in"),
        "{:?}",
        report.errors
    );
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_a_failing_url_reaches_neither_report() {
    let secret = "s3cr3t-path-77";
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, "http://127.0.0.1:1/{{tok}}", "")),
    ]);
    let ctx = ContextOptions::new().sensitive_env_var("tok", secret);
    let (report, _) = bounded(load_in(
        dir.path(),
        ctx,
        RunOptions::new(),
        LoadOptions::new(2).iterations(4),
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert_eq!(report.counts.errored, 4);
    assert!(!report.to_text().contains(secret) && !report.to_json().contains(secret));
}

/// A load run of one request to a host spelled by the secret `h` = 127.0.0.1, under `exec`.
async fn secret_host_run(exec: Executor) -> (LoadReport, MockServer) {
    let s = ok_server().await;
    let url = format!("http://{{{{h}}}}:{}/ok", s.address().port());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &url, "")),
    ]);
    let ctx = ContextOptions::new().sensitive_env_var("h", "127.0.0.1");
    let (report, _) = bounded(load_in(
        dir.path(),
        ctx,
        RunOptions::new(),
        LoadOptions::new(2).iterations(4),
        exec,
        CancelHandle::new(),
    ))
    .await;
    (report.unwrap(), s)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_from_a_secret_is_refused_under_a_policy_and_reaches_neither_report() {
    let (parent, _) = recorded(Some(Arc::new(|_: &str| true)));
    let (report, s) = secret_host_run(parent).await;
    assert_eq!(report.counts.errored, 4);
    assert_eq!(report.errors[0].kind, Some(LoadErrorKind::Refused));
    assert!(
        report.errors[0]
            .message
            .contains("a secret cannot be used in a host"),
        "{:?}",
        report.errors
    );
    assert!(!report.to_text().contains("127.0.0.1") && !report.to_json().contains("127.0.0.1"));
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_from_a_secret_is_sent_without_a_policy_as_in_a_plain_send() {
    let (report, s) = secret_host_run(plain()).await;
    assert_eq!(report.counts.passed, 4, "{:?}", report.errors);
    assert!(!report.to_text().contains("127.0.0.1") && !report.to_json().contains("127.0.0.1"));
    assert_eq!(s.received_requests().await.unwrap().len(), 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_turns_off_tls_checks_is_refused_for_a_confirmed_remote_host() {
    let s = ok_server().await;
    let url = format!("https://api.remote.test:{}/r", s.address().port());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req("a", 1, &url, "settings:\n  verifySsl: false\n"),
        ),
    ]);
    let (parent, _) = recorded(Some(Arc::new(|h: &str| h == "api.remote.test")));
    let load = LoadOptions::new(1)
        .iterations(1)
        .confirm_hosts(["api.remote.test".to_owned()]);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        parent,
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert_eq!(report.counts.errored, 1, "{:?}", report.errors);
    assert!(
        report.errors[0]
            .message
            .contains("turns off certificate checks"),
        "{:?}",
        report.errors
    );
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_turns_off_tls_checks_is_honoured_without_a_policy() {
    let s = ok_server().await;
    let url = format!("https://api.remote.test:{}/r", s.address().port());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req("a", 1, &url, "settings:\n  verifySsl: false\n"),
        ),
    ]);
    let (parent, lookup) = recorded(None);
    let load = LoadOptions::new(1)
        .iterations(1)
        .confirm_hosts(["api.remote.test".to_owned()]);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        parent,
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    // The mock speaks plain HTTP, so the TLS attempt itself fails: proof the hop went out.
    assert_eq!(report.counts.errored, 1, "{:?}", report.errors);
    assert_eq!(
        report.errors[0].kind,
        Some(LoadErrorKind::Transport),
        "{:?}",
        report.errors
    );
    assert_eq!(names(&lookup), ["api.remote.test"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirmed_host_the_shell_refuses_is_refused_before_the_run() {
    let s = ok_server().await;
    let url = format!("http://api.remote.test:{}/r", s.address().port());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &url, "")),
    ]);
    let (parent, lookup) = recorded(Some(Arc::new(|_: &str| false)));
    let load = LoadOptions::new(2)
        .iterations(2)
        .confirm_hosts(["api.remote.test".to_owned()]);
    let (report, events) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        parent,
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(
        report.map(|r| r.stop),
        Err(LoadError::UnconfirmedHosts {
            hosts: vec!["api.remote.test".into()]
        })
    );
    assert!(events.is_empty(), "{events:?}");
    assert!(names(&lookup).is_empty() && s.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_during_the_token_fetch_starts_no_user() {
    let s = MockServer::start().await;
    let body =
        serde_json::json!({"access_token": TOKEN, "token_type": "Bearer", "expires_in": 3600});
    Mock::given(path("/token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(body)
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&s)
        .await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req(
                "a",
                1,
                &format!("{}/r", s.uri()),
                &oauth2_cc(&format!("{}/token", s.uri())),
            ),
        ),
    ]);
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ms(300)).await;
        later.cancel();
    });
    let (report, events) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(2).iterations(4),
        plain(),
        cancel,
    ))
    .await;
    let report = report.unwrap();
    assert_eq!(report.stop, LoadStop::Cancelled);
    assert_eq!((report.counts.sent, report.iterations), (0, 0));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, LoadEvent::Started { .. })),
        "{events:?}"
    );
    let resource = s
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/r")
        .count();
    assert_eq!(resource, 0);
}

/// A forwarder on 127.0.0.1 to `to` that keeps `live` at the number of open connections.
async fn live_forward(to: std::net::SocketAddr, live: Arc<AtomicUsize>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = listener.accept().await {
            live.fetch_add(1, SeqCst);
            let live = Arc::clone(&live);
            tokio::spawn(async move {
                if let Ok(mut outbound) = tokio::net::TcpStream::connect(to).await {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
                live.fetch_sub(1, SeqCst);
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_token_fetch_holds_no_connection_once_users_run() {
    let s = MockServer::start().await;
    provider(&s, 1).await;
    Mock::given(path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    let live = Arc::new(AtomicUsize::new(0));
    let port = live_forward(*s.address(), Arc::clone(&live)).await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req(
                "a",
                1,
                &format!("{}/r", s.uri()),
                &oauth2_cc(&format!("http://127.0.0.1:{port}/token")),
            ),
        ),
    ]);
    let (plan, ctx) = crate::load::testkit::open_plan(dir.path(), ContextOptions::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (sink, gauge) = (Arc::clone(&seen), Arc::clone(&live));
    let on_event = Box::new(move |e: LoadEvent| {
        if matches!(e, LoadEvent::Tick(_)) {
            sink.lock().unwrap().push(gauge.load(SeqCst));
        }
    });
    let load = LoadOptions::new(1).duration(ms(800)).tick(ms(200));
    let report = bounded(run_load(
        plan,
        ctx,
        Arc::new(plain()),
        RunOptions::new(),
        load,
        CancelHandle::new(),
        on_event,
    ))
    .await
    .unwrap();
    assert!(report.counts.passed > 0, "{:?}", report.errors);
    let seen = seen.lock().unwrap().clone();
    assert!(seen.len() >= 2, "{seen:?}");
    assert_eq!(seen.last(), Some(&0), "{seen:?}");
    s.verify().await;
}

/// A parent executor sending through the PAC file at `pac`, whose looked-up names go to a
/// fresh recorder.
fn under_pac(pac: &str) -> (Executor, Arc<crate::load::testkit::Recording>) {
    let lookup = Arc::new(crate::load::testkit::Recording::default());
    let source = crate::PacSource::parse(pac, None).unwrap();
    let network = crate::NetworkSettings::new().proxy(crate::GlobalProxy::Pac { source });
    let opts = crate::ExecOptions::new().network(network);
    let exec = Executor::with_lookup(opts, Arc::clone(&lookup) as _).unwrap();
    (exec, lookup)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirmed_pac_host_never_leads_the_fetch_to_an_unconfirmed_one() {
    let s = MockServer::start().await;
    let port = s.address().port();
    let (start, evil) = (pac_path(), pac_path());
    let away = format!("http://evil.remote.test:{port}{evil}");
    Mock::given(path(&start))
        .respond_with(ResponseTemplate::new(302).insert_header("location", away.as_str()))
        .mount(&s)
        .await;
    Mock::given(path(&evil))
        .respond_with(ResponseTemplate::new(200).set_body_string("followed"))
        .expect(0)
        .mount(&s)
        .await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&s)
        .await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{}/ok", s.uri()), "")),
    ]);
    let (parent, lookup) = under_pac(&format!("http://pac.remote.test:{port}{start}"));
    let load = LoadOptions::new(1)
        .iterations(1)
        .confirm_hosts(["pac.remote.test".to_owned()]);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        parent,
        CancelHandle::new(),
    ))
    .await;
    // The refused redirect stops the run on its host; the request itself is never sent.
    let report = report.unwrap();
    assert_eq!(
        report.stop,
        crate::LoadStop::HostRefused {
            host: "evil.remote.test".into()
        }
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.kind == Some(LoadErrorKind::Refused)),
        "{:?}",
        report.errors
    );
    assert_eq!(names(&lookup), ["pac.remote.test"]);
    s.verify().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unconfirmed_pac_host_is_refused_before_anything_is_fetched() {
    let s = ok_server().await;
    let port = s.address().port();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{}/ok", s.uri()), "")),
    ]);
    let route = pac_path();
    let (parent, lookup) = under_pac(&format!("http://pac.remote.test:{port}{route}"));
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(2).iterations(2),
        parent,
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(
        report.unwrap_err(),
        LoadError::UnconfirmedHosts {
            hosts: vec!["pac.remote.test".into()]
        }
    );
    assert!(names(&lookup).is_empty() && s.received_requests().await.unwrap().is_empty());
}

// A duration far past what the clock can schedule must run until cancelled, not panic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duration_too_long_to_schedule_runs_until_cancelled() {
    let s = ok_server().await;
    let dir = single(&s);
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ms(300)).await;
        later.cancel();
    });
    let load = LoadOptions::new(1).duration(Duration::from_secs(u64::MAX));
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        cancel,
    ))
    .await;
    assert_eq!(report.unwrap().stop, LoadStop::Cancelled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_to_a_capture_listener_stops_the_run_on_its_port() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let _listed = crate::capture::register_listener(port);
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &req("a", 1, &format!("http://127.0.0.1:{port}/x"), ""),
        ),
    ]);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(1).iterations(5),
        plain(),
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(report.unwrap().stop, LoadStop::CaptureListener { port });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_judges_its_limits_and_a_breach_exits_1() {
    let s = ok_server().await;
    let u = s.uri();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{u}/a"), "")),
    ]);
    // No local mock sustains a million completed requests per second, so this limit fails.
    let limits = LoadLimits::new().max_error_rate(0.0).min_rps(1_000_000.0);
    let load = LoadOptions::new(2).iterations(4).limits(limits);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert_eq!(report.counts.passed, 4);
    let got: Vec<(LoadMetric, bool)> = report.limits.iter().map(|v| (v.metric, v.passed)).collect();
    assert_eq!(
        got,
        [
            (LoadMetric::ErrorRate, true),
            (LoadMetric::RequestsPerSecond, false)
        ]
    );
    assert_eq!(report.exit_code(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_limit_refuses_the_run_before_anything_is_sent() {
    let s = ok_server().await;
    let u = s.uri();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{u}/a"), "")),
    ]);
    let load = LoadOptions::new(1)
        .iterations(1)
        .limits(LoadLimits::new().max_error_rate(2.0));
    let (report, events) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(
        report.unwrap_err(),
        LoadError::Limit {
            metric: LoadMetric::ErrorRate
        }
    );
    assert!(events.is_empty(), "{events:?}");
    assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_request_reaches_the_figures_before_its_iteration_ends() {
    let fast = ok_server().await;
    let slow = delayed(ms(800)).await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{}/a", fast.uri()), "")),
        ("b.yml", &req("b", 2, &format!("{}/b", slow.uri()), "")),
    ]);
    let load = LoadOptions::new(1).iterations(1).tick(ms(50));
    let (report, events) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    assert_eq!(report.unwrap().counts.sent, 2);
    let sent: Vec<u64> = ticks(&events).iter().map(|t| t.counts.sent).collect();
    assert!(sent.contains(&1), "{sent:?}");
}

/// How late samples reach the aggregator under backpressure: arrival minus completion time.
/// A measurement, run by hand; its result sets the settle buckets of the timeline.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run by hand with --ignored --nocapture"]
async fn sample_skew_under_backpressure() {
    let s = ok_server().await;
    let u = s.uri();
    let files: Vec<(String, String)> = (1..=5u32)
        .map(|i| {
            (
                format!("r{i}.yml"),
                req(&format!("r{i}"), i, &format!("{u}/r{i}"), ""),
            )
        })
        .collect();
    let mut tree: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    tree.extend(files.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    let dir = write_tree(&tree);
    *crate::load::testkit::SKEW.lock().unwrap() = Some(Vec::new());
    let run = load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        LoadOptions::new(256).duration(Duration::from_secs(20)),
        plain(),
        CancelHandle::new(),
    );
    let (report, _) = tokio::time::timeout(Duration::from_secs(90), run)
        .await
        .expect("the measurement hung");
    let mut skew = crate::load::testkit::SKEW.lock().unwrap().take().unwrap();
    assert!(!skew.is_empty());
    skew.sort();
    let at = |q: f64| skew[((skew.len() - 1) as f64 * q) as usize];
    eprintln!(
        "samples {} sent {} p50 {:?} p99 {:?} max {:?}",
        skew.len(),
        report.unwrap().counts.sent,
        at(0.50),
        at(0.99),
        at(1.0)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ramp_with_an_iteration_bound_keeps_its_peak_and_stop() {
    // User 0 holds iteration 0 from 0 to 500 ms and user 1 iteration 1 from 200 to 700 ms;
    // user 2 starts at 400 ms past the limit, so three users are active at once, and user 3
    // at 600 ms finds user 0 gone.
    let s = delayed(ms(500)).await;
    let dir = single(&s);
    let load = LoadOptions::new(4).ramp_up(ms(800)).iterations(2);
    let (report, _) = bounded(load_in(
        dir.path(),
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        CancelHandle::new(),
    ))
    .await;
    let report = report.unwrap();
    assert_eq!(report.stop, LoadStop::Completed);
    assert_eq!((report.iterations, report.counts.sent), (2, 2));
    assert_eq!(report.peak_users, 3);
    assert!(
        report.elapsed >= ms(500) && report.elapsed < Duration::from_secs(3),
        "{:?}",
        report.elapsed
    );
    assert_eq!(report.exit_code(), 0);
}

fn shaped(users: usize, stages: &[(u64, usize)]) -> LoadOptions {
    let stages = stages
        .iter()
        .map(|&(d, n)| LoadStage::new(ms(d), n))
        .collect();
    LoadOptions::new(users).profile(LoadProfile::stages(stages))
}

async fn run(
    dir: &std::path::Path,
    load: LoadOptions,
    cancel: CancelHandle,
) -> (LoadReport, Vec<LoadEvent>) {
    let (report, events) = bounded(load_in(
        dir,
        ContextOptions::new(),
        RunOptions::new(),
        load,
        plain(),
        cancel,
    ))
    .await;
    (report.unwrap(), events)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_users_follow_a_one_four_one_profile() {
    let s = ok_server().await;
    let dir = single(&s);
    let load = shaped(4, &[(0, 1), (300, 1), (0, 4), (400, 4), (0, 1)])
        .duration(ms(1300))
        .tick(ms(50));
    let (report, events) = run(dir.path(), load, CancelHandle::new()).await;
    let seen = ticks(&events);
    let active = |from: u64, to: u64| -> Vec<usize> {
        seen.iter()
            .filter(|t| t.elapsed >= ms(from) && t.elapsed < ms(to))
            .map(|t| t.active_users)
            .collect()
    };
    assert!(
        active(0, 250).iter().all(|&n| n <= 1),
        "{:?}",
        active(0, 250)
    );
    assert_eq!(seen.iter().map(|t| t.active_users).max(), Some(4));
    let tail = active(1000, 1300);
    assert!(!tail.is_empty() && tail.iter().all(|&n| n <= 1), "{tail:?}");
    assert_eq!(
        (report.peak_users, report.stop.clone()),
        (4, LoadStop::Completed)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ramp_down_lets_the_request_in_flight_finish() {
    // The newest user retires at 100 ms in the middle of its first 400 ms request.
    let s = delayed(ms(400)).await;
    let dir = single(&s);
    let load = shaped(2, &[(0, 2), (100, 2), (0, 1)]).duration(ms(1500));
    let (report, _) = run(dir.path(), load, CancelHandle::new()).await;
    let c = report.counts;
    assert_eq!((c.interrupted, c.passed), (0, c.sent), "{c:?}");
    assert!((4..=6).contains(&c.sent), "{c:?}");
    assert_eq!(report.peak_users, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_mid_spike_ends_as_today() {
    let s = delayed(Duration::from_secs(30)).await;
    let dir = single(&s);
    let cancel = CancelHandle::new();
    let later = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(ms(600)).await;
        later.cancel();
    });
    let load =
        shaped(3, &[(0, 1), (200, 1), (0, 3), (5000, 3), (0, 1)]).duration(Duration::from_secs(10));
    let (report, _) = run(dir.path(), load, cancel).await;
    assert_eq!(report.stop, LoadStop::Cancelled);
    assert_eq!(
        (
            report.counts.sent,
            report.counts.interrupted,
            report.peak_users
        ),
        (3, 3, 3)
    );
    assert!(
        report.elapsed < Duration::from_secs(4),
        "{:?}",
        report.elapsed
    );
    assert_eq!(report.exit_code(), 130);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gate_refusal_mid_ramp_drops_the_later_starts() {
    let s = MockServer::start().await;
    Mock::given(path("/away"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "http://remote.test/x"))
        .mount(&s)
        .await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &req("a", 1, &format!("{}/away", s.uri()), "")),
    ]);
    let load = LoadOptions::new(4)
        .ramp_up(Duration::from_secs(8))
        .iterations(1000);
    let (report, _) = run(dir.path(), load, CancelHandle::new()).await;
    assert_eq!(
        report.stop,
        LoadStop::HostRefused {
            host: "remote.test".into()
        }
    );
    assert_eq!(report.peak_users, 1);
    assert!(
        report.elapsed < Duration::from_secs(4),
        "{:?}",
        report.elapsed
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_ends_at_zero_completes_early_and_stages_alone_bound_a_run() {
    let s = ok_server().await;
    let dir = single(&s);
    let early = shaped(2, &[(0, 2), (300, 2), (0, 0)]).duration(Duration::from_secs(5));
    let (report, _) = run(dir.path(), early, CancelHandle::new()).await;
    assert!(report.elapsed < ms(2000), "{:?}", report.elapsed);
    assert_eq!(
        (
            report.stop.clone(),
            report.peak_users,
            report.counts.interrupted
        ),
        (LoadStop::Completed, 2, 0)
    );
    let staged = shaped(2, &[(0, 2), (400, 2)]);
    let (report, _) = run(dir.path(), staged, CancelHandle::new()).await;
    assert!(
        report.elapsed >= ms(400) && report.elapsed < ms(2000),
        "{:?}",
        report.elapsed
    );
    assert_eq!(report.stop, LoadStop::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ticks_carry_each_closed_point_once_and_the_report_holds_them_all() {
    let s = ok_server().await;
    let dir = single(&s);
    let load = LoadOptions::new(1).duration(ms(600)).tick(ms(50));
    let (report, events) = run(dir.path(), load, CancelHandle::new()).await;
    let streamed: Vec<crate::load::LoadPoint> =
        ticks(&events).into_iter().flat_map(|t| t.points).collect();
    let all = &report.timeline.points;
    assert!(
        !streamed.is_empty() && streamed.len() <= all.len(),
        "{} of {}",
        streamed.len(),
        all.len()
    );
    assert_eq!(&all[..streamed.len()], &streamed[..]);
    assert!(
        all.iter()
            .enumerate()
            .all(|(i, p)| p.start == ms(50) * i as u32)
    );
    let in_points: u64 = all.iter().map(|p| p.counts.sent).sum();
    assert_eq!(in_points + report.timeline.late, report.counts.sent);
    assert_eq!(report.timeline.bucket, ms(50));
}
