//! Mock scenarios that end the connection: closed or reset before the answer, or partway
//! through the body. Exact error kinds and byte counts are checked on Linux only; a reset
//! elsewhere may throw away bytes the client had not read yet.

use std::future::Future;
use std::time::Duration;

use crate::common::resolved_one;
use apinata_core::mock::{MockFault, MockHandle, MockHit, MockOptions, start};
use apinata_core::{Collection, ContextOptions, ExecError, ExecOptions, Executor, VarContext};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const ROOT: &str = concat!(
    "opencollection: \"1.0.0\"\ninfo:\n  name: t\nextensions:\n  apinata:\n    mockScenarios:\n",
    "      - name: close-now\n        disconnect: {percent: 100, mode: close}\n",
    "      - name: reset-now\n        disconnect: {percent: 100, mode: reset}\n",
    "      - name: close-cut\n        disconnect: {percent: 100, mode: close, afterBytes: 10}\n",
    "      - name: reset-cut\n        disconnect: {percent: 100, mode: reset, afterBytes: 10}\n",
    "      - name: cut-far\n        disconnect: {percent: 100, mode: close, afterBytes: 100000}\n",
    "      - name: cut-big\n        disconnect: {percent: 100, mode: close, afterBytes: 14000000}\n",
    "      - name: stall-reset\n        latency: {min: 30000}\n        disconnect: {percent: 100, mode: reset}\n",
    "      - name: stall-close\n        latency: {min: 30000}\n        disconnect: {percent: 100, mode: close, afterBytes: 10}\n",
);

/// The body every `/users` example answers.
const BODY: &str = "{\"ok\": true, \"pad\": \"0123456789abcdefghij\"}";

fn req(name: &str, seq: u32, method: &str, url: &str, body: Option<&str>) -> String {
    let body = body.map_or(String::new(), |b| {
        format!("      body:\n        type: json\n        data: '{b}'\n")
    });
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: {method}\n  url: \"{url}\"\nexamples:\n  - name: ok\n    response:\n      status: 200\n{body}"
    )
}

async fn mock(scenario: Option<&str>) -> (tempfile::TempDir, MockHandle) {
    mock_with(scenario, None).await
}

/// The mock, with a `/big` route answering `big` when given.
async fn mock_with(scenario: Option<&str>, big: Option<&str>) -> (tempfile::TempDir, MockHandle) {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.path().join(name), text).unwrap();
    write("opencollection.yml", ROOT.to_string());
    write("u.yml", req("u", 1, "GET", "/users", Some(BODY)));
    write("p.yml", req("p", 2, "POST", "/users", Some(BODY)));
    write("e.yml", req("e", 3, "GET", "/empty", None));
    write("h.yml", req("h", 5, "HEAD", "/users", Some(BODY)));
    write("c.yml", req("c", 6, "CONNECT", "/", Some(BODY)));
    if let Some(big) = big {
        write("b.yml", req("b", 4, "GET", "/big", Some(big)));
    }
    let c = Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    let options = MockOptions::new()
        .port(0)
        .scenario(scenario.map(str::to_string));
    (dir, start(&c, &ctx, options).await.unwrap())
}

/// Fails the test instead of hanging the suite when a connection is never ended.
async fn within<T>(what: &str, f: impl Future<Output = T>) -> T {
    match tokio::time::timeout(Duration::from_secs(10), f).await {
        Ok(v) => v,
        Err(_) => panic!("{what} did not finish in 10 s"),
    }
}

/// One send through a fresh client, so nothing is sent a second time on a stale connection.
async fn send(h: &MockHandle, method: &str, path: &str) -> Result<u16, ExecError> {
    let exec = Executor::new(ExecOptions::new()).unwrap();
    send_on(&exec, h, method, path).await
}

async fn send_on(
    exec: &Executor,
    h: &MockHandle,
    method: &str,
    path: &str,
) -> Result<u16, ExecError> {
    let url = format!("http://{}{path}", h.addr());
    let sent = within("the send", exec.send(&resolved_one(method, &url, "", ""))).await;
    sent.map(|r| r.status())
}

/// Writes `request` on a new connection and reads until the server ends it: what arrived, and
/// the error the read ended with when it was not a clean end.
async fn raw(h: &MockHandle, request: &str) -> (String, Option<std::io::ErrorKind>) {
    let mut tcp = tokio::net::TcpStream::connect(h.addr()).await.unwrap();
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let ended = within("the read", tcp.read_to_end(&mut seen)).await;
    (
        String::from_utf8_lossy(&seen).into_owned(),
        ended.err().map(|e| e.kind()),
    )
}

fn get(path: &str, scenario: Option<&str>) -> String {
    let pick = scenario.map_or(String::new(), |s| format!("x-mock-scenario: {s}\r\n"));
    format!("GET {path} HTTP/1.1\r\nhost: mock\r\n{pick}\r\n")
}

fn last(h: &MockHandle) -> MockHit {
    h.hits().pop().expect("a hit")
}

/// A cut answer on Linux: the head, the promised length and exactly `received` body bytes.
#[track_caller]
fn assert_cut(sent: &Result<u16, ExecError>, received: u64) {
    match sent {
        Err(ExecError::BodyCut { cut, .. }) => {
            assert_eq!(cut.status, 200);
            assert_eq!(cut.expected, Some(BODY.len() as u64));
            if cfg!(target_os = "linux") {
                assert_eq!(cut.received, received);
            } else {
                assert!(cut.received <= received, "{}", cut.received);
            }
        }
        Err(ExecError::Transport { .. }) if !cfg!(target_os = "linux") => {}
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_close_before_the_answer_fails_the_send_and_logs_closed() {
    let (_d, h) = mock(Some("close-now")).await;
    let sent = send(&h, "GET", "/users").await;
    assert!(matches!(sent, Err(ExecError::Transport { .. })), "{sent:?}");
    assert_eq!(h.hits().len(), 1, "a fresh connection is not tried twice");
    let hit = last(&h);
    assert_eq!(
        (hit.fault, hit.body_sent, hit.status),
        (Some(MockFault::Closed), None, 200)
    );
    assert!(
        hit.line()
            .ends_with("u.yml / ok [close-now: closed before answering]"),
        "{}",
        hit.line()
    );
    // On the wire: no byte at all, then a clean end.
    let (seen, error) = raw(&h, &get("/users", None)).await;
    assert_eq!(seen, "");
    if cfg!(target_os = "linux") {
        assert_eq!(error, None);
    }
}

#[tokio::test]
async fn a_reset_before_the_answer_fails_the_send_and_logs_reset() {
    let (_d, h) = mock(Some("reset-now")).await;
    let sent = send(&h, "GET", "/users").await;
    assert!(matches!(sent, Err(ExecError::Transport { .. })), "{sent:?}");
    let hit = last(&h);
    assert_eq!(
        (hit.fault, hit.body_sent, hit.status),
        (Some(MockFault::Reset), None, 200)
    );
    assert!(
        hit.line().ends_with("[reset-now: reset before answering]"),
        "{}",
        hit.line()
    );
    let (seen, error) = raw(&h, &get("/users", None)).await;
    assert_eq!(seen, "");
    if cfg!(target_os = "linux") {
        assert_eq!(error, Some(std::io::ErrorKind::ConnectionReset));
    } else {
        assert!(error.is_some(), "a reset is not a clean end");
    }
}

#[tokio::test]
async fn a_close_after_ten_bytes_cuts_the_body_and_keeps_the_promised_length() {
    let (_d, h) = mock(Some("close-cut")).await;
    let from = std::time::Instant::now();
    let sent = send(&h, "GET", "/users").await;
    assert_cut(&sent, 10);
    // The cut follows the flush; it does not sit out the wait meant for a stuck client.
    assert!(
        from.elapsed() < Duration::from_secs(3),
        "{:?}",
        from.elapsed()
    );
    let hit = last(&h);
    assert_eq!(
        (hit.fault, hit.body_sent, hit.status),
        (Some(MockFault::Closed), Some(10), 200)
    );
    let tail = format!("[close-cut: closed after 10 of {} body bytes]", BODY.len());
    assert!(hit.line().ends_with(&tail), "{}", hit.line());
    // On the wire: the whole head, the first ten body bytes, then a clean end.
    let (seen, error) = raw(&h, &get("/users", None)).await;
    let (head, body) = seen.split_once("\r\n\r\n").expect("a whole head");
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let length = format!("content-length: {}", BODY.len());
    assert!(head.to_lowercase().contains(&length), "{head}");
    assert_eq!((body, error), (&BODY[..10], None));
}

#[tokio::test]
async fn a_reset_after_ten_bytes_cuts_the_body_with_a_reset() {
    let (_d, h) = mock(Some("reset-cut")).await;
    let sent = send(&h, "GET", "/users").await;
    assert_cut(&sent, 10);
    let hit = last(&h);
    assert_eq!(
        (hit.fault, hit.body_sent),
        (Some(MockFault::Reset), Some(10))
    );
    let (seen, error) = raw(&h, &get("/users", None)).await;
    if cfg!(target_os = "linux") {
        assert!(
            seen.ends_with(&format!("\r\n\r\n{}", &BODY[..10])),
            "{seen}"
        );
        assert_eq!(error, Some(std::io::ErrorKind::ConnectionReset));
    } else {
        assert!(error.is_some(), "a reset is not a clean end");
    }
}

#[tokio::test]
async fn a_byte_count_past_the_body_is_cut_one_byte_short() {
    let (_d, h) = mock(Some("cut-far")).await;
    let most = BODY.len() as u64 - 1;
    assert_cut(&send(&h, "GET", "/users").await, most);
    assert_eq!(last(&h).body_sent, Some(most));
}

#[tokio::test]
async fn an_empty_body_is_answered_whole_and_then_the_connection_ends() {
    let (_d, h) = mock(Some("close-cut")).await;
    let (seen, _) = raw(&h, &get("/empty", None)).await;
    assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
    assert!(seen.ends_with("\r\n\r\n"), "{seen}");
    let hit = last(&h);
    assert_eq!(
        (hit.fault, hit.body_sent),
        (Some(MockFault::Closed), Some(0))
    );
}

#[tokio::test]
async fn an_answer_with_no_body_to_cut_ends_cleanly_even_when_a_reset_was_asked_for() {
    let (_d, h) = mock(Some("reset-cut")).await;
    let head = "HEAD /users HTTP/1.1\r\nhost: mock\r\n\r\n".to_string();
    for request in [get("/empty", None), head] {
        let (seen, error) = raw(&h, &request).await;
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
        assert!(seen.ends_with("\r\n\r\n"), "{seen}");
        // A reset after the whole answer could throw the answer away before it is read.
        assert_eq!(error, None, "{request}");
        let hit = last(&h);
        assert_eq!(
            (hit.fault, hit.body_sent),
            (Some(MockFault::Closed), Some(0))
        );
        assert!(
            hit.line()
                .ends_with("[reset-cut: closed after 0 of 0 body bytes]"),
            "{}",
            hit.line()
        );
    }
}

#[tokio::test]
async fn a_connect_answer_has_no_body_to_cut_and_ends_cleanly_in_both_modes() {
    for scenario in ["close-cut", "reset-cut"] {
        let (_d, h) = mock(Some(scenario)).await;
        let connect = "CONNECT mock:443 HTTP/1.1\r\nhost: mock\r\n\r\n";
        let (seen, error) = raw(&h, connect).await;
        assert!(seen.starts_with("HTTP/1.1 200"), "{scenario}: {seen}");
        assert_eq!(error, None, "{scenario}");
        let hit = last(&h);
        assert_eq!(hit.method, "CONNECT", "{scenario}");
        assert_eq!(
            (hit.fault, hit.body_sent),
            (Some(MockFault::Closed), Some(0)),
            "{scenario}"
        );
    }
}

#[tokio::test]
async fn a_cut_works_on_a_connection_that_already_answered() {
    let (_d, h) = mock(None).await;
    let exec = Executor::new(ExecOptions::new()).unwrap();
    assert_eq!(send_on(&exec, &h, "POST", "/users").await.unwrap(), 200);
    h.set_scenario(Some("close-cut")).unwrap();
    assert_cut(&send_on(&exec, &h, "POST", "/users").await, 10);
    assert_eq!(h.hits().len(), 2);
}

#[tokio::test]
async fn a_drop_on_a_reused_connection_is_sent_again_for_a_get_but_not_a_post() {
    for (method, hits_after_drop) in [("POST", 1), ("GET", 2)] {
        let (_d, h) = mock(None).await;
        let exec = Executor::new(ExecOptions::new()).unwrap();
        assert_eq!(send_on(&exec, &h, method, "/users").await.unwrap(), 200);
        h.set_scenario(Some("close-now")).unwrap();
        let sent = send_on(&exec, &h, method, "/users").await;
        assert!(sent.is_err(), "{method}: {sent:?}");
        assert_eq!(h.hits().len(), 1 + hits_after_drop, "{method}");
    }
}

#[tokio::test]
async fn the_second_of_two_pipelined_requests_is_cut_and_the_first_is_whole() {
    let (_d, h) = mock(None).await;
    let both = format!(
        "{}{}",
        get("/users", None),
        get("/users", Some("close-cut"))
    );
    let (seen, _) = raw(&h, &both).await;
    let whole = format!("\r\n\r\n{BODY}HTTP/1.1 200");
    assert!(seen.contains(&whole), "{seen}");
    assert!(
        seen.ends_with(&format!("\r\n\r\n{}", &BODY[..10])),
        "{seen}"
    );
    assert_eq!(h.hits().len(), 2);
}

#[tokio::test]
async fn a_cut_whose_client_never_reads_still_ends_the_connection() {
    // More is to be sent than the system will buffer for a client that is not reading, so
    // the flush the cut waits for cannot finish; the cut has to give up on it.
    let big = format!("\"{}\"", "a".repeat(16_000_000));
    let (_d, h) = mock_with(Some("cut-big"), Some(&big)).await;
    // A fixed small receive buffer, so the system cannot grow it to take the whole answer.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(64 * 1024).unwrap();
    let mut tcp = socket.connect(h.addr()).await.unwrap();
    tcp.write_all(get("/big", None).as_bytes()).await.unwrap();
    // Well past the five seconds the server waits, so a slow machine does not start the
    // read while the server is still waiting.
    tokio::time::sleep(Duration::from_secs(8)).await;
    let mut seen = Vec::new();
    let _ = within("the read", tcp.read_to_end(&mut seen)).await;
    // Had the server waited for the client, all 14 MB would arrive now.
    assert!(seen.len() < 14_000_000, "{}", seen.len());
    assert!(seen.starts_with(b"HTTP/1.1 200"));
    assert_eq!(last(&h).body_sent, Some(14_000_000));
    assert_eq!(h.unread_answers(), 1);
}

/// Opens `count` connections that each send a request under `scenario`, and waits until the
/// server has logged them all.
async fn waiting(h: &MockHandle, scenario: &str, count: usize) -> Vec<tokio::net::TcpStream> {
    let mut held = Vec::new();
    for _ in 0..count {
        let mut tcp = tokio::net::TcpStream::connect(h.addr()).await.unwrap();
        let request = get("/users", Some(scenario));
        tcp.write_all(request.as_bytes()).await.unwrap();
        held.push(tcp);
    }
    within("the hits", async {
        while h.hits().len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    held
}

#[tokio::test]
async fn stop_returns_at_once_and_ends_the_connections_still_waiting() {
    for scenario in ["stall-reset", "stall-close"] {
        let (_d, h) = mock(None).await;
        let held = waiting(&h, scenario, 3).await;
        let stopping = tokio::time::timeout(Duration::from_secs(2), h.stop()).await;
        assert!(stopping.is_ok(), "{scenario}: stop waited for the stall");
        for mut tcp in held {
            let mut seen = Vec::new();
            let ended = within("the read after stop", tcp.read_to_end(&mut seen)).await;
            assert!(seen.is_empty(), "{scenario}: {seen:?}");
            // A reset that was planned is still a reset when stop gets there first.
            if cfg!(target_os = "linux") {
                let reset = Some(std::io::ErrorKind::ConnectionReset);
                let want = if scenario == "stall-reset" {
                    reset
                } else {
                    None
                };
                assert_eq!(ended.err().map(|e| e.kind()), want, "{scenario}");
            }
        }
    }
}

#[tokio::test]
async fn dropping_the_handle_ends_the_connections_still_waiting() {
    let (_d, h) = mock(None).await;
    let held = waiting(&h, "stall-close", 2).await;
    drop(h);
    for mut tcp in held {
        let mut seen = Vec::new();
        let _ = within("the read after drop", tcp.read_to_end(&mut seen)).await;
        assert!(seen.is_empty(), "{seen:?}");
    }
}
