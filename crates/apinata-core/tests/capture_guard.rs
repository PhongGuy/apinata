//! A policy-judged send, fetch or PAC lookup never reaches an active capture listener.

use crate::capture_support::run;
use crate::common::resolved_one;
use crate::network_support::{custom_proxy, pac_path, resolve_in, root_with};
use apinata_core::capture::CaptureOptions;
use apinata_core::import::{FetchError, SourceFetch, fetch_source};
use apinata_core::{
    ContextOptions, ExecError, ExecOptions, Executor, GlobalProxy, NetworkSettings, PacSource,
    ResolvedProxy,
};
use std::sync::Arc;
use std::time::Duration;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// An executor whose policy trusts every host.
fn trusting() -> Executor {
    Executor::new(ExecOptions::new().host_policy(Arc::new(|_: &str| true))).expect("executor")
}

async fn upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200).set_body_string("upstream"))
        .mount(&server)
        .await;
    server
}

async fn send(exec: &Executor, url: &str) -> Result<u16, ExecError> {
    let req = resolved_one("GET", url, "", "");
    tokio::time::timeout(Duration::from_secs(5), exec.send(&req))
        .await
        .expect("decided")
        .map(|r| r.status())
}

#[tokio::test]
async fn a_trusted_send_to_a_reverse_capture_is_refused_and_reaches_nothing() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    for url in [
        format!("http://127.0.0.1:{port}/x"),
        format!("http://localhost:{port}/x"),
    ] {
        let err = send(&trusting(), &url).await.expect_err(&url);
        assert!(
            matches!(err, ExecError::CaptureListener { hop: 0, port: p, .. } if p == port),
            "{err:?}"
        );
        assert!(err.is_refusal(), "{err:?}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn without_a_policy_or_after_stop_the_listener_is_an_ordinary_port() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let plain = Executor::new(ExecOptions::new()).expect("executor");
    assert_eq!(
        send(&plain, &format!("http://127.0.0.1:{port}/x"))
            .await
            .unwrap(),
        200
    );
    r.handle.stop().await;
    let err = send(&trusting(), &format!("http://127.0.0.1:{port}/x"))
        .await
        .unwrap_err();
    assert!(matches!(err, ExecError::Connect { .. }), "{err:?}");
}

#[tokio::test]
async fn a_redirect_to_the_listener_is_refused_at_its_hop() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let origin = MockServer::start().await;
    Mock::given(wiremock::matchers::path("/go"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("http://127.0.0.1:{port}/x")),
        )
        .mount(&origin)
        .await;
    let err = send(&trusting(), &format!("{}/go", origin.uri()))
        .await
        .unwrap_err();
    assert!(
        matches!(err, ExecError::CaptureListener { hop: 1, .. }),
        "{err:?}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_listener_as_a_proxy_is_refused() {
    let target = upstream().await;
    let r = run(CaptureOptions::new()).await;
    let port = r.addr().port().to_string();
    let req = resolve_in(
        &root_with(&custom_proxy("http", "127.0.0.1", &port, None, "")),
        &format!("{}/x", target.uri()),
        ContextOptions::new(),
    );
    let err = tokio::time::timeout(Duration::from_secs(5), trusting().send(req.request()))
        .await
        .expect("decided")
        .unwrap_err();
    assert!(
        matches!(err, ExecError::CaptureListener { hop: 0, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn an_override_mapping_a_name_to_the_listener_is_refused() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    hostOverrides:\n      - host: \"fake.test\"\n        address: \"127.0.0.1\"\n";
    let req = resolve_in(
        root,
        &format!("http://fake.test:{port}/x"),
        ContextOptions::new(),
    );
    let err = tokio::time::timeout(Duration::from_secs(5), trusting().send(req.request()))
        .await
        .expect("decided")
        .unwrap_err();
    assert!(
        matches!(err, ExecError::CaptureListener { port: p, .. } if p == port),
        "{err:?}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_import_fetch_from_the_listener_is_refused() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let opts = SourceFetch::default().host_policy(|_| true);
    let got = fetch_source(&format!("http://127.0.0.1:{port}/spec"), &opts).await;
    assert_eq!(got, Err(FetchError::CaptureListener { hop: 0, port }));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_import_fetch_redirected_to_the_listener_is_refused_at_its_hop() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let origin = MockServer::start().await;
    let hop = |from: &str, to: String| {
        Mock::given(wiremock::matchers::path(from.to_owned()))
            .respond_with(ResponseTemplate::new(302).insert_header("location", to))
    };
    hop("/one", format!("http://127.0.0.1:{port}/spec"))
        .mount(&origin)
        .await;
    hop("/two", format!("{}/one", origin.uri()))
        .mount(&origin)
        .await;
    let opts = SourceFetch::default().host_policy(|_| true);
    for (start, at) in [("/one", 1), ("/two", 2)] {
        let got = fetch_source(&format!("{}{start}", origin.uri()), &opts).await;
        assert_eq!(
            got,
            Err(FetchError::CaptureListener { hop: at, port }),
            "{start}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_admitted_proxy_on_the_listener_is_still_refused() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let proxy = GlobalProxy::Manual {
        proxy: ResolvedProxy::new("http", "127.0.0.1", &port.to_string()).expect("proxy"),
        bypass: String::new(),
    };
    let opts = SourceFetch::default()
        .network(NetworkSettings::new().proxy(proxy))
        .host_policy(|_| true)
        .admit_configured_proxy();
    let got = fetch_source("http://api.test/spec", &opts).await;
    assert_eq!(got, Err(FetchError::CaptureListener { hop: 0, port }));
    assert!(server.received_requests().await.unwrap().is_empty());
}

fn through_pac(url: &str) -> SourceFetch {
    let pac = GlobalProxy::Pac {
        source: PacSource::parse(url, None).expect("source"),
    };
    SourceFetch::default()
        .network(NetworkSettings::new().proxy(pac))
        .host_policy(|_| true)
}

#[tokio::test]
async fn a_pac_file_on_the_listener_is_refused_as_a_listener() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let got = fetch_source(
        "http://spec.example.test/spec",
        &through_pac(&format!("http://127.0.0.1:{port}{}", pac_path())),
    )
    .await;
    assert_eq!(got, Err(FetchError::CaptureListener { hop: 0, port }));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_pac_download_redirected_to_the_listener_is_refused_as_a_listener() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().upstream(server.uri())).await;
    let port = r.addr().port();
    let pac_host = MockServer::start().await;
    let route = pac_path();
    Mock::given(wiremock::matchers::path(&route))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("http://127.0.0.1:{port}{}", pac_path())),
        )
        .mount(&pac_host)
        .await;
    let got = fetch_source(
        "http://spec.example.test/spec",
        &through_pac(&format!("{}{route}", pac_host.uri())),
    )
    .await;
    assert_eq!(got, Err(FetchError::CaptureListener { hop: 0, port }));
    assert!(server.received_requests().await.unwrap().is_empty());
}
