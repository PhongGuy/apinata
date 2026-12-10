//! How the CLI's other commands treat a gRPC item: `send` and `ws` point at `apinata grpc`,
//! a load run and `gen` skip it, `run` sends it, and its HTTP-only fields cannot be edited.

use crate::cli_item::Copy;
use crate::common::{
    ROOT, apinata, apinata_std, check, column, dead_port, get, run_json, write_tree,
};
use predicates::str::contains;
use serde_json::json;
use std::net::TcpListener;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const LOAD_SKIP: &str = "load tests do not run gRPC requests";
const GEN_SKIP: &str = "gRPC requests are not run here";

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

// `run` sends a gRPC item beside an HTTP one instead of skipping it; a closed port errors it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_sends_a_grpc_item_beside_an_http_one() {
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
        ("rpc.yml", &item(dead_port())),
    ]);
    let path = dir.path().to_path_buf();
    let (code, report) = tokio::task::spawn_blocking(move || run_json(&path, &[]))
        .await
        .expect("joined");
    assert_eq!(code, 2, "{report}");
    assert_eq!(column(&report, "outcome"), ["passed", "errored"]);
    assert!(report.get("skipped_files").is_none(), "{report}");
}

// A load run keeps skipping gRPC items, so one alone leaves nothing to run.
#[test]
fn a_load_run_of_a_grpc_item_alone_is_a_usage_error_naming_the_skip() {
    let (l, port) = silent();
    let dir = write_tree(&[("opencollection.yml", ROOT), ("rpc.yml", &item(port))]);
    let out = apinata_std()
        .current_dir(dir.path())
        .args(["run", "--users", "2", "--iterations", "1", "rpc.yml"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("rpc.yml (skipped: {LOAD_SKIP})")),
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
        .stderr(contains(GEN_SKIP));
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
