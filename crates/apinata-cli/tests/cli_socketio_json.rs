//! `apinata socketio --json` and Ctrl+C with an ack still pending.

use crate::cli_socketio::{lines, sio, sio_collection};
use crate::cli_socketio_emits::WAIT;
use crate::common::apinata_std;
use crate::common::sio_server::sio_server;
use serde_json::{Value, json};

fn objects(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("one JSON object per line"))
        .collect()
}

fn of_kind<'a>(all: &'a [Value], kind: &str) -> Vec<&'a Value> {
    all.iter().filter(|o| o["kind"] == kind).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_socketio_kind_has_its_own_json_fields() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), "");
    let args = [
        "--json",
        "--emit",
        "echo=[\"hi\"]",
        "--emit-ack",
        "ack me=[1]",
        "--idle",
        "300",
    ];
    let r = sio(&dir, &args).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let all = objects(&r.stdout);
    let connected = of_kind(&all, "connected")[0];
    assert_eq!(connected["data"], "/");
    assert!(
        connected["sid"].as_str().is_some_and(|s| !s.is_empty()),
        "{connected}"
    );
    let emitted = of_kind(&all, "emitted");
    assert_eq!(emitted[0]["event"], "echo");
    assert_eq!(emitted[0]["ack_id"], Value::Null);
    assert_eq!(emitted[0]["title"], Value::Null);
    assert_eq!(emitted[0]["direction"], "outgoing");
    assert_eq!(emitted[1]["event"], "ack me");
    assert_eq!(emitted[1]["ack_id"], 0);
    let ack = of_kind(&all, "ack")[0];
    assert_eq!(ack["ack_id"], 0);
    assert_eq!(ack["of"], emitted[1]["seq"]);
    assert_eq!(ack["data"], "[1]");
    let event = of_kind(&all, "event")[0];
    assert_eq!(event["event"], "echoed");
    assert_eq!(event["ack_requested"], false);
    assert_eq!(event["attachments"], 0);
    assert_eq!(event["data"], "[\"hi\"]");
    assert!(of_kind(&all, "error").is_empty(), "{all:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ends_and_failed_acks_have_json_fields_too() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), WAIT);
    let r = sio(&dir, &["--json", "--emit", "bye"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let all = objects(&r.stdout);
    let emitted = of_kind(&all, "emitted")[0];
    let unanswered = of_kind(&all, "ack_unanswered")[0];
    assert_eq!(unanswered["ack_id"], 0);
    assert_eq!(unanswered["of"], emitted["seq"]);
    assert_eq!(
        of_kind(&all, "disconnected")[0]["reason"],
        "io server disconnect"
    );

    let r = sio(&dir, &["--json", "--ack-timeout", "200", "--idle", "200"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let timed_out = objects(&r.stdout);
    assert_eq!(of_kind(&timed_out, "ack_timed_out")[0]["ack_id"], 0);

    let under = "  namespace: /chat\n  connectAuth: '{\"token\": \"wrong\"}'\n";
    let r = sio(&sio_collection(&server.http(), under), &["--json"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let refused = objects(&r.stdout);
    assert_eq!(
        of_kind(&refused, "connect_error")[0]["message"],
        json!("bad token")
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_with_an_ack_pending_prints_it_unanswered_and_exits_130() {
    use std::io::{BufRead, BufReader};
    let server = sio_server().await;
    let port = server.port;
    let dir = sio_collection(&server.http(), "");
    let path = dir.path().join("s.yml");
    let outcome = tokio::task::spawn_blocking(move || {
        let mut child = apinata_std()
            .arg("socketio")
            .arg(&path)
            // A time limit far past the test's own waits, so a regression fails instead of hanging.
            .args(["--emit-ack", "nobody", "--follow", "--max-time", "20"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut seen = Vec::new();
        for line in out.by_ref() {
            let line = line.unwrap();
            let emitted = line.get(13..).is_some_and(|b| b.starts_with("> "));
            seen.push(line);
            if emitted {
                break;
            }
        }
        let killed = std::process::Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success());
        seen.extend(out.map_while(Result::ok));
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
        (status.code(), seen.join("\n"), stderr)
    })
    .await
    .unwrap();
    let (code, stdout, stderr) = outcome;
    assert_eq!(code, Some(130), "{stderr}");
    let l = lines(&stdout, port);
    assert!(
        l.contains(&"! ack 0 unanswered: no ack for nobody before the session ended".to_owned()),
        "{l:?}"
    );
    assert!(stderr.contains("ended: interrupted"), "{stderr}");
}
