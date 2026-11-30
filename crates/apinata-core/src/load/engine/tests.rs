use super::*;
use crate::ContextOptions;
use crate::load::LoadErrorKind;
use crate::load::testkit::{ROOT, load_in, names, ok_server, plain, recorded, req, write_tree};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The longest any engine test may take before it fails instead of hanging the queue.
const BOUND: Duration = Duration::from_secs(10);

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
