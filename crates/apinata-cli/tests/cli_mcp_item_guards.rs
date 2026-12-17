//! The CLI never sends or spawns an MCP item outside `mcp-call` and `run`: `send`, `ws` and `gen` refuse it,
//! `run` skips one with no calls, and a stdio one without `--allow-stdio`; its HTTP-only fields cannot be
//! edited, nothing reaches its host and its command never runs.

use crate::cli_item::Copy;
use crate::common::{ROOT, apinata, apinata_std, check, get, run_json, write_tree};
use predicates::str::contains;
use serde_json::json;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const SKIP: &str = "MCP requests are not run; the runner skips them";
const NO_CALLS: &str = "it has no saved calls";
const LOCAL: &str = "it runs a local command, which this run does not allow";

/// An http MCP item named Tools whose URL is `port` on this machine.
fn http_item(port: u16) -> String {
    format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 2\n\nmcp:\n  transport: http\n  url: http://127.0.0.1:{port}/mcp\n  auth: inherit\n"
    )
}

/// A stdio MCP item named Local whose command would create `marker` if it ever ran.
fn stdio_item(marker: &Path) -> String {
    format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 3\n\nmcp:\n  transport: stdio\n  command: touch\n  args:\n    - '{}'\n  calls:\n    - title: t\n      selected: false\n      tool: x\n      arguments: \"{{}}\"\n",
        marker.display()
    )
}

/// A marker path in its own directory, which no test here may create.
fn marker() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("spawned");
    (dir, path)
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
fn send_refuses_an_mcp_file_by_name() {
    let (l, port) = silent();
    let dir = write_tree(&[("tools.yml", &http_item(port))]);
    apinata()
        .current_dir(dir.path())
        .args(["send", "--no-keychain", "tools.yml"])
        .assert()
        .code(3)
        .stderr(contains(
            "tools.yml is an MCP request file; call it with `apinata mcp-call tools.yml`",
        ));
    assert!(untouched(&l));
}

#[test]
fn ws_refuses_an_mcp_item_as_a_usage_error() {
    let (_m, spawned) = marker();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("local.yml", &stdio_item(&spawned)),
    ]);
    let out = apinata_std()
        .arg("ws")
        .arg(dir.path().join("local.yml"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "is an MCP request, not a WebSocket request; call it with `apinata mcp-call "
        ),
        "{stderr}"
    );
    assert!(!spawned.exists(), "the command ran");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_skips_mcp_items_beside_an_http_one() {
    let (l, port) = silent();
    let (_m, spawned) = marker();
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
        ("tools.yml", &http_item(port)),
        ("local.yml", &stdio_item(&spawned)),
    ]);
    let (code, report) = run_json(dir.path(), &[]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["load_errors"], json!([]));
    let mut skipped: Vec<(String, String)> = report["skipped_files"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|s| {
            (
                s["path"].as_str().unwrap().to_owned(),
                s["message"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    skipped.sort();
    assert_eq!(
        skipped,
        [
            ("local.yml".to_owned(), LOCAL.to_owned()),
            ("tools.yml".to_owned(), NO_CALLS.to_owned())
        ]
    );
    assert!(untouched(&l));
    assert!(!spawned.exists(), "the command ran");
}

#[test]
fn running_an_mcp_item_alone_is_a_usage_error_naming_the_skip() {
    let (_m, spawned) = marker();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("local.yml", &stdio_item(&spawned)),
    ]);
    let out = apinata_std()
        .current_dir(dir.path())
        .args(["run", "local.yml"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("local.yml (skipped: {LOCAL})")),
        "{stderr}"
    );
    assert!(!spawned.exists(), "the command ran");
}

#[test]
fn gen_prints_no_code_for_an_mcp_item() {
    let (_l, port) = silent();
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("tools.yml", &http_item(port)),
    ]);
    apinata()
        .args(["gen", "--target", "curl"])
        .arg(dir.path().join("tools.yml"))
        .assert()
        .code(3)
        .stdout("")
        .stderr(contains(SKIP));
}

// Both shells refuse an HTTP-only edit of an MCP item before any setter runs.
#[tokio::test]
async fn http_only_edits_of_an_mcp_item_are_refused_in_the_cli_and_mcp() {
    let a = Copy::of(&write_tree(&[
        ("opencollection.yml", ROOT),
        ("tools.yml", &http_item(9)),
    ]));
    let before = a.tree();
    a.item(&["request", "tools.yml", "--method", "POST"])
        .code(3)
        .stderr(contains("`method` cannot be set on MCP requests"));
    assert_eq!(a.tree(), before, "nothing was written");
    let e = a
        .mcp(
            "update_request",
            json!({"path": "tools.yml", "method": "POST"}),
        )
        .await
        .expect_err("refused");
    assert!(e.contains("`method` cannot be set on MCP requests"), "{e}");
    assert_eq!(a.tree(), before);
}

#[test]
fn mcp_call_refuses_a_command_line_in_the_command_before_anything_runs() {
    let (_m, spawned) = marker();
    let item = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 3\n\nmcp:\n  transport: stdio\n  command: 'touch {}'\n  calls:\n    - title: t\n      selected: false\n      tool: x\n      arguments: \"{{}}\"\n",
        spawned.display()
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("local.yml", &item)]);
    let out = apinata_std()
        .current_dir(dir.path())
        .args(["mcp-call", "--no-keychain", "local.yml", "--allow-stdio"])
        .args(["--call", "t"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{stderr}");
    assert!(
        stderr.contains("contains spaces and names no file; set the command to the program alone and list each argument under args"),
        "{stderr}"
    );
    assert!(!stderr.contains("command: "), "{stderr}");
    assert!(!spawned.exists(), "the command ran");
}
