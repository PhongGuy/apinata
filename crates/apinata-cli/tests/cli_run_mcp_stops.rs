//! Stopping `apinata run` while a local MCP server runs: SIGINT and SIGTERM print the partial
//! report, exit 130 and leave no server behind; a run without one keeps the default signals.
#![cfg(target_os = "linux")]

use std::io::Read as _;
use std::os::unix::process::ExitStatusExt as _;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::cli_mcp_call_stops::{Reaped, pid_in, wait_gone};
use crate::common::mcp_peer::{CALLED, HANGING, MARKER, collection, item, stdio_block};
use crate::common::{ROOT, apinata_std, check, get, write_tree};

fn send(child: &Reaped, signal: &str) {
    let sent = std::process::Command::new("kill")
        .args([signal, &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
}

/// A tests script that never yields, so only a cancel ends it before its timeout.
pub(crate) const BUSY: &str =
    "runtime:\n  scripts:\n    - type: tests\n      code: \"for (;;) {}\"\n";

fn exited_within(child: &mut Reaped, within: Duration) -> ExitStatus {
    let deadline = Instant::now() + within;
    loop {
        if let Some(status) = child.try_wait().expect("wait") {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "did not exit within {within:?} of the signal"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn stop_mid_call(signal: &str) {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let hanging = marks.path().join("hanging");
    let block = stdio_block(
        "serve",
        &[
            (MARKER, &marker.to_string_lossy()),
            (HANGING, &hanging.to_string_lossy()),
        ],
    );
    let calls = [("wait", "hang", ""), ("sum", "add", r#"{"a": 1, "b": 2}"#)];
    let dir = collection(&item(&block, &calls, ""));
    let mut child = Reaped(
        apinata_std()
            .arg("run")
            .arg(dir.path())
            .args(["--allow-stdio", "--format", "json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawns"),
    );
    let server = pid_in(&marker);
    // The hanging call has reached the server once it writes its pid; `pid_in` waits at most 20 s.
    assert_eq!(
        pid_in(&hanging),
        server,
        "the hanging call never reached the server"
    );
    send(&child, signal);
    let status = exited_within(&mut child, Duration::from_secs(20));
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut out)
        .expect("stdout");
    let mut err = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut err)
        .expect("stderr");
    assert_eq!(status.code(), Some(130), "{err}");
    let report: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}\n{err}"));
    assert_eq!(report["results"][0]["outcome"], "errored", "{report}");
    assert_eq!(report["results"][1]["outcome"], "skipped", "{report}");
    assert_eq!(
        report["results"].as_array().map(Vec::len),
        Some(2),
        "{report}"
    );
    wait_gone(server, Duration::from_secs(10));
}

#[test]
fn sigint_mid_call_reports_exits_130_and_kills_the_server() {
    stop_mid_call("-INT");
}

#[test]
fn sigterm_mid_call_reports_exits_130_and_kills_the_server() {
    stop_mid_call("-TERM");
}

// The script holds the run's only thread; the signal must still cancel it at once rather
// than when the 120 s script timeout ends it.
fn stop_busy_script(signal: &str) {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let called = marks.path().join("called");
    let block = stdio_block(
        "serve",
        &[
            (MARKER, &marker.to_string_lossy()),
            (CALLED, &called.to_string_lossy()),
        ],
    );
    let calls = [("sum", "add", r#"{"a": 1, "b": 2}"#)];
    let dir = collection(&item(&block, &calls, BUSY));
    let mut child = Reaped(
        apinata_std()
            .arg("run")
            .arg(dir.path())
            .args([
                "--allow-stdio",
                "--format",
                "json",
                "--script-timeout",
                "120",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawns"),
    );
    let server = pid_in(&marker);
    assert_eq!(pid_in(&called), server, "the call never reached the server");
    // The answer is on its way back; let the tests script start looping.
    std::thread::sleep(Duration::from_millis(500));
    send(&child, signal);
    let status = exited_within(&mut child, Duration::from_secs(15));
    let mut out = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut out)
        .expect("stdout");
    let mut err = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut err)
        .expect("stderr");
    assert_eq!(status.code(), Some(130), "{err}");
    let report: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}\n{err}"));
    assert_eq!(report["results"][0]["outcome"], "errored", "{report}");
    assert_eq!(
        report["results"].as_array().map(Vec::len),
        Some(1),
        "{report}"
    );
    wait_gone(server, Duration::from_secs(10));
}

#[test]
fn sigint_during_a_busy_script_reports_exits_130_and_kills_the_server() {
    stop_busy_script("-INT");
}

#[test]
fn sigterm_during_a_busy_script_reports_exits_130_and_kills_the_server() {
    stop_busy_script("-TERM");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_http_only_run_still_dies_by_sigterm() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&server)
        .await;
    let url = format!("{}/slow", server.uri());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &get("A", 1, &url, &check("res.status", "eq", "200")),
        ),
    ]);
    let mut child = Reaped(
        apinata_std()
            .arg("run")
            .arg(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawns"),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty()
    {
        assert!(Instant::now() < deadline, "the request never arrived");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    send(&child, "-TERM");
    assert_eq!(
        exited_within(&mut child, Duration::from_secs(20)).signal(),
        Some(15)
    );
}
