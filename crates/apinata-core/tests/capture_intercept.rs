//! HTTPS interception: CONNECT tunnels to listed hosts, decrypted with the per-capture CA.
use crate::capture_support::{Running, run};
use crate::network_support::{test_roots, tls_server};
use apinata_core::capture::{self, CaptureError, CaptureEvent, CaptureOptions};
use base64::Engine as _;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

#[tokio::test]
async fn bad_intercept_lists_are_refused_before_binding() {
    // Holding the port proves the refusal comes first: a bind would fail with `Bind`.
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    for bad in [
        "",
        "127.0.0.1",
        "[::1]",
        "::1",
        "*.a.test",
        "a.test:443",
        "https://a.test",
        "a.test/x",
        "unix:/tmp/s",
        "a..test",
    ] {
        let options = CaptureOptions::new().port(port).intercept(vec![bad.into()]);
        match capture::start(options, |_| {}).await {
            Err(CaptureError::Intercept(why)) => assert!(why.contains(bad), "{bad:?}: {why}"),
            Err(other) => panic!("{bad:?}: {other:?}"),
            Ok(_) => panic!("{bad:?} accepted"),
        }
    }
    let options = CaptureOptions::new()
        .port(port)
        .upstream("http://127.0.0.1:1")
        .intercept(vec!["a.test".into()]);
    match capture::start(options, |_| {}).await {
        Err(CaptureError::Intercept(why)) => assert!(why.contains("upstream"), "{why}"),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("accepted with an upstream"),
    }
}

#[tokio::test]
async fn the_ca_is_offered_only_while_intercepting() {
    let plain = run(CaptureOptions::new()).await;
    assert!(plain.handle.ca_pem().is_none() && plain.handle.spki_pin().is_none());
    let r = run(CaptureOptions::new().intercept(vec!["localhost".into()])).await;
    let pem = r.handle.ca_pem().expect("a CA while intercepting");
    assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"), "{pem}");
    assert!(!pem.contains("PRIVATE"), "no key in the PEM");
    let pin = r.handle.spki_pin().expect("a pin while intercepting");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&pin)
            .unwrap()
            .len(),
        32
    );
    let other = run(CaptureOptions::new().intercept(vec!["localhost".into()])).await;
    assert_ne!(
        other.handle.ca_pem(),
        Some(pem),
        "each capture has its own CA"
    );
}

const H1: &[&[u8]] = &[b"http/1.1"];

fn intercepting() -> CaptureOptions {
    // The test upstream's certificate is from the test PKI, which no platform root signs.
    CaptureOptions::new()
        .intercept(vec!["localhost".into()])
        .insecure(true)
}

async fn read_head<S: AsyncRead + Unpin>(s: &mut S) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(s.read(&mut byte).await.unwrap(), 1, "closed mid-head");
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

/// A CONNECT tunnel to `authority` through the proxy, after its 200.
async fn tunnel(r: &Running, authority: &str) -> TcpStream {
    let mut tcp = TcpStream::connect(r.addr()).await.unwrap();
    tcp.write_all(format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let head = read_head(&mut tcp).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    tcp
}

/// A TLS client trusting only `roots`, offering `alpn`.
fn client(roots: RootCertStore, alpn: &[&[u8]]) -> TlsConnector {
    let mut config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    TlsConnector::from(Arc::new(config))
}

fn ca_roots(r: &Running) -> RootCertStore {
    let mut roots = RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(r.handle.ca_pem().expect("CA").as_bytes()) {
        roots.add(cert.unwrap()).unwrap();
    }
    roots
}

fn localhost() -> ServerName<'static> {
    ServerName::try_from("localhost").unwrap()
}

/// Writes `request` and reads until `done` holds or the stream ends, within ten seconds.
async fn exchange<S>(s: &mut S, request: &str, done: impl Fn(&str) -> bool) -> String
where
    S: AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    let read = async {
        while !done(&String::from_utf8_lossy(&out)) {
            match s.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("an answer");
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn a_listed_host_is_decrypted_recorded_and_redacted() {
    let upstream = tls_server(false).await;
    let r = run(intercepting()).await;
    let authority = format!("localhost:{}", upstream.port);
    let tcp = tunnel(&r, &authority).await;
    let mut tls = client(ca_roots(&r), H1)
        .connect(localhost(), tcp)
        .await
        .expect("trusted");
    let request = format!(
        "GET /data?x=1 HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer abc\r\nConnection: close\r\n\r\n"
    );
    let reply = exchange(&mut tls, &request, |s| s.ends_with("ok")).await;
    assert!(
        reply.starts_with("HTTP/1.1 200") && reply.ends_with("ok"),
        "{reply}"
    );
    let x = &r.recorded(1).await[0];
    assert_eq!(x.exchange.url, format!("https://{authority}/data?x=1"));
    assert_eq!(x.exchange.status, 200);
    let auth = x
        .exchange
        .request_headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.as_str());
    assert_eq!(auth, Some("Bearer [redacted]"), "the redactor ran");
    r.events
        .wait(
            1,
            |e| matches!(e, CaptureEvent::Intercepted { authority: a } if *a == authority),
        )
        .await;
    assert!(
        !r.events
            .all()
            .iter()
            .any(|e| matches!(e, CaptureEvent::Tunnel { .. })),
        "no Tunnel"
    );
}

#[tokio::test]
async fn a_client_without_sni_gets_the_connect_host() {
    let upstream = tls_server(false).await;
    let r = run(intercepting()).await;
    let authority = format!("localhost:{}", upstream.port);
    let tcp = tunnel(&r, &authority).await;
    let mut config = ClientConfig::builder()
        .with_root_certificates(ca_roots(&r))
        .with_no_client_auth();
    config.enable_sni = false;
    let tls = TlsConnector::from(Arc::new(config))
        .connect(localhost(), tcp)
        .await;
    assert!(
        tls.is_ok(),
        "served the leaf for the CONNECT host: {:?}",
        tls.err()
    );
}

#[tokio::test]
async fn an_unlisted_host_stays_a_blind_tunnel() {
    let upstream = tls_server(false).await;
    let r = run(CaptureOptions::new().intercept(vec!["a.test".into()])).await;
    let authority = format!("localhost:{}", upstream.port);
    let tcp = tunnel(&r, &authority).await;
    let mut tls = client(test_roots(), H1)
        .connect(localhost(), tcp)
        .await
        .expect("the upstream's own cert");
    let reply = exchange(&mut tls, "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n", |s| {
        s.ends_with("ok")
    })
    .await;
    assert!(reply.ends_with("ok"), "{reply}");
    drop(tls);
    r.events
        .wait(
            1,
            |e| matches!(e, CaptureEvent::Tunnel { authority: a, .. } if *a == authority),
        )
        .await;
    let all = r.events.all();
    assert!(
        !all.iter().any(|e| matches!(
            e,
            CaptureEvent::Intercepted { .. } | CaptureEvent::Exchange(_)
        )),
        "{all:?}"
    );
}

#[tokio::test]
async fn stop_ends_an_open_intercepted_connection() {
    let upstream = tls_server(false).await;
    let r = run(intercepting()).await;
    let tcp = tunnel(&r, &format!("localhost:{}", upstream.port)).await;
    let mut tls = client(ca_roots(&r), H1)
        .connect(localhost(), tcp)
        .await
        .expect("trusted");
    r.events
        .wait(1, |e| matches!(e, CaptureEvent::Intercepted { .. }))
        .await;
    r.handle.stop().await;
    let mut byte = [0u8; 1];
    let ended = tokio::time::timeout(Duration::from_secs(5), tls.read(&mut byte)).await;
    assert!(matches!(ended, Ok(Ok(0)) | Ok(Err(_))), "closed: {ended:?}");
}
