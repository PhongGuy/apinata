//! Recording through the proxy: redaction, decoding, caps and the byte budget.
use crate::capture_support::{proxied, run};
use apinata_core::capture::{CaptureEvent, CaptureLimit, CaptureOptions};
use apinata_core::export::har_log;
use std::io::Write as _;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const T: &str = "S3cr3t-T0ken-value";

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

#[tokio::test]
async fn an_exchange_is_recorded_redacted_with_both_bodies() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("set-cookie", format!("sid={T}; HttpOnly"))
                .set_body_raw(format!(r#"{{"token":"{T}","id":7}}"#), "application/json"),
        )
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new()).await;
    let resp = proxied(&r)
        .post(format!("{}/login?access_token={T}&page=2", server.uri()))
        .bearer_auth(T)
        .header("content-type", "application/json")
        .body(format!(r#"{{"user":"ann","password":"{T}"}}"#))
        .send()
        .await
        .unwrap();
    assert!(
        resp.text().await.unwrap().contains(T),
        "the client gets the real body"
    );
    let got = r.recorded(1).await;
    let x = &got[0].exchange;
    assert_eq!(x.method, "POST", "method");
    assert_eq!(
        x.url,
        format!("{}/login?access_token=[redacted]&page=2", server.uri()),
        "url"
    );
    assert_eq!(x.status, 200, "status");
    assert_eq!(
        x.request_body, br#"{"user":"ann","password":"[redacted]"}"#,
        "request body"
    );
    assert_eq!(
        x.response_body, br#"{"token":"[redacted]","id":7}"#,
        "response body"
    );
    assert_eq!(got[0].error, None, "no error");
    let text = har_log(std::slice::from_ref(x));
    assert!(!text.contains(T), "{text}");
}

#[tokio::test]
async fn a_gzip_body_is_relayed_encoded_and_recorded_decoded() {
    let server = MockServer::start().await;
    let packed = gzip(format!(r#"{{"access_token":"{T}"}}"#).as_bytes());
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
    assert_eq!(
        resp.bytes().await.unwrap().as_ref(),
        packed.as_slice(),
        "relayed encoded"
    );
    let got = r.recorded(1).await;
    assert_eq!(
        got[0].exchange.response_body, br#"{"access_token":"[redacted]"}"#,
        "decoded, then redacted"
    );
}

#[tokio::test]
async fn an_unknown_or_broken_encoding_is_recorded_as_its_size() {
    let server = MockServer::start().await;
    for (p, coding, body) in [("/odd", "compress", "xyz"), ("/broken", "gzip", "not gzip")] {
        Mock::given(path(p))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-encoding", coding)
                    .set_body_raw(body, "text/plain"),
            )
            .mount(&server)
            .await;
    }
    let r = run(CaptureOptions::new()).await;
    for p in ["/odd", "/broken"] {
        proxied(&r)
            .get(format!("{}{p}", server.uri()))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    let got = r.recorded(2).await;
    for c in &got {
        let x = &c.exchange;
        assert!(x.response_body.is_empty(), "{}", x.url);
        assert!(
            x.notes.iter().any(|n| n.contains("not recorded")),
            "{:?}",
            x.notes
        );
    }
    let sizes: Vec<_> = got.iter().map(|c| c.exchange.response_size).collect();
    assert!(
        sizes.contains(&Some(3)) && sizes.contains(&Some(8)),
        "{sizes:?}"
    );
}

#[tokio::test]
async fn a_ten_mib_body_streams_through_and_is_recorded_cut() {
    let server = MockServer::start().await;
    let big = "a".repeat(10 * 1024 * 1024);
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(big.clone(), "text/plain"))
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new().body_bytes(1024)).await;
    // Typed, so the cut copy is kept; an untyped cut body is recorded as its size only.
    let resp = proxied(&r)
        .post(server.uri())
        .header("content-type", "text/plain")
        .body(big.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.bytes().await.unwrap().len(),
        big.len(),
        "client got every byte"
    );
    assert_eq!(
        server.received_requests().await.unwrap()[0].body.len(),
        big.len(),
        "upstream got every byte"
    );
    let got = r.recorded(1).await;
    let x = &got[0].exchange;
    assert_eq!(
        (x.request_body.len(), x.request_size),
        (1024, Some(big.len() as u64)),
        "request cut"
    );
    assert_eq!(
        (x.response_body.len(), x.response_size),
        (1024, Some(big.len() as u64)),
        "response cut"
    );
    assert!(x.notes.iter().any(|n| n.contains("cut")), "{:?}", x.notes);
}

#[tokio::test]
async fn past_max_bytes_later_bodies_are_recorded_as_their_size() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("b".repeat(3000), "text/plain"))
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new().max_bytes(4096)).await;
    for _ in 0..3 {
        proxied(&r)
            .get(server.uri())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    let got = r.recorded(3).await;
    assert_eq!(got[0].exchange.response_body.len(), 3000, "first fits");
    for c in &got[1..] {
        assert!(c.exchange.response_body.is_empty(), "size only");
        assert_eq!(c.exchange.response_size, Some(3000), "size kept");
    }
    let limits = r
        .events
        .all()
        .iter()
        .filter(|e| matches!(e, CaptureEvent::Limit(CaptureLimit::Bytes)))
        .count();
    assert_eq!(limits, 1, "one warning");
}

#[tokio::test]
async fn past_max_entries_exchanges_are_relayed_but_not_recorded() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new().max_entries(1)).await;
    for _ in 0..3 {
        let status = proxied(&r).get(server.uri()).send().await.unwrap().status();
        assert_eq!(status.as_u16(), 204, "relayed");
    }
    r.recorded(1).await;
    r.events
        .wait(1, |e| {
            matches!(e, CaptureEvent::Limit(CaptureLimit::Entries))
        })
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let all = r.events.all();
    assert_eq!(
        all.iter()
            .filter(|e| matches!(e, CaptureEvent::Exchange(_)))
            .count(),
        1,
        "{all:?}"
    );
    assert_eq!(
        all.iter()
            .filter(|e| matches!(e, CaptureEvent::Limit(_)))
            .count(),
        1,
        "{all:?}"
    );
}

#[tokio::test]
async fn an_unreachable_upstream_is_an_exchange_with_its_error() {
    let r = run(CaptureOptions::new()).await;
    let dead = crate::common::dead_port();
    proxied(&r)
        .get(format!("http://127.0.0.1:{dead}/x"))
        .send()
        .await
        .unwrap();
    let got = r.recorded(1).await;
    assert_eq!(got[0].exchange.status, 502, "status");
    assert!(got[0].error.is_some(), "error kept");
}

#[tokio::test]
async fn a_websocket_handshake_is_one_exchange() {
    use futures_util::StreamExt as _;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        while ws.next().await.is_some() {}
    });
    let r = run(CaptureOptions::new().upstream(format!("http://{ws_addr}"))).await;
    let tcp = tokio::net::TcpStream::connect(r.addr()).await.unwrap();
    let (_ws, _) = tokio_tungstenite::client_async(format!("ws://{}/chat", r.addr()), tcp)
        .await
        .unwrap();
    let got = r.recorded(1).await;
    assert_eq!(got[0].exchange.status, 101, "the handshake");
    assert_eq!(
        got[0].exchange.url,
        format!("http://{ws_addr}/chat"),
        "the upstream URL"
    );
}
