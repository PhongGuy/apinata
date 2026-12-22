//! The mock's limits: a connection that sends no request head, or stalls its body, is closed
//! after 30 s, and connections past the cap are closed at once and counted. The timeout tests
//! run on paused time, so the 30 s pass at once.

use std::future::Future;
use std::time::Duration;

use apinata_core::mock::{MockHandle, MockOptions, start};
use apinata_core::{Collection, ContextOptions, VarContext};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::Instant;

const ROOT: &str = concat!(
    "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    mockScenarios:\n",
    "      - name: slow\n        latency: {min: 60000}\n",
);

const USERS: &str = "info:\n  name: u\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"/users\"\nexamples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '{\"ok\": true}'\n";

const POST: &str = "info:\n  name: p\n  type: http\n  seq: 2\nhttp:\n  method: POST\n  url: \"/users\"\nexamples:\n  - name: ok\n    response:\n      status: 201\n";

/// The head wait the server promises, in the virtual time of a paused test.
const HEAD_WAIT: Duration = Duration::from_secs(30);

async fn mock(options: MockOptions) -> (tempfile::TempDir, MockHandle) {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    write("opencollection.yml", ROOT);
    write("u.yml", USERS);
    write("p.yml", POST);
    let c = Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    (dir, start(&c, &ctx, options.port(0)).await.unwrap())
}

/// Fails the test instead of hanging it; generous, since paused time passes at once.
async fn within<T>(what: &str, limit: Duration, f: impl Future<Output = T>) -> T {
    match tokio::time::timeout(limit, f).await {
        Ok(v) => v,
        Err(_) => panic!("{what} was still going after {limit:?}"),
    }
}

/// Reads until the server ends the connection; a reset counts as an end too.
async fn read_to_close(tcp: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let _ = tcp.read_to_end(&mut seen).await;
    String::from_utf8_lossy(&seen).into_owned()
}

/// Reads one whole response off a keep-alive connection: its head, then the body its
/// `content-length` promises.
async fn read_response(tcp: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let mut byte = [0u8; 1];
    while !seen.ends_with(b"\r\n\r\n") {
        let n = tcp.read(&mut byte).await.unwrap();
        assert_eq!(n, 1, "the connection ended inside a head: {seen:?}");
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

/// Asserts the server closed `tcp` once the head wait ran out, and not before.
async fn assert_closed_after_head_wait(mut tcp: TcpStream, since: Instant) {
    let rest = within(
        "the idle connection",
        HEAD_WAIT * 10,
        read_to_close(&mut tcp),
    )
    .await;
    let waited = since.elapsed();
    assert!(waited >= HEAD_WAIT, "closed after only {waited:?}: {rest}");
    assert!(waited < HEAD_WAIT * 2, "closed only after {waited:?}");
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_connection_that_sends_no_head_is_closed_after_the_head_wait() {
    let (_d, h) = mock(MockOptions::new()).await;
    let tcp = TcpStream::connect(h.addr()).await.unwrap();
    assert_closed_after_head_wait(tcp, Instant::now()).await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_half_sent_head_is_closed_after_the_head_wait() {
    let (_d, h) = mock(MockOptions::new()).await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    let since = Instant::now();
    tcp.write_all(b"GET /users HTTP/1.1\r\nhost: mock\r\n")
        .await
        .unwrap();
    assert_closed_after_head_wait(tcp, since).await;
    assert!(h.hits().is_empty(), "{:?}", h.hits());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_idle_keep_alive_connection_is_closed_after_the_head_wait() {
    let (_d, h) = mock(MockOptions::new()).await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    tcp.write_all(get("/users", None).as_bytes()).await.unwrap();
    let reply = within("the answer", HEAD_WAIT, read_response(&mut tcp)).await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert_closed_after_head_wait(tcp, Instant::now()).await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_delay_longer_than_the_head_wait_still_answers() {
    let (_d, h) = mock(MockOptions::new()).await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    let since = Instant::now();
    tcp.write_all(get("/users", Some("slow")).as_bytes())
        .await
        .unwrap();
    let reply = within("the slow answer", HEAD_WAIT * 10, read_response(&mut tcp)).await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(
        since.elapsed() >= Duration::from_secs(60),
        "{:?}",
        since.elapsed()
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_stalled_body_is_dropped_after_the_body_wait() {
    let (_d, h) = mock(MockOptions::new()).await;
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    let since = Instant::now();
    tcp.write_all(b"POST /users HTTP/1.1\r\nhost: mock\r\ncontent-length: 100\r\n\r\n0123456789")
        .await
        .unwrap();
    let reply = within("the stalled body", HEAD_WAIT * 10, read_to_close(&mut tcp)).await;
    let waited = since.elapsed();
    assert!(reply.starts_with("HTTP/1.1 408"), "{reply}");
    assert!(
        waited >= Duration::from_secs(30),
        "gave up after only {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(60),
        "gave up only after {waited:?}"
    );
    let statuses: Vec<u16> = h.hits().iter().map(|hit| hit.status).collect();
    assert_eq!(statuses, [408]);
    let line = h.hits()[0].line();
    assert!(
        line.ends_with("POST /users -> 408 (body timed out)"),
        "{line}"
    );
}
