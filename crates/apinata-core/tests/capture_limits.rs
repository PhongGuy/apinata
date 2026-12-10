//! The capture's approved-host list and its time limit.

use std::time::Duration;

use crate::capture_support::{direct, proxied, raw, run};
use apinata_core::capture::{self, CaptureError, CaptureEvent, CaptureOptions};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn an_unlisted_host_is_refused_with_403_and_a_refused_event() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().allow_hosts(vec!["api.example.com".into()])).await;
    let resp = proxied(&r)
        .get(format!("{}/x", server.uri()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 403);
    let refused = r
        .events
        .wait(1, |e| matches!(e, CaptureEvent::Refused { .. }))
        .await;
    assert!(
        matches!(&refused[0], CaptureEvent::Refused { reason, .. } if reason.contains("not an approved host"))
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_listed_host_passes_whatever_its_case_or_trailing_dot() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().allow_hosts(vec!["LOCALHOST.".into()])).await;
    let port = server.address().port();
    let resp = proxied(&r)
        .get(format!("http://localhost:{port}/x"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
}

#[tokio::test]
async fn an_ipv6_entry_matches_its_bracketed_target() {
    let r = run(CaptureOptions::new().allow_hosts(vec!["[::1]".into()])).await;
    // Nothing listens on [::1]:1, so passing the list shows as 502, not 403.
    let reply = raw(
        r.addr(),
        "GET http://[::1]:1/ HTTP/1.1\r\nHost: [::1]:1\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 502"), "{reply}");
}

#[tokio::test]
async fn connect_to_an_unlisted_authority_is_refused() {
    let r = run(CaptureOptions::new().allow_hosts(vec!["api.example.com".into()])).await;
    let reply = raw(
        r.addr(),
        "CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
}

#[tokio::test]
async fn an_empty_list_refuses_everything() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().allow_hosts(vec![])).await;
    let resp = proxied(&r)
        .get(format!("{}/x", server.uri()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 403);
}

#[tokio::test]
async fn a_bad_entry_or_an_unlisted_upstream_fails_start() {
    for options in [
        CaptureOptions::new()
            .port(0)
            .allow_hosts(vec!["http://a.test/x".into()]),
        CaptureOptions::new()
            .port(0)
            .allow_hosts(vec!["*.a.test".into()]),
        CaptureOptions::new()
            .port(0)
            .upstream("http://b.test")
            .allow_hosts(vec!["a.test".into()]),
    ] {
        let err = capture::start(options, |_| {})
            .await
            .err()
            .expect("refused");
        assert!(matches!(err, CaptureError::BadHosts(_)), "{err:?}");
    }
}

#[tokio::test]
async fn a_listed_reverse_upstream_is_relayed() {
    let server = upstream().await;
    let r = run(CaptureOptions::new()
        .upstream(server.uri())
        .allow_hosts(vec!["127.0.0.1".into()]))
    .await;
    let resp = direct()
        .get(format!("http://{}/x", r.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
}

#[tokio::test]
async fn the_time_limit_stops_the_proxy_once_and_keeps_the_recording() {
    let server = upstream().await;
    let r = run(CaptureOptions::new().time_limit(Duration::from_secs(2))).await;
    let addr = r.addr();
    proxied(&r)
        .get(format!("{}/x", server.uri()))
        .send()
        .await
        .unwrap();
    r.recorded(1).await;
    r.events
        .wait(1, |e| matches!(e, CaptureEvent::Expired))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let expired = r
        .events
        .all()
        .into_iter()
        .filter(|e| matches!(e, CaptureEvent::Expired))
        .count();
    assert_eq!(expired, 1);
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "listener closed"
    );
    assert_eq!(r.handle.exchanges().len(), 1);
    assert!(r.handle.har().contains("\"entries\""), "HAR still readable");
    // The expiry released the port: a policy-judged send now fails to connect instead of
    // being refused as a capture listener.
    let exec = apinata_core::Executor::new(
        apinata_core::ExecOptions::new().host_policy(std::sync::Arc::new(|_: &str| true)),
    )
    .unwrap();
    let req = crate::common::resolved_one(
        "GET",
        &format!("http://127.0.0.1:{}/x", addr.port()),
        "",
        "",
    );
    let err = exec.send(&req).await.unwrap_err();
    assert!(
        matches!(err, apinata_core::ExecError::Connect { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn exchanges_are_readable_while_running() {
    let server = upstream().await;
    let r = run(CaptureOptions::new()).await;
    proxied(&r)
        .get(format!("{}/x?token=abc", server.uri()))
        .send()
        .await
        .unwrap();
    r.recorded(1).await;
    let got = r.handle.exchanges();
    assert_eq!(got.len(), 1);
    assert!(!got[0].url.contains("abc"), "redacted: {}", got[0].url);
}

#[tokio::test]
async fn the_listener_is_closed_before_expired_is_reported() {
    // The callback probes the port as Expired arrives, so a listener still open while its
    // registration is already gone shows up as a successful connect.
    let bound = std::sync::Arc::new(std::sync::OnceLock::<std::net::SocketAddr>::new());
    let probed = std::sync::Arc::new(std::sync::Mutex::new(None::<bool>));
    let (b, p) = (
        std::sync::Arc::clone(&bound),
        std::sync::Arc::clone(&probed),
    );
    let handle = capture::start(
        CaptureOptions::new()
            .port(0)
            .time_limit(Duration::from_secs(1)),
        move |e| {
            if matches!(e, CaptureEvent::Expired) {
                let addr = *b.get().expect("bound before expiry");
                *p.lock().unwrap() = Some(std::net::TcpStream::connect(addr).is_ok());
            }
        },
    )
    .await
    .expect("starts");
    bound.set(handle.addr()).unwrap();
    for _ in 0..500 {
        if probed.lock().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        *probed.lock().unwrap(),
        Some(false),
        "listener open at Expired"
    );
}
