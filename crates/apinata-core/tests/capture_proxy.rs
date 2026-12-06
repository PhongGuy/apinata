//! The capture proxy's listener, forwarding and tunnels, driven through the public API.
use crate::capture_support::{direct, proxied, raw, run};
use crate::network_support::tls_server;
use apinata_core::capture::CaptureEvent;
use apinata_core::capture::{self, CaptureError, CaptureOptions};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn a_non_loopback_bind_needs_permission() {
    // Refused before any bind, so no real interface is touched.
    for ip in [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
    ] {
        let options = CaptureOptions::new().bind(ip).port(0);
        let err = capture::start(options, |_| {})
            .await
            .err()
            .expect("refused");
        assert!(
            matches!(err, CaptureError::NonLoopbackBind),
            "{ip}: {err:?}"
        );
    }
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

#[tokio::test]
async fn forward_mode_relays_a_request_and_its_answer() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/items"))
        .respond_with(ResponseTemplate::new(201).set_body_string("made"))
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new()).await;
    let resp = proxied(&r)
        .post(format!("{}/items", server.uri()))
        .body("abc")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 201, "status");
    assert_eq!(resp.text().await.unwrap(), "made", "body");
    let seen = server.received_requests().await.unwrap();
    assert_eq!(seen[0].body, b"abc", "request body");
}

#[tokio::test]
async fn the_upstream_sees_exactly_the_clients_end_to_end_headers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new()).await;
    let a = server.address().to_string();
    let request = format!(
        "GET http://{a}/h HTTP/1.1\r\nHost: {a}\r\nX-One: 1\r\nAccept: text/plain\r\nProxy-Connection: keep-alive\r\n\
         Proxy-Authorization: Basic eDp5\r\nX-Hop: gone\r\nTE: trailers\r\nConnection: close, X-Hop\r\n\r\n"
    );
    let reply = raw(r.addr(), &request).await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    let seen = server.received_requests().await.unwrap();
    let mut names: Vec<&str> = seen[0].headers.keys().map(|k| k.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["accept", "host", "x-one"],
        "end-to-end headers only"
    );
    assert_eq!(
        seen[0].headers["host"],
        a.as_str(),
        "host kept in forward mode"
    );
}

#[tokio::test]
async fn reverse_mode_rewrites_host_and_joins_the_base_path() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new().upstream(format!("{}/base", server.uri()))).await;
    let resp = direct()
        .get(format!("http://{}/v1/x?q=1", r.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "status");
    let seen = server.received_requests().await.unwrap();
    assert_eq!(seen[0].url.path(), "/base/v1/x", "path joined");
    assert_eq!(seen[0].url.query(), Some("q=1"), "query kept");
    assert_eq!(
        seen[0].headers["host"],
        server.address().to_string().as_str(),
        "host rewritten"
    );
}

#[tokio::test]
async fn reverse_https_verifies_unless_insecure() {
    let tls = tls_server(false).await;
    let upstream = format!("https://127.0.0.1:{}", tls.port);
    let verified = run(CaptureOptions::new().upstream(upstream.clone())).await;
    let resp = direct()
        .get(format!("http://{}/", verified.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        502,
        "an untrusted certificate is refused"
    );
    let insecure = run(CaptureOptions::new().upstream(upstream).insecure(true)).await;
    let resp = direct()
        .get(format!("http://{}/", insecure.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "accepted with insecure");
    assert_eq!(resp.text().await.unwrap(), "ok", "the upstream's body");
}

#[tokio::test]
async fn an_unreachable_upstream_answers_502() {
    let r = run(CaptureOptions::new()).await;
    let dead = crate::common::dead_port();
    let resp = proxied(&r)
        .get(format!("http://127.0.0.1:{dead}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 502, "bad gateway");
}

#[tokio::test]
async fn a_request_to_the_proxy_itself_is_refused() {
    let r = run(CaptureOptions::new()).await;
    let resp = proxied(&r)
        .get(format!("http://{}/", r.addr()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 403, "loop refused");
    r.events
        .wait(1, |e| matches!(e, CaptureEvent::Refused { .. }))
        .await;
}

#[tokio::test]
async fn content_encoding_passes_through_untouched() {
    let server = MockServer::start().await;
    let packed = vec![0x1f, 0x8b, 0x08, 0x00, 0x01, 0x02, 0x03];
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-encoding", "gzip")
                .set_body_raw(packed.clone(), "application/json"),
        )
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new()).await;
    let resp = proxied(&r).get(server.uri()).send().await.unwrap();
    assert_eq!(resp.headers()["content-encoding"], "gzip", "header kept");
    assert_eq!(
        resp.bytes().await.unwrap().as_ref(),
        packed.as_slice(),
        "bytes kept"
    );
}
