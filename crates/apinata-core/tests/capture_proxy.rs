//! The capture proxy's listener, forwarding and tunnels, driven through the public API.
use crate::capture_support::{raw, run};
use apinata_core::capture::{self, CaptureError, CaptureOptions};
use std::net::{IpAddr, Ipv4Addr};

#[tokio::test]
async fn a_non_loopback_bind_needs_permission() {
    let options = CaptureOptions::new()
        .bind(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        .port(0);
    let err = capture::start(options, |_| {})
        .await
        .err()
        .expect("refused");
    assert!(matches!(err, CaptureError::NonLoopbackBind), "{err:?}");
}

#[tokio::test]
async fn port_zero_picks_a_free_loopback_port() {
    let r = run(CaptureOptions::new()).await;
    assert!(r.addr().ip().is_loopback(), "{}", r.addr());
    assert_ne!(r.addr().port(), 0, "a real port");
}

#[tokio::test]
async fn a_busy_port_is_a_bind_error_naming_it() {
    let first = run(CaptureOptions::new()).await;
    let port = first.addr().port();
    let err = capture::start(CaptureOptions::new().port(port), |_| {})
        .await
        .err()
        .expect("busy");
    assert!(
        matches!(&err, CaptureError::Bind(m) if m.contains(&port.to_string())),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_bad_upstream_is_refused() {
    for url in [
        "ftp://a.test",
        "https://a.test/?q=1",
        "https://u:p@a.test",
        "https://a.test/#f",
        "not a url",
    ] {
        let err = capture::start(CaptureOptions::new().port(0).upstream(url), |_| {})
            .await
            .err()
            .expect("refused");
        assert!(
            matches!(err, CaptureError::BadUpstream(_)),
            "{url}: {err:?}"
        );
    }
}

#[tokio::test]
async fn forward_mode_tells_an_origin_form_client_how_to_use_it() {
    let r = run(CaptureOptions::new()).await;
    let reply = raw(
        r.addr(),
        "GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
    assert!(reply.contains(&format!("http://{}", r.addr())), "{reply}");
}

#[tokio::test]
async fn stop_closes_the_listener() {
    let r = run(CaptureOptions::new()).await;
    let addr = r.addr();
    r.handle.stop().await;
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "nothing listens on {addr}"
    );
}
