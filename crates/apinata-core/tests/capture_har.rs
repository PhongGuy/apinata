//! The capture's HAR file: only exchanges, redacted, private, atomic, and kept current.
use crate::capture_support::{proxied, run};
use crate::network_support::tls_server;
use apinata_core::capture::{CaptureError, CaptureEvent, CaptureOptions};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const T: &str = "S3cr3t-T0ken-value";

fn entries(path: &std::path::Path) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    v["log"]["entries"].as_array().unwrap().clone()
}

#[tokio::test]
async fn write_har_holds_only_exchanges_redacted_in_a_private_file() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).insert_header("set-cookie", format!("sid={T}")))
        .mount(&server)
        .await;
    let tls = tls_server(false).await;
    let r = run(CaptureOptions::new()).await;
    proxied(&r)
        .get(format!("{}/a?token={T}", server.uri()))
        .bearer_auth(T)
        .send()
        .await
        .unwrap();
    let mut tcp = tokio::net::TcpStream::connect(r.addr()).await.unwrap();
    let authority = format!("127.0.0.1:{}", tls.port);
    tcp.write_all(format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut buf = [0u8; 64];
    let _ = tcp.read(&mut buf).await.unwrap();
    drop(tcp);
    r.recorded(1).await;
    r.events
        .wait(1, |e| matches!(e, CaptureEvent::Tunnel { .. }))
        .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.har");
    r.handle.write_har(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(T), "{text}");
    let list = entries(&path);
    assert_eq!(list.len(), 1, "the tunnel is not an entry");
    assert!(
        list[0]["request"]["url"]
            .as_str()
            .unwrap()
            .starts_with(&server.uri()),
        "{}",
        list[0]
    );
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["capture.har"], "no temporary file left");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "private");
    }
}

#[tokio::test]
async fn write_har_replaces_an_existing_file_and_makes_it_private() {
    let r = run(CaptureOptions::new()).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.har");
    std::fs::write(&path, "old").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    r.handle.write_har(&path).unwrap();
    assert!(
        entries(&path).is_empty(),
        "an empty HAR replaced the old text"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "private after replacing");
    }
}

#[tokio::test]
async fn write_har_into_a_missing_folder_is_a_write_error() {
    let r = run(CaptureOptions::new()).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing").join("x.har");
    let err = r.handle.write_har(&path).expect_err("fails");
    assert!(
        matches!(&err, CaptureError::Write(m) if m.contains("does not exist")),
        "{err:?}"
    );
}

#[tokio::test]
async fn the_autosave_option_keeps_the_file_current() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.har");
    let r = run(CaptureOptions::new().autosave(&path)).await;
    proxied(&r).get(server.uri()).send().await.unwrap();
    r.recorded(1).await;
    for _ in 0..100 {
        if path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(entries(&path).len(), 1, "rewritten within ten seconds");
}

#[tokio::test]
async fn finish_stops_the_proxy_and_returns_the_redacted_har() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let r = run(CaptureOptions::new()).await;
    proxied(&r)
        .get(format!("{}/a?token={T}", server.uri()))
        .send()
        .await
        .unwrap();
    r.recorded(1).await;
    let addr = r.addr();
    let text = r.handle.finish().await;
    assert!(!text.contains(T), "{text}");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let list = v["log"]["entries"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert!(
        list[0]["request"]["url"]
            .as_str()
            .unwrap()
            .starts_with(&server.uri())
    );
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "the listener is closed"
    );
}
