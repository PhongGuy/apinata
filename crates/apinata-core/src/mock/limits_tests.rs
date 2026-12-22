//! The head and body waits, shortened so they run out in real time. Paused time would jump
//! past socket events a loaded machine has not delivered yet, so these use the clock.

use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::Instant;

use super::testkit::{collection, request};
use super::{MockHandle, MockOptions, start};
use crate::{ContextOptions, VarContext};

const WAIT: Duration = Duration::from_millis(300);

/// Room for a loaded machine past the wait; the point is that the connection ends at all.
const SLACK: Duration = Duration::from_secs(5);

const ROOT: &str = concat!(
    "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    mockScenarios:\n",
    "      - name: slow\n        latency: {min: 900}\n",
);

const OK: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '{\"ok\": true}'\n";

async fn mock() -> (tempfile::TempDir, MockHandle) {
    let (dir, _) = collection(&[
        ("u.yml", &request("u", 1, "GET", "/users", OK)),
        ("p.yml", &request("p", 2, "POST", "/users", OK)),
    ]);
    std::fs::write(dir.path().join("opencollection.yml"), ROOT).unwrap();
    let c = crate::Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    let options = MockOptions::new().port(0).waits(WAIT, WAIT);
    (dir, start(&c, &ctx, options).await.unwrap())
}

/// Reads until the server ends the connection, failing the test if it never does.
async fn read_to_close(tcp: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let read = tokio::time::timeout(WAIT + SLACK, tcp.read_to_end(&mut seen)).await;
    assert!(read.is_ok(), "still open after {:?}", WAIT + SLACK);
    String::from_utf8_lossy(&seen).into_owned()
}

/// Reads one whole response: its head, then the body its `content-length` promises.
async fn read_response(tcp: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !seen.ends_with(b"\r\n\r\n") {
        assert_eq!(tcp.read(&mut byte).await.unwrap(), 1, "ended in a head");
        seen.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&seen).to_lowercase();
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .map_or(0, |v| v.trim().parse::<usize>().unwrap());
    let mut body = vec![0u8; len];
    tcp.read_exact(&mut body).await.unwrap();
    seen.extend_from_slice(&body);
    String::from_utf8_lossy(&seen).into_owned()
}

fn get(path: &str, scenario: Option<&str>) -> String {
    let pick = scenario.map_or(String::new(), |s| format!("x-mock-scenario: {s}\r\n"));
    format!("GET {path} HTTP/1.1\r\nhost: mock\r\n{pick}\r\n")
}

#[test]
fn the_waits_default_to_thirty_seconds() {
    let options = MockOptions::new();
    assert_eq!(options.head_wait, Duration::from_secs(30));
    assert_eq!(options.body_wait, Duration::from_secs(30));
}

#[tokio::test]
async fn a_connection_that_sends_no_head_is_closed_after_the_head_wait() {
    let (_d, h) = mock().await;
    let since = Instant::now();
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    let rest = read_to_close(&mut tcp).await;
    assert_eq!(rest, "");
    assert!(
        since.elapsed() >= WAIT,
        "closed after {:?}",
        since.elapsed()
    );
}

#[tokio::test]
async fn a_half_sent_head_is_closed_after_the_head_wait() {
    let (_d, h) = mock().await;
    let since = Instant::now();
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    tcp.write_all(b"GET /users HTTP/1.1\r\nhost: mock\r\n")
        .await
        .unwrap();
    let rest = read_to_close(&mut tcp).await;
    assert!(
        since.elapsed() >= WAIT,
        "closed after {:?}: {rest}",
        since.elapsed()
    );
    assert!(h.hits().is_empty(), "{:?}", h.hits());
}

#[tokio::test]
async fn an_idle_keep_alive_connection_is_closed_after_the_head_wait() {
    let (_d, h) = mock().await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    tcp.write_all(get("/users", None).as_bytes()).await.unwrap();
    assert!(read_response(&mut tcp).await.starts_with("HTTP/1.1 200"));
    // The wait restarts when the answer is written, a little before it is read here.
    let since = Instant::now();
    read_to_close(&mut tcp).await;
    assert!(
        since.elapsed() >= WAIT / 2,
        "closed after {:?}",
        since.elapsed()
    );
}

#[tokio::test]
async fn a_delay_longer_than_the_head_wait_still_answers() {
    let (_d, h) = mock().await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    let since = Instant::now();
    tcp.write_all(get("/users", Some("slow")).as_bytes())
        .await
        .unwrap();
    let reply = tokio::time::timeout(SLACK, read_response(&mut tcp))
        .await
        .expect("an answer");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(since.elapsed() >= WAIT * 3, "{:?}", since.elapsed());
}

#[tokio::test]
async fn a_stalled_body_is_dropped_after_the_body_wait() {
    let (_d, h) = mock().await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    let since = Instant::now();
    tcp.write_all(b"POST /users HTTP/1.1\r\nhost: mock\r\ncontent-length: 100\r\n\r\n0123456789")
        .await
        .unwrap();
    let reply = read_to_close(&mut tcp).await;
    assert!(reply.starts_with("HTTP/1.1 408"), "{reply}");
    assert!(
        since.elapsed() >= WAIT,
        "gave up after {:?}",
        since.elapsed()
    );
    let statuses: Vec<u16> = h.hits().iter().map(|hit| hit.status).collect();
    assert_eq!(statuses, [408]);
    let line = h.hits()[0].line();
    assert!(
        line.ends_with("POST /users -> 408 (body timed out)"),
        "{line}"
    );
}
