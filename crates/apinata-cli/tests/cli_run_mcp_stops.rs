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
use crate::common::mcp_peer::{HANGING, MARKER, collection, item, stdio_block};
use crate::common::{ROOT, apinata_std, check, get, write_tree};

fn send(child: &Reaped, signal: &str) {
    let sent = std::process::Command::new("kill")
        .args([signal, &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
}

fn exited(child: &mut Reaped) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().expect("wait") {
            return status;
        }
        assert!(Instant::now() < deadline, "did not exit after the signal");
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
    let status = exited(&mut child);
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
    assert_eq!(exited(&mut child).signal(), Some(15));
}
