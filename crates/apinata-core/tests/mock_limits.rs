//! The mock's connection cap: connections past it are closed at once and counted. The head
//! and body waits are tested inside the crate, where they can be shortened.

use std::future::Future;
use std::time::Duration;

use apinata_core::mock::{MockHandle, MockOptions, start};
use apinata_core::{Collection, ContextOptions, VarContext};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::time::Instant;

const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

const USERS: &str = "info:\n  name: u\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"/users\"\nexamples:\n  - name: ok\n    response:\n      status: 200\n      body:\n        type: json\n        data: '{\"ok\": true}'\n";

async fn mock(options: MockOptions) -> (tempfile::TempDir, MockHandle) {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
    write("opencollection.yml", ROOT);
    write("u.yml", USERS);
    let c = Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    (dir, start(&c, &ctx, options.port(0)).await.unwrap())
}

/// Fails the test instead of hanging it.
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

fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nhost: mock\r\n\r\n")
}

/// A connection that has been answered once and stays open, so it holds a slot.
async fn held(h: &MockHandle) -> TcpStream {
    let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
    tcp.write_all(get("/users").as_bytes()).await.unwrap();
    let reply = within(
        "the held answer",
        Duration::from_secs(10),
        read_response(&mut tcp),
    )
    .await;
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    tcp
}

/// Asserts the server ends `tcp` without a byte, at once.
async fn assert_closed_at_once(mut tcp: TcpStream) {
    let rest = within(
        "the refused connection",
        Duration::from_secs(5),
        read_to_close(&mut tcp),
    )
    .await;
    assert_eq!(rest, "", "a refused connection got an answer");
}

#[tokio::test]
async fn a_connection_past_the_cap_is_closed_at_once_and_counted() {
    let (_d, h) = mock(MockOptions::new().max_connections(2)).await;
    let _a = held(&h).await;
    let _b = held(&h).await;
    assert_eq!(h.refused_connections(), 0);
    let c = TcpStream::connect(h.addr()).await.unwrap();
    assert_closed_at_once(c).await;
    assert_eq!(h.refused_connections(), 1);
    let d = TcpStream::connect(h.addr()).await.unwrap();
    assert_closed_at_once(d).await;
    assert_eq!(h.refused_connections(), 2);
}

#[tokio::test]
async fn a_closed_connection_frees_its_slot() {
    let (_d, h) = mock(MockOptions::new().max_connections(1)).await;
    let a = held(&h).await;
    assert_closed_at_once(TcpStream::connect(h.addr()).await.unwrap()).await;
    drop(a);
    // The server notices the close a moment later, so a few tries may still be refused.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut tcp = TcpStream::connect(h.addr()).await.unwrap();
        tcp.write_all(get("/users").as_bytes()).await.unwrap();
        let reply = within(
            "the retry",
            Duration::from_secs(5),
            read_to_close_or_answer(&mut tcp),
        )
        .await;
        if reply.starts_with("HTTP/1.1 200") {
            break;
        }
        assert!(Instant::now() < deadline, "the slot was never freed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// One answer, or whatever arrived before the server ended the connection.
async fn read_to_close_or_answer(tcp: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match tcp.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => seen.extend_from_slice(&chunk[..n]),
        }
        if seen.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&seen).into_owned()
}

#[tokio::test]
async fn stop_returns_with_every_slot_held() {
    let (_d, h) = mock(MockOptions::new().max_connections(2)).await;
    let mut a = held(&h).await;
    let mut b = held(&h).await;
    assert_closed_at_once(TcpStream::connect(h.addr()).await.unwrap()).await;
    within("stop", Duration::from_secs(5), h.stop()).await;
    for tcp in [&mut a, &mut b] {
        let rest = within(
            "a held connection after stop",
            Duration::from_secs(5),
            read_to_close(tcp),
        )
        .await;
        assert_eq!(rest, "");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_hundred_fifty_six_keep_alive_clients_all_get_answers_under_the_default_cap() {
    let (_d, h) = mock(MockOptions::new()).await;
    // Every client connects before any sends, so all 256 are open at once.
    let mut clients = Vec::new();
    for _ in 0..256 {
        clients.push(TcpStream::connect(h.addr()).await.unwrap());
    }
    let mut runs = tokio::task::JoinSet::new();
    for mut tcp in clients {
        runs.spawn(async move {
            for _ in 0..2 {
                tcp.write_all(get("/users").as_bytes()).await.unwrap();
                let reply = read_response(&mut tcp).await;
                assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
            }
            tcp
        });
    }
    let held = within("256 clients", Duration::from_secs(30), runs.join_all()).await;
    assert_eq!(held.len(), 256);
    assert_eq!(h.refused_connections(), 0);
    assert_eq!(h.hits().len(), 512);
}

#[tokio::test]
async fn a_cap_past_what_a_semaphore_holds_still_starts_and_answers() {
    let (_d, h) = mock(MockOptions::new().max_connections(usize::MAX)).await;
    let _a = held(&h).await;
}

#[tokio::test]
async fn the_handle_reports_the_limit_it_runs_under() {
    let (_d, h) = mock(MockOptions::new().max_connections(3)).await;
    assert_eq!(h.max_connections(), 3);
    let (_d, h) = mock(MockOptions::new()).await;
    assert_eq!(
        h.max_connections(),
        apinata_core::mock::DEFAULT_MAX_CONNECTIONS
    );
}
