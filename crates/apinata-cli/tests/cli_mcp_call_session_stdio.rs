//! `apinata mcp-call` on a stdio item with session scripts: the printed command line is the
//! one that starts, nothing runs without --allow-stdio, and Ctrl+C stops a busy script.

use crate::common::mcp_peer::{MARKER, collection, item, mcp_call, stdio_block};

/// `runtime.scripts` with one entry per (type, one line of code).
fn scripts(entries: &[(&str, &str)]) -> String {
    let mut text = String::from("runtime:\n  scripts:\n");
    for (kind, code) in entries {
        let code = serde_json::to_string(code).expect("quote");
        text.push_str(&format!("    - type: {kind}\n      code: {code}\n"));
    }
    text
}

const SETS_MODE: &str = "bru.setVar('peerMode', 'serve')";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_printed_line_is_the_one_the_before_connect_script_made() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("{{peerMode}}", &[(MARKER, &marker.to_string_lossy())]);
    let top = scripts(&[("mcp:before-connect", SETS_MODE)]);
    let dir = collection(&item(&block, &[], &top));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--allow-stdio", "--tool", "add"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stderr.matches("command: ").count(), 1, "{}", ran.stderr);
    assert!(
        ran.stderr.contains("  env APINATA_TEST_MCP_PEER=serve\n"),
        "{}",
        ran.stderr
    );
    let shown = ran.stderr.find("command: ").expect("the block");
    let connected = ran.stderr.find("connected:").expect("connected");
    assert!(shown < connected, "{}", ran.stderr);
    assert!(marker.exists(), "the command did not run");
    assert!(ran.stdout.starts_with("# tool add\n0\n"), "{}", ran.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unscripted_line_still_prints_once_with_allow_stdio() {
    let block = stdio_block("serve", &[]);
    let dir = collection(&item(&block, &[], ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--allow-stdio", "--tool", "add"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert_eq!(ran.stderr.matches("command: ").count(), 1, "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_allow_stdio_a_scripted_line_exits_3_before_its_script_runs() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("{{peerMode}}", &[(MARKER, &marker.to_string_lossy())]);
    let top = scripts(&[("mcp:before-connect", SETS_MODE)]);
    let dir = collection(&item(&block, &[], &top));
    let ran = mcp_call(dir.path(), &["peer.yml", "--tool", "add"], &[]).await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr.contains(
            "runs a local command that its before-connect script may change; pass --allow-stdio to run it"
        ),
        "{}",
        ran.stderr
    );
    // The line resolves only once the script has run, so a shown block means it ran.
    assert!(!ran.stderr.contains("command: "), "{}", ran.stderr);
    assert!(!ran.stderr.contains("=serve"), "{}", ran.stderr);
    assert!(!marker.exists(), "the command ran");
    assert_eq!(ran.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_allow_stdio_a_line_that_resolves_is_shown_even_with_a_script() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("serve", &[(MARKER, &marker.to_string_lossy())]);
    let top = scripts(&[("mcp:before-connect", "console.log('ran-anyway')")]);
    let dir = collection(&item(&block, &[], &top));
    let ran = mcp_call(dir.path(), &["peer.yml", "--tool", "add"], &[]).await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(ran.stderr.contains("command: "), "{}", ran.stderr);
    assert!(
        ran.stderr.contains(
            "runs a local command; check the command above, then pass --allow-stdio to run it"
        ),
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("ran-anyway"), "{}", ran.stdout);
    assert!(!marker.exists(), "the command ran");
}

#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_during_a_busy_after_close_script_exits_130() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use crate::cli_mcp_call_stops::{Reaped, pid_in, wait_gone};
    use crate::common::apinata_std;
    use crate::common::mcp_peer::CALLED;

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
    let top = scripts(&[("mcp:after-close", "for (;;) {}")]);
    let dir = collection(&item(&block, &[], &top));
    let mut child = Reaped(
        apinata_std()
            .current_dir(dir.path())
            .args(["mcp-call", "peer.yml", "--allow-stdio", "--tool", "add"])
            .args(["--script-timeout", "60"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawns"),
    );
    // The call has been answered; the session closes and its script then loops.
    pid_in(&called);
    let server = pid_in(&marker);
    std::thread::sleep(Duration::from_millis(1000));
    let sent = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
    let deadline = Instant::now() + Duration::from_secs(10);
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
