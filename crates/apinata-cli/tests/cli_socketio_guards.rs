//! Only `socketio` connects a Socket.IO item: `send` and `ws` refuse it and point at `socketio`,
//! `run` and `gen` skip it, its HTTP-only fields cannot be edited, and nothing reaches its host.

use crate::cli_item::Copy;
use crate::common::{ROOT, apinata, apinata_std, check, get, run_json, write_tree};
use predicates::str::contains;
use serde_json::json;
use std::net::TcpListener;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const SKIP: &str = "Socket.IO requests are not run; the runner skips them";

/// A Socket.IO item named Chat whose URL is `port` on this machine.
fn sio(port: u16) -> String {
    format!(
        "info:\n  name: Chat\n  type: socketio\n  seq: 2\n\nsocketio:\n  url: http://127.0.0.1:{port}/\n  auth: inherit\n"
    )
}

/// A listener on a free local port that no test here may reach.
fn silent() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("addr").port();
    (listener, port)
}

/// Whether nothing connected: the kernel queues even a finished client's connection for accept.
fn untouched(listener: &TcpListener) -> bool {
    matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
}

#[test]
fn send_refuses_a_socketio_file_naming_socketio() {
    let (l, port) = silent();
    let dir = write_tree(&[("sio.yml", &sio(port))]);
    apinata()
        .current_dir(dir.path())
        .args(["send", "--no-keychain", "sio.yml"])
        .assert()
        .code(3)
        .stderr(contains(
            "sio.yml is a Socket.IO request file; connect to it with `apinata socketio sio.yml`",
        ));
    assert!(untouched(&l));
}

#[test]
fn ws_refuses_a_socketio_item_naming_socketio() {
    let (l, port) = silent();
    let dir = write_tree(&[("opencollection.yml", ROOT), ("sio.yml", &sio(port))]);
    let out = apinata_std()
        .arg("ws")
        .arg(dir.path().join("sio.yml"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "is a Socket.IO request, not a WebSocket request; connect to it with `apinata socketio "
        ),
        "{stderr}"
    );
    assert!(untouched(&l));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_skips_a_socketio_item_beside_an_http_one() {
    let (l, port) = silent();
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let ok = format!("{}/ok", server.uri());
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &get("A", 1, &ok, &check("res.status", "eq", "200")),
        ),
        ("sio.yml", &sio(port)),
    ]);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["load_errors"], json!([]));
    assert_eq!(report["skipped_files"][0]["path"], "sio.yml");
    assert_eq!(report["skipped_files"][0]["message"], SKIP);
    assert!(untouched(&l));
}

#[test]
fn running_a_socketio_item_alone_is_a_usage_error_naming_the_skip() {
    let (l, port) = silent();
    let dir = write_tree(&[("opencollection.yml", ROOT), ("sio.yml", &sio(port))]);
    let out = apinata_std()
        .current_dir(dir.path())
        .args(["run", "sio.yml"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("sio.yml (skipped: {SKIP})")),
        "{stderr}"
    );
    assert!(untouched(&l));
}

#[test]
fn gen_prints_no_code_for_a_socketio_item() {
    let (_l, port) = silent();
    let dir = write_tree(&[("opencollection.yml", ROOT), ("sio.yml", &sio(port))]);
    apinata()
        .args(["gen", "--target", "curl"])
        .arg(dir.path().join("sio.yml"))
        .assert()
        .code(3)
        .stdout("")
        .stderr(contains(SKIP));
}

#[tokio::test]
async fn http_only_edits_of_a_socketio_item_are_refused_in_the_cli_and_mcp() {
    let a = Copy::of(&write_tree(&[
        ("opencollection.yml", ROOT),
        ("sio.yml", &sio(9)),
    ]));
    let before = a.tree();
    a.item(&["request", "sio.yml", "--method", "POST"])
        .code(3)
        .stderr(contains("`method` cannot be set on Socket.IO requests"));
    assert_eq!(a.tree(), before, "nothing was written");
    let e = a
        .mcp(
            "update_request",
            json!({"path": "sio.yml", "method": "POST"}),
        )
        .await
        .expect_err("refused");
    assert!(
        e.contains("`method` cannot be set on Socket.IO requests"),
        "{e}"
    );
    assert_eq!(a.tree(), before);
}
