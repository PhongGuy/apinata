//! The CLI's other commands never send a gRPC item: `send` and `ws` point at `apinata grpc`,
//! `run` and `gen` skip it, its HTTP-only fields cannot be edited, and nothing reaches its host.

use crate::cli_item::Copy;
use crate::common::{ROOT, apinata, apinata_std, check, get, run_json, write_tree};
use predicates::str::contains;
use serde_json::json;
use std::net::TcpListener;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const SKIP: &str = "gRPC requests are not run; the runner skips them";

/// A gRPC item named Greeter whose plaintext URL is `port` on this machine.
fn item(port: u16) -> String {
    format!(
        "info:\n  name: Greeter\n  type: grpc\n  seq: 2\n\ngrpc:\n  url: grpc://127.0.0.1:{port}\n  method: /helloworld.Greeter/SayHello\n  methodType: unary\n  message:\n    - title: message 1\n      message: \"{{}}\"\n  auth: inherit\n"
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
fn send_refuses_a_grpc_file_and_points_at_apinata_grpc() {
    let (l, port) = silent();
    let dir = write_tree(&[("rpc.yml", &item(port))]);
    apinata()
        .current_dir(dir.path())
        .args(["send", "--no-keychain", "rpc.yml"])
        .assert()
        .code(3)
        .stderr(contains(
            "rpc.yml is a gRPC request file; call it with `apinata grpc rpc.yml`",
        ));
    assert!(untouched(&l));
}

#[test]
fn ws_refuses_a_grpc_item_and_points_at_apinata_grpc() {
    let (l, port) = silent();
    let dir = write_tree(&[("opencollection.yml", ROOT), ("rpc.yml", &item(port))]);
    let path = dir.path().join("rpc.yml");
    let out = apinata_std().arg("ws").arg(&path).output().unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let word = apinata_core::shell_word(&path.to_string_lossy());
    assert!(
        stderr.contains(&format!(
            "is a gRPC request, not a WebSocket request; call it with `apinata grpc {word}`"
        )),
        "{stderr}"
    );
    assert!(untouched(&l));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_skips_a_grpc_item_beside_an_http_one() {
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
        ("rpc.yml", &item(port)),
    ]);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["load_errors"], json!([]));
    assert_eq!(
        report["skipped_files"],
        json!([{"path": "rpc.yml", "message": SKIP}])
    );
    assert!(untouched(&l));
}

#[test]
fn running_a_grpc_item_alone_is_a_usage_error_naming_the_skip() {
    let (l, port) = silent();
    let dir = write_tree(&[("opencollection.yml", ROOT), ("rpc.yml", &item(port))]);
    let out = apinata_std()
        .current_dir(dir.path())
        .args(["run", "rpc.yml"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("rpc.yml (skipped: {SKIP})")),
        "{stderr}"
    );
    assert!(untouched(&l));
}

#[test]
fn gen_prints_no_code_for_a_grpc_item() {
    let (_l, port) = silent();
    let dir = write_tree(&[("opencollection.yml", ROOT), ("rpc.yml", &item(port))]);
    apinata()
        .args(["gen", "--target", "curl"])
        .arg(dir.path().join("rpc.yml"))
        .assert()
        .code(3)
        .stdout("")
        .stderr(contains(SKIP));
}

// Pins that both shells refuse before any setter runs.
#[tokio::test]
async fn http_only_edits_of_a_grpc_item_are_refused_in_the_cli_and_mcp() {
    let a = Copy::of(&write_tree(&[
        ("opencollection.yml", ROOT),
        ("rpc.yml", &item(9)),
    ]));
    let before = a.tree();
    a.item(&["request", "rpc.yml", "--method", "POST"])
        .code(3)
        .stderr(contains("`method` cannot be set on gRPC requests"));
    assert_eq!(a.tree(), before, "nothing was written");
    let e = a
        .mcp(
            "update_request",
            json!({"path": "rpc.yml", "method": "POST"}),
        )
        .await
        .expect_err("refused");
    assert!(e.contains("`method` cannot be set on gRPC requests"), "{e}");
    assert_eq!(a.tree(), before);
}
