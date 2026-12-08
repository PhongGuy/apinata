//! `apinata grpc`: Ctrl+C and a reader that goes away. Unix only: the tests signal a child.
#![cfg(unix)]

use crate::cli_grpc::{collection, messages};
use crate::common::apinata_std;
use crate::common::grpc_server::grpc_server;
use std::io::{BufRead, BufReader};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_cancels_the_call_and_exits_130() {
    let s = grpc_server().await;
    let m = messages(&[("sleep", "{\"text\": \"sleep\"}")]);
    let dir = collection(&s.url(false), "/echo.Echo/Unary", &m, "");
    let path = dir.path().join("g.yml");
    let outcome = tokio::task::spawn_blocking(move || {
        let mut child = apinata_std()
            .arg("grpc")
            .arg(&path)
            // Far past the test's own waits, so a regression fails instead of hanging.
            .args(["--max-time", "20"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        // Wait for the sent line: the server is now sleeping on the call.
        loop {
            let line = lines.next().unwrap().unwrap();
            if line.get(13..).is_some_and(|l| l.starts_with("> ")) {
                break;
            }
        }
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
        rest.iter().any(|l| l
            .get(13..)
            .is_some_and(|l| l.starts_with("* status CANCELLED"))),
        "{rest:?}"
    );
    assert!(
        stderr
            .trim_end()
            .ends_with("ended: interrupted (0 received)"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reader_that_goes_away_ends_the_run_quietly_with_exit_0() {
    let s = grpc_server().await;
    let m = messages(&[("many", "{\"text\": \"n\", \"count\": 20000}")]);
    let dir = collection(&s.url(false), "/echo.Echo/ServerStream", &m, "");
    let path = dir.path().join("g.yml");
    let outcome = tokio::task::spawn_blocking(move || {
        let mut child = apinata_std()
            .arg("grpc")
            .arg(&path)
            .args(["--max-time", "20"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut first = String::new();
        stdout.read_line(&mut first).unwrap();
        drop(stdout);
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
        (status.code(), first, stderr)
    })
    .await
    .unwrap();
    let (code, first, stderr) = outcome;
    assert!(first.contains("* connecting"), "{first}");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(!stderr.contains("error"), "{stderr}");
    assert!(!stderr.contains("ended:"), "{stderr}");
}
