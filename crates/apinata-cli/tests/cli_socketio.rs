//! `apinata socketio`: the transcript, the connect, and the ways a session ends.

use crate::cli_ws::Ran;
use crate::common::sio_server::{CHAT_TOKEN, sio_server};
use crate::common::{ROOT, apinata_std, dead_port, write_tree};
use tempfile::TempDir;

/// A collection with the Socket.IO item `s.yml` at `url`; `under` goes under `socketio:`.
pub fn sio_collection(url: &str, under: &str) -> TempDir {
    let item = format!(
        "info:\n  name: s\n  type: socketio\n  seq: 1\nsocketio:\n  url: \"{url}\"\n{under}"
    );
    write_tree(&[("opencollection.yml", ROOT), ("s.yml", &item)])
}

/// Two saved messages: `greet` emits `echo` without an ack, `ask` emits `ack me` with one.
pub const MESSAGES: &str = "  message:\n    - title: greet\n      selected: true\n      event: echo\n      args: '[\"hi\"]'\n      ack: false\n    - title: ask\n      selected: false\n      event: ack me\n      args: '[{\"n\":1}]'\n      ack: true\n";

/// `apinata socketio <dir>/s.yml ARGS`, run off the async runtime so the server keeps serving.
pub async fn sio(dir: &TempDir, args: &[&str]) -> Ran {
    let path = dir.path().join("s.yml");
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let out = tokio::task::spawn_blocking(move || {
        apinata_std()
            .arg("socketio")
            .arg(&path)
            .args(&args)
            .output()
            .expect("runs")
    })
    .await
    .expect("joined");
    Ran {
        code: out.status.code().expect("exited"),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Each stdout line without its `HH:MM:SS.mmm ` stamp, with `port` shown as `PORT`.
pub fn lines(stdout: &str, port: u16) -> Vec<String> {
    stdout
        .lines()
        .map(|l| {
            let b = l.as_bytes();
            assert!(
                b.len() > 13 && b[2] == b':' && b[5] == b':' && b[8] == b'.',
                "{l}"
            );
            l[13..].replace(&port.to_string(), "PORT")
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_emits_and_their_replies_print_one_line_each() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), MESSAGES);
    let r = sio(&dir, &["--idle", "500"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert_eq!(
        l[0],
        "* connecting ws://127.0.0.1:PORT/socket.io/?EIO=4&transport=websocket"
    );
    assert!(l[1].starts_with("* opened 101"), "{l:?}");
    assert_eq!(l[2], "* connected /");
    // The transcript is in arrival order, so greet's echo may land before or after ask is
    // emitted; the emits keep file order and each reply follows its own emit.
    let at = |row: &str| {
        l.iter()
            .position(|x| x == row)
            .unwrap_or_else(|| panic!("no {row} in {l:?}"))
    };
    let greet = at("> [greet] \"echo\" [\"hi\"]");
    let ask = at("> [ask] \"ack me\" [{\"n\":1}] (ack 0)");
    assert_eq!(greet, 3, "{l:?}");
    assert!(greet < ask, "{l:?}");
    assert!(greet < at("< \"echoed\" [\"hi\"]"), "{l:?}");
    assert!(ask < at("< ack 0 [{\"n\":1}]"), "{l:?}");
    // Three header rows, two emits, two replies and the close: nothing doubled or extra.
    assert_eq!(l.len(), 8, "{l:?}");
    assert_eq!(
        l.last().map(String::as_str),
        Some("* closed by client 1000")
    );
    assert!(
        r.stderr.contains("ended: idle (1 received)"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_disconnect_names_the_reason_and_exits_0() {
    let server = sio_server().await;
    let under = "  message:\n    - title: leave\n      selected: true\n      event: bye\n      args: '[]'\n      ack: false\n";
    let r = sio(&sio_collection(&server.http(), under), &[]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(
        l.contains(&"* disconnected io server disconnect".to_owned()),
        "{l:?}"
    );
    assert_eq!(
        l.last().map(String::as_str),
        Some("* closed by server 1000")
    );
    assert!(r.stderr.contains("ended: closed"), "{}", r.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_namespace_connect_exits_2() {
    let server = sio_server().await;
    let under = "  namespace: /chat\n  connectAuth: '{\"token\": \"wrong\"}'\n";
    let r = sio(&sio_collection(&server.http(), under), &["--idle", "300"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(l.contains(&"! connect error bad token".to_owned()), "{l:?}");
    assert_eq!(
        l.last().map(String::as_str),
        Some("* closed by client 1000")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_connect_auth_echo_is_masked() {
    let server = sio_server().await;
    let under = "  namespace: /chat\n  connectAuth: '{\"token\": \"{{tok}}\"}'\n";
    let dir = sio_collection(&server.http(), under);
    let var = format!("tok={CHAT_TOKEN}");
    let r = sio(&dir, &["--env-var", &var, "--idle", "300"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    let l = lines(&r.stdout, server.port);
    assert!(l.contains(&"* connected /chat".to_owned()), "{l:?}");
    assert!(
        l.contains(&"< \"welcome\" [{\"token\":\"[redacted]\"}]".to_owned()),
        "{l:?}"
    );
    assert!(!r.stdout.contains(CHAT_TOKEN), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_handshake_exits_2_with_nothing_on_stdout() {
    let url = format!("http://127.0.0.1:{}", dead_port());
    let r = sio(&sio_collection(&url, ""), &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.starts_with("error: "), "{}", r.stderr);
    assert_eq!(r.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_handshake_error_hides_a_connect_auth_value() {
    // The engine path carries the auth's literal value, so only the connect auth's hiding
    // masks it in the handshake error.
    let secret = "auth-only-s3cret";
    let url = format!("http://127.0.0.1:{}", dead_port());
    let under = format!("  path: /{secret}/\n  connectAuth: '{{\"token\": \"{secret}\"}}'\n");
    let r = sio(&sio_collection(&url, &under), &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.starts_with("error: "), "{}", r.stderr);
    assert!(r.stderr.contains("[redacted]"), "{}", r.stderr);
    assert!(!r.stderr.contains(secret), "{}", r.stderr);
}

#[test]
fn a_websocket_item_is_refused_naming_ws() {
    let item =
        "info:\n  name: w\n  type: websocket\n  seq: 1\nwebsocket:\n  url: ws://127.0.0.1:9/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("w.yml", item)]);
    let out = apinata_std()
        .arg("socketio")
        .arg(dir.path().join("w.yml"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "is a WebSocket request, not a Socket.IO request; connect to it with `apinata ws "
        ),
        "{stderr}"
    );
}

#[test]
fn http_version_is_a_usage_error() {
    let dir = sio_collection("http://127.0.0.1:9", "");
    let out = apinata_std()
        .arg("socketio")
        .arg(dir.path().join("s.yml"))
        .args(["--http-version", "auto"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--http-version does not apply to Socket.IO requests"),
        "{stderr}"
    );
}
