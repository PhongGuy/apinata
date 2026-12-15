//! `apinata mcp-call` stops: Ctrl+C mid-call exits 130, a closed stdout exits 0, and no stdio
//! server outlives the command either way.
#![cfg(target_os = "linux")]

use std::io::{BufRead as _, BufReader};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use crate::common::apinata_std;
use crate::common::mcp_peer::{MARKER, collection, gone, item, mcp_call, stdio_block};

/// Owns the spawned command so a panicking test still kills and reaps it.
pub(crate) struct Reaped(pub(crate) Child);

impl Deref for Reaped {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl DerefMut for Reaped {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) fn pid_in(marker: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(text) = std::fs::read_to_string(marker)
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "the server never started");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(crate) fn wait_gone(pid: u32, within: Duration) {
    let deadline = Instant::now() + within;
    while !gone(pid) {
        assert!(
            Instant::now() < deadline,
            "server {pid} outlived the command"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn ctrl_c_during_a_call_exits_130_and_kills_the_server() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("serve", &[(MARKER, &marker.to_string_lossy())]);
    let dir = collection(&item(&block, &[], ""));
    let mut child = Reaped(
        apinata_std()
            .current_dir(dir.path())
            .args(["mcp-call", "peer.yml", "--allow-stdio", "--tool", "hang"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawns"),
    );
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr"));
    let mut seen = String::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !seen.contains("connected:") {
        assert!(Instant::now() < deadline, "never connected: {seen}");
        let mut line = String::new();
        if stderr.read_line(&mut line).expect("read") == 0 {
            panic!("ended before connecting: {seen}");
        }
        seen.push_str(&line);
    }
    let server = pid_in(&marker);
    std::thread::sleep(Duration::from_millis(200));
    let sent = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        assert!(Instant::now() < deadline, "did not exit after SIGINT");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut stderr, &mut rest).expect("rest");
    assert_eq!(status.code(), Some(130), "{seen}{rest}");
    assert!(
        rest.trim_end().ends_with("stopped: interrupted"),
        "{seen}{rest}"
    );
    wait_gone(server, Duration::from_secs(10));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_run_leaves_no_server_behind() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("serve", &[(MARKER, &marker.to_string_lossy())]);
    let dir = collection(&item(&block, &[], ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--allow-stdio", "--tool", "add"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    wait_gone(pid_in(&marker), Duration::from_secs(10));
}

#[test]
fn a_closed_stdout_exits_0_and_kills_a_lingering_server() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("linger", &[(MARKER, &marker.to_string_lossy())]);
    let dir = collection(&item(&block, &[], ""));
    let mut child = Reaped(
        apinata_std()
            .current_dir(dir.path())
            .args(["mcp-call", "peer.yml", "--allow-stdio", "--list"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawns"),
    );
    drop(child.stdout.take());
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "did not exit after stdout closed"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    wait_gone(pid_in(&marker), Duration::from_secs(5));
}

// A tests script that never yields holds the run's thread; Ctrl+C must still stop it at once
// rather than when the script timeout ends it.
#[test]
fn ctrl_c_during_a_busy_check_script_exits_130_and_kills_the_server() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("serve", &[(MARKER, &marker.to_string_lossy())]);
    let busy = "runtime:\n  scripts:\n    - type: tests\n      code: \"for (;;) {}\"\n";
    let dir = collection(&item(&block, &[], busy));
    let mut child = Reaped(
        apinata_std()
            .current_dir(dir.path())
            .args(["mcp-call", "peer.yml", "--allow-stdio", "--tool", "add"])
            .args(["--script-timeout", "60"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawns"),
    );
    // The answer prints before its check runs, so once it is out the script is looping.
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    let mut seen = String::new();
    while !seen.contains("# tool add") {
        let mut line = String::new();
        if stdout.read_line(&mut line).expect("read") == 0 {
            panic!("ended before answering: {seen}");
        }
        seen.push_str(&line);
    }
    let server = pid_in(&marker);
    std::thread::sleep(Duration::from_millis(300));
    let sent = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        assert!(Instant::now() < deadline, "the busy script held off SIGINT");
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut rest = String::new();
    let mut stderr = child.stderr.take().expect("stderr");
    std::io::Read::read_to_string(&mut stderr, &mut rest).expect("rest");
    assert_eq!(status.code(), Some(130), "{rest}");
    assert!(rest.trim_end().ends_with("stopped: interrupted"), "{rest}");
    wait_gone(server, Duration::from_secs(10));
}
