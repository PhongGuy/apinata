//! `apinata ws` stops: count, idle, max time, --follow and Ctrl+C.

use crate::cli_ws::{collection, received, ws};
use crate::common::apinata_std;
use crate::common::ws_peer::{Frame, Script, Then, peer};
use std::time::{Duration, Instant};

fn texts(words: &[&str]) -> Vec<Frame> {
    words.iter().map(|w| Frame::Text((*w).to_owned())).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn count_stops_after_exactly_n_received_messages() {
    let p = peer(Script::open(Then::Say(texts(&["a", "b", "c"])))).await;
    let r = ws(
        &collection(&p.ws("/ws"), "", ""),
        &["--no-messages", "--count", "2"],
    )
    .await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(received(&r.stdout), ["a", "b"]);
    assert!(
        r.stdout.ends_with("* closed by client 1000\n"),
        "{}",
        r.stdout
    );
    assert!(
        r.stderr.contains("ended: count (2 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_stops_once_nothing_arrives_and_defaults_to_two_seconds() {
    let p = peer(Script::open(Then::Say(texts(&["a"])))).await;
    let dir = collection(&p.ws("/ws"), "", "");
    let started = Instant::now();
    let r = ws(&dir, &["--no-messages", "--idle", "300"]).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        (r.code, received(&r.stdout)),
        (0, vec!["a".to_owned()]),
        "{}",
        r.stderr
    );
    assert!(
        r.stderr.contains("ended: idle (1 received)"),
        "{}",
        r.stderr
    );
    let started = Instant::now();
    let r = ws(&dir, &["--no-messages"]).await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(10),
        "{took:?}"
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn max_time_ends_a_conversation_that_never_goes_idle() {
    let p = peer(Script::open(Then::Echo)).await;
    let started = Instant::now();
    let r = ws(
        &collection(&p.ws("/ws"), "", ""),
        &["--no-messages", "--idle", "10000", "--max-time", "1"],
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stderr.contains("ended: max time"), "{}", r.stderr);
}

#[test]
fn follow_conflicts_with_count_and_idle() {
    let dir = collection("ws://127.0.0.1:9/ws", "", "");
    for extra in [["--count", "1"], ["--idle", "5"]] {
        let out = apinata_std()
            .arg("ws")
            .arg(dir.path().join("w.yml"))
            .arg("--follow")
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{extra:?}");
    }
    let out = apinata_std()
        .arg("ws")
        .arg(dir.path().join("w.yml"))
        .args(["--count", "0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn follow_ignores_idle_and_ctrl_c_closes_with_130() {
    use std::io::{BufRead, BufReader};
    let p = peer(Script::open(Then::Echo)).await;
    let dir = collection(&p.ws("/ws"), "", "");
    let path = dir.path().join("w.yml");
    let outcome = tokio::task::spawn_blocking(move || {
        let mut child = apinata_std()
            .arg("ws")
            .arg(&path)
            // A time limit far past the test's own waits, so a regression fails instead of hanging.
            .args(["--no-messages", "--follow", "--max-time", "20"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let opened = lines.next().and_then(|_| lines.next()).unwrap().unwrap();
        assert!(opened.contains("* opened"), "{opened}");
        // Past the default idle gap, a follow is still connected.
        std::thread::sleep(Duration::from_millis(2500));
        assert!(
            child.try_wait().unwrap().is_none(),
            "exited during --follow"
        );
        let killed = std::process::Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success());
        let rest: Vec<String> = lines.map_while(Result::ok).collect();
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
        (status.code(), rest, stderr)
    })
    .await
    .unwrap();
    let (code, rest, stderr) = outcome;
    assert_eq!(code, Some(130), "{stderr}");
    assert!(
        rest.iter().any(|l| l.ends_with("* closed by client 1000")),
        "{rest:?}"
    );
    assert!(stderr.contains("ended: interrupted"), "{stderr}");
}
