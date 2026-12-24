//! The capture proxy's listener, forwarding and tunnels, driven through the public API.
use crate::capture_support::{direct, proxied, raw, run};
use crate::network_support::{test_roots, tls_server};
use apinata_core::capture::CaptureEvent;
use apinata_core::capture::{self, CaptureError, CaptureOptions};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use futures_util::{SinkExt as _, StreamExt as _};
use std::sync::Arc;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_tungstenite::tungstenite::Message;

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
async fn a_refused_upstream_does_not_repeat_its_password() {
    for url in [
        "https://user:S3cr3t-pw@0.0.0.0",
        "https://user:S3cr3t-pw@a.test/?q=1",
        "ftp://user:S3cr3t-pw@a.test",
        "https://user:S3cr3t-pw@a b",
    ] {
        let err = capture::start(CaptureOptions::new().port(0).upstream(url), |_| {})
            .await
            .err()
            .expect("refused");
        let text = err.to_string();
        assert!(!text.contains("S3cr3t-pw"), "{url}: {text}");
        assert!(
            text.contains("a.test") || text.contains("0.0.0.0") || text.contains("a b"),
            "{url}: host kept: {text}"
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
    // The event sink lives exactly as long as the proxy's tasks, the one owning the listener
    // among them, so its drop proves the listener closed even if another test reuses the port.
    let sink = Arc::new(());
    let alive = Arc::downgrade(&sink);
    let handle = capture::start(CaptureOptions::new().port(0), move |_| {
        drop(Arc::clone(&sink))
    })
    .await
    .expect("starts");
    let addr = handle.addr();
    handle.stop().await;
    assert!(
        alive.upgrade().is_none(),
        "the proxy on {addr} still runs after stop"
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

async fn read_head(tcp: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(
            tcp.read(&mut byte).await.unwrap(),
            1,
            "the proxy closed mid-head"
        );
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

#[tokio::test]
async fn connect_tunnels_tls_and_records_only_the_authority() {
    let tls = tls_server(false).await;
    let r = run(CaptureOptions::new()).await;
    let authority = format!("127.0.0.1:{}", tls.port);
    let mut tcp = TcpStream::connect(r.addr()).await.unwrap();
    tcp.write_all(format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let head = read_head(&mut tcp).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let config = ClientConfig::builder_with_provider(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(test_roots())
    .with_no_client_auth();
    let name = ServerName::try_from("localhost").unwrap();
    let mut stream = TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .unwrap();
    stream
        .write_all(b"GET /secret?token=abc HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut buf = vec![0u8; 256];
    let n = stream.read(&mut buf).await.unwrap();
    assert!(
        String::from_utf8_lossy(&buf[..n]).ends_with("ok"),
        "tunnelled reply"
    );
    drop(stream);
    let tunnels = r
        .events
        .wait(1, |e| matches!(e, CaptureEvent::Tunnel { .. }))
        .await;
    let CaptureEvent::Tunnel {
        authority: seen,
        sent,
        received,
        ..
    } = &tunnels[0]
    else {
        unreachable!("filtered to tunnels")
    };
    assert_eq!(seen, &authority, "authority");
    assert!(
        *sent > 0 && *received > 0,
        "bytes counted: {sent} {received}"
    );
    assert!(
        !r.events
            .all()
            .iter()
            .any(|e| matches!(e, CaptureEvent::Exchange(_))),
        "a tunnel is never an exchange"
    );
}

#[tokio::test]
async fn a_connect_to_a_closed_port_answers_502() {
    let r = run(CaptureOptions::new()).await;
    let dead = crate::common::dead_port();
    let reply = raw(r.addr(), &format!("CONNECT 127.0.0.1:{dead} HTTP/1.1\r\nHost: 127.0.0.1:{dead}\r\nConnection: close\r\n\r\n")).await;
    assert!(reply.starts_with("HTTP/1.1 502"), "{reply}");
}

#[tokio::test]
async fn stop_ends_an_open_tunnel() {
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let t = target.local_addr().unwrap();
    // Holds every connection open and never answers, so only the proxy can end the tunnel.
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = target.accept().await {
            held.push(s);
        }
    });
    let r = run(CaptureOptions::new()).await;
    let mut tcp = TcpStream::connect(r.addr()).await.unwrap();
    tcp.write_all(format!("CONNECT {t} HTTP/1.1\r\nHost: {t}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    assert!(
        read_head(&mut tcp).await.starts_with("HTTP/1.1 200"),
        "tunnel open"
    );
    r.handle.stop().await;
    let mut byte = [0u8; 1];
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), tcp.read(&mut byte)).await;
    assert!(
        matches!(ended, Ok(Ok(0)) | Ok(Err(_))),
        "the tunnel closed: {ended:?}"
    );
}

#[tokio::test]
async fn a_websocket_upgrade_is_relayed_and_then_tunnelled() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        while let Some(Ok(msg)) = ws.next().await {
            if msg.is_text() {
                ws.send(msg).await.unwrap();
            }
        }
    });
    let r = run(CaptureOptions::new().upstream(format!("http://{ws_addr}"))).await;
    let tcp = TcpStream::connect(r.addr()).await.unwrap();
    let (mut ws, resp) = tokio_tungstenite::client_async(format!("ws://{}/chat", r.addr()), tcp)
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 101, "switched");
    ws.send(Message::text("hi")).await.unwrap();
    let echo = ws.next().await.unwrap().unwrap();
    assert_eq!(echo, Message::text("hi"), "echoed through the proxy");
}

/// Sends one CONNECT for `target` and returns the reply head, without waiting for a close.
async fn connect_head(r: &crate::capture_support::Running, target: &str) -> String {
    let mut tcp = TcpStream::connect(r.addr()).await.unwrap();
    tcp.write_all(
        format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), read_head(&mut tcp))
        .await
        .expect("a reply head")
}

#[tokio::test]
async fn a_connect_target_with_userinfo_is_refused_and_never_recorded() {
    // Listening is enough: the tunnel would open against the accept backlog.
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let t = target.local_addr().unwrap();
    let r = run(CaptureOptions::new()).await;
    let head = connect_head(&r, &format!("user:pw@{t}")).await;
    assert!(head.starts_with("HTTP/1.1 400"), "{head}");
    assert!(
        !format!("{:?}", r.events.all()).contains("pw@"),
        "no event carries the userinfo"
    );
}

#[tokio::test]
async fn a_connect_target_in_absolute_form_is_refused() {
    let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let t = target.local_addr().unwrap();
    let r = run(CaptureOptions::new()).await;
    for form in [format!("http://{t}/x"), format!("https://{t}/x")] {
        let head = connect_head(&r, &form).await;
        assert!(head.starts_with("HTTP/1.1 400"), "{form}: {head}");
    }
    assert!(r.events.all().is_empty(), "{:?}", r.events.all());
}

#[tokio::test]
async fn a_connect_target_without_a_port_is_refused() {
    let r = run(CaptureOptions::new()).await;
    let head = connect_head(&r, "127.0.0.1").await;
    assert!(head.starts_with("HTTP/1.1 400"), "{head}");
}

#[tokio::test]
async fn a_connect_to_the_proxy_itself_is_refused() {
    let r = run(CaptureOptions::new()).await;
    let head = connect_head(&r, &r.addr().to_string()).await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    r.events
        .wait(1, |e| matches!(e, CaptureEvent::Refused { .. }))
        .await;
}

#[tokio::test]
async fn an_unspecified_upstream_address_is_refused() {
    for url in [
        "http://0.0.0.0:8080",
        "https://0.0.0.0",
        "http://0:80",
        "http://[::]:8080",
        "http://[::ffff:0.0.0.0]:80",
    ] {
        let err = capture::start(CaptureOptions::new().port(0).upstream(url), |_| {})
            .await
            .err()
            .expect("refused");
        assert!(
            matches!(&err, CaptureError::BadUpstream(m) if m.contains("unspecified")),
            "{url}: {err:?}"
        );
    }
}
