//! The head, body and write waits, shortened so they run out in real time. Paused time would jump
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

/// The slow reader's answer size, and how much it reads how often.
const SLOW_BIG: usize = BIG;
const SLOW_CHUNK: usize = 64 * 1024;
const SLOW_EVERY: Duration = Duration::from_millis(10);

const ROOT: &str = concat!(
    "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    mockScenarios:\n",
    "      - name: slow\n        latency: {min: 900}\n",
);

const OK: &str = "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '{\"ok\": true}'\n";

async fn mock() -> (tempfile::TempDir, MockHandle) {
    mock_with(0, MockOptions::new().write_wait(WAIT)).await
}

/// The mock with short head and body waits on top of `options`, and a `/big` route answering
/// a JSON string of `big` bytes when `big` is not 0.
async fn mock_with(big: usize, options: MockOptions) -> (tempfile::TempDir, MockHandle) {
    let big_body = format!(
        "examples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '\"{}\"'\n",
        "a".repeat(big)
    );
    let mut files = vec![
        ("u.yml", request("u", 1, "GET", "/users", OK)),
        ("p.yml", request("p", 2, "POST", "/users", OK)),
    ];
    if big > 0 {
        files.push(("b.yml", request("b", 3, "GET", "/big", &big_body)));
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let (dir, _) = collection(&files);
    std::fs::write(dir.path().join("opencollection.yml"), ROOT).unwrap();
    let c = crate::Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    let options = options.port(0).waits(WAIT, WAIT);
    (dir, start(&c, &ctx, options).await.unwrap())
}

/// Far more than the system buffers for a client that is not reading.
const BIG: usize = 16_000_000;

/// A client with a fixed small receive buffer, so the system cannot grow it to take a whole
/// large answer, that has asked for `/big`.
async fn asking_for_big(h: &MockHandle) -> TcpStream {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(64 * 1024).unwrap();
    let mut tcp = socket.connect(h.addr()).await.unwrap();
    tcp.write_all(get("/big", None).as_bytes()).await.unwrap();
    tcp
}

/// Waits until the server has given up on `count` unread answers, failing if it never does.
async fn until_unread(h: &MockHandle, count: u64) {
    let waited = tokio::time::timeout(WAIT + SLACK, async {
        while h.unread_answers() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(waited.is_ok(), "unread answers: {}", h.unread_answers());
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

#[test]
fn the_write_wait_defaults_to_a_minute() {
    assert_eq!(MockOptions::new().write_wait, Duration::from_secs(60));
}

#[tokio::test]
async fn an_answer_the_client_never_reads_is_given_up_after_the_write_wait() {
    let (_d, h) = mock_with(BIG, MockOptions::new().write_wait(WAIT)).await;
    let mut tcp = asking_for_big(&h).await;
    until_unread(&h, 1).await;
    // Had the server kept waiting for the client, the whole answer would arrive now.
    let mut seen = Vec::new();
    let read = tokio::time::timeout(SLACK, tcp.read_to_end(&mut seen)).await;
    assert!(read.is_ok(), "still open after the write wait");
    assert!(seen.starts_with(b"HTTP/1.1 200"));
    assert!(seen.len() < BIG, "{}", seen.len());
    assert_eq!(h.unread_answers(), 1);
}

#[tokio::test]
async fn a_client_that_never_reads_frees_its_slot_for_the_next() {
    let options = MockOptions::new().write_wait(WAIT).max_connections(1);
    let (_d, h) = mock_with(BIG, options).await;
    let _stalled = asking_for_big(&h).await;
    until_unread(&h, 1).await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    tcp.write_all(get("/users", None).as_bytes()).await.unwrap();
    let reply = tokio::time::timeout(SLACK, read_response(&mut tcp))
        .await
        .expect("an answer");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert_eq!(h.refused_connections(), 0);
}

#[tokio::test]
async fn a_slow_reader_that_keeps_reading_gets_the_whole_answer() {
    // The pace leaves each stall far shorter than the wait, while the whole read outlasts it.
    let write_wait = Duration::from_secs(2);
    let (_d, h) = mock_with(SLOW_BIG, MockOptions::new().write_wait(write_wait)).await;
    let since = Instant::now();
    let mut tcp = asking_for_big(&h).await;
    let mut seen = Vec::new();
    let mut chunk = vec![0u8; SLOW_CHUNK];
    loop {
        let n = tcp.read(&mut chunk).await.unwrap();
        if n == 0 {
            break;
        }
        seen.extend_from_slice(&chunk[..n]);
        if seen.ends_with(b"\"") && seen.len() > SLOW_BIG {
            break;
        }
        tokio::time::sleep(SLOW_EVERY).await;
    }
    let head_end = seen.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert_eq!(seen.len() - head_end, SLOW_BIG + 2, "the body was cut");
    assert!(since.elapsed() > write_wait, "{:?}", since.elapsed());
    assert_eq!(h.unread_answers(), 0);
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
    // The keep-alive wait starts only once the answer is written, so it ends after this.
    let since = Instant::now();
    tcp.write_all(get("/users", None).as_bytes()).await.unwrap();
    assert!(read_response(&mut tcp).await.starts_with("HTTP/1.1 200"));
    read_to_close(&mut tcp).await;
    assert!(
        since.elapsed() >= WAIT,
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
