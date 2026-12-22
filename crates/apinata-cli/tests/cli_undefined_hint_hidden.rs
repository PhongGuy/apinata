//! A placeholder that holds a hidden character is named with its code point: under the failing
//! row of `run`, in its JSON, and on stderr or the transcript of the session commands.

use crate::cli_grpc::{collection as grpc_collection, grpc, messages};
use crate::cli_socketio::{sio, sio_collection};
use crate::cli_ws::{collection as ws_collection, ws};
use crate::common::ws_peer::{Script, Then, peer};
use crate::common::{ROOT, apinata, write_tree};
use serde_json::Value;

/// `na`, a zero-width space, `me`, between braces.
const PLACEHOLDER: &str = "{{na\u{200b}me}}";
const HINT: &str = "na\u{fffd}me holds hidden character U+200B; retype the placeholder";

fn run(args: &[&str]) -> String {
    let request = format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:1/{PLACEHOLDER}\"\n"
    );
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", &request)]);
    let home = tempfile::TempDir::new().expect("home");
    let out = apinata()
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env_remove("XDG_RUNTIME_DIR")
        .arg("run")
        .arg("--no-keychain")
        .arg(dir.path())
        .args(args)
        .output()
        .expect("runs");
    assert!(!out.status.success());
    String::from_utf8(out.stdout).expect("utf-8")
}

#[test]
fn run_shows_the_hint_under_the_failing_row() {
    let text = run(&[]);
    assert!(text.contains(&format!("\n   hint: {HINT}\n")), "{text}");
}

#[test]
fn run_json_carries_the_hint() {
    let json: Value = serde_json::from_str(&run(&["--format", "json"])).expect("json");
    let row = &json["results"][0];
    assert_eq!(row["error"], "variable `na\u{200b}me` is not defined");
    insta::assert_json_snapshot!(row["hint"], @r#""na�me holds hidden character U+200B; retype the placeholder""#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_says_it_for_the_url_and_for_a_saved_message() {
    let p = peer(Script::open(Then::Echo)).await;
    let url = format!("ws://127.0.0.1:{}/{PLACEHOLDER}", p.port);
    let r = ws(&ws_collection(&url, "", ""), &["--no-messages"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains(&format!("hint: {HINT}")), "{}", r.stderr);
    assert!(p.seen.lines().is_empty(), "{:?}", p.seen.lines());

    let under = format!(
        "  message:\n    - title: m\n      selected: true\n      message:\n        type: text\n        data: \"{PLACEHOLDER}\"\n"
    );
    let r = ws(&ws_collection(&p.ws("/ws"), &under, ""), &["--idle", "200"]).await;
    let said = format!("{}{}", r.stdout, r.stderr);
    assert!(said.contains(HINT), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socketio_and_grpc_say_it_for_the_url() {
    let url = format!("http://127.0.0.1:1/{PLACEHOLDER}");
    let r = sio(&sio_collection(&url, ""), &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains(&format!("hint: {HINT}")), "{}", r.stderr);

    let url = format!("grpc://127.0.0.1:1/{PLACEHOLDER}");
    let m = messages(&[("one", "{}")]);
    let r = grpc(&grpc_collection(&url, "/echo.Echo/Unary", &m, ""), &[]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains(&format!("hint: {HINT}")), "{}", r.stderr);
}
