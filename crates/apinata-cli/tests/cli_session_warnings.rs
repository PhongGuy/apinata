//! `ws`, `socketio`, `grpc`, `mcp-call` and `run` print a session request's send-time warnings
//! as an HTTP send's are printed, without changing the exit code.

use crate::cli_grpc::{collection as grpc_collection, grpc, messages};
use crate::cli_socketio::{sio, sio_collection};
use crate::cli_ws::{collection as ws_collection, ws};
use crate::common::grpc_server::grpc_server;
use crate::common::mcp_peer::{
    collection as mcp_collection, http_block, http_peer, item, mcp_call,
};
use crate::common::run_json;
use crate::common::sio_server::sio_server;
use crate::common::ws_peer::{Frame, Script, Then, peer};
use serde_json::Value;

const ZW: &str = "zw=\u{200b}";
const CLEAN: &str = "zw=c";
const WARNING: &str =
    "hidden character U+200B in the value of header \"X-Key\", from variable \"zw\"";

const ENCODE_OFF: &str = "settings:\n  encodeUrl: false\n";
const ENCODE_WARNING: &str = "encodeUrl: false is not supported; the URL is normalized";

/// A header whose value takes the variable `zw`, under a kind's block as `name`.
fn key_row(name: &str) -> String {
    format!("  {name}:\n    - name: X-Key\n      value: \"a{{{{zw}}}}b\"\n")
}

/// The lines that start with `! `, without the mark and any indent before it.
fn marked(text: &str) -> Vec<&str> {
    (text.lines())
        .filter_map(|line| line.trim_start().strip_prefix("! "))
        .collect()
}

/// Every string under a `warnings` key of any JSON line of `stdout`.
fn json_warnings(stdout: &str) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    match inner.as_array() {
                        Some(list) if key == "warnings" => {
                            out.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
                        }
                        _ => walk(inner, out),
                    }
                }
            }
            Value::Array(list) => list.iter().for_each(|inner| walk(inner, out)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for line in stdout.lines() {
        let value: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
        walk(&value, &mut found);
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_prints_the_places_left_out_as_one_line() {
    let p = peer(Script::open(Then::Say(vec![Frame::Close(1000, "done")]))).await;
    let mut rows = String::from("  headers:\n");
    for i in 0..9 {
        rows.push_str(&format!(
            "    - name: X-{i}\n      value: \"a{{{{zw}}}}b\"\n"
        ));
    }
    let dir = ws_collection(&p.ws("/ws"), &rows, "");
    let text = ws(&dir, &["--no-messages", "--env-var", ZW]).await;
    assert_eq!(text.code, 0, "{}", text.stderr);
    let marked = marked(&text.stderr);
    assert_eq!(marked.len(), 9, "{}", text.stderr);
    assert_eq!(
        marked[8],
        "hidden characters in 1 more place are not listed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_prints_the_warning_and_keeps_its_exit_code() {
    let closing = || Script::open(Then::Say(vec![Frame::Close(1000, "done")]));
    let p = peer(closing()).await;
    let dir = ws_collection(&p.ws("/ws"), &key_row("headers"), "");
    let text = ws(&dir, &["--no-messages", "--env-var", ZW]).await;
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert_eq!(marked(&text.stderr), [WARNING], "{}", text.stderr);
    assert!(marked(&text.stdout).is_empty(), "{}", text.stdout);

    let p = peer(closing()).await;
    let dir = ws_collection(&p.ws("/ws"), &key_row("headers"), "");
    let json = ws(&dir, &["--no-messages", "--json", "--env-var", ZW]).await;
    assert_eq!(json.code, 0, "{}", json.stderr);
    assert_eq!(json_warnings(&json.stdout), [WARNING], "{}", json.stdout);
    assert_eq!(
        json.stdout.lines().next(),
        Some(
            serde_json::json!({ "warnings": [WARNING] })
                .to_string()
                .as_str()
        )
    );

    let p = peer(closing()).await;
    let dir = ws_collection(&p.ws("/ws"), &key_row("headers"), "");
    let clean = ws(&dir, &["--no-messages", "--json", "--env-var", CLEAN]).await;
    assert_eq!(clean.code, 0, "{}", clean.stderr);
    assert!(json_warnings(&clean.stdout).is_empty(), "{}", clean.stdout);
    assert!(marked(&clean.stderr).is_empty(), "{}", clean.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socketio_prints_the_warning_and_keeps_its_exit_code() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), &key_row("headers"));
    let stops = ["--no-messages", "--idle", "200"];
    let with = |extra: &[&'static str]| [stops.as_slice(), extra].concat();
    let clean = sio(&dir, &with(&["--env-var", CLEAN])).await;
    assert!(marked(&clean.stderr).is_empty(), "{}", clean.stderr);

    let text = sio(&dir, &with(&["--env-var", ZW])).await;
    assert_eq!(text.code, clean.code, "{}", text.stderr);
    assert_eq!(marked(&text.stderr), [WARNING], "{}", text.stderr);

    let json = sio(&dir, &with(&["--json", "--env-var", ZW])).await;
    assert_eq!(json.code, clean.code, "{}", json.stderr);
    assert_eq!(json_warnings(&json.stdout), [WARNING], "{}", json.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grpc_prints_the_warning_and_keeps_its_exit_code() {
    let s = grpc_server().await;
    let under = key_row("metadata") + &messages(&[("m", "{\"text\":\"hi\"}")]);
    // `encodeUrl: false` is a warning the call survives; a hidden character is one it does
    // not, since gRPC text metadata must be ASCII.
    let dir = grpc_collection(&s.url(false), "/echo.Echo/Unary", &under, ENCODE_OFF);
    let text = grpc(&dir, &["--env-var", CLEAN]).await;
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert_eq!(marked(&text.stderr), [ENCODE_WARNING], "{}", text.stderr);

    let json = grpc(&dir, &["--json", "--env-var", CLEAN]).await;
    assert_eq!(json.code, 0, "{}", json.stderr);
    assert_eq!(
        json.stdout.lines().next(),
        Some(
            serde_json::json!({ "warnings": [ENCODE_WARNING] })
                .to_string()
                .as_str()
        )
    );
    assert_eq!(json_warnings(&json.stdout), [ENCODE_WARNING]);

    let dir = grpc_collection(&s.url(false), "/echo.Echo/Unary", &under, "");
    let clean = grpc(&dir, &["--json", "--env-var", CLEAN]).await;
    assert_eq!(clean.code, 0, "{}", clean.stderr);
    assert!(json_warnings(&clean.stdout).is_empty(), "{}", clean.stdout);
    assert!(marked(&clean.stderr).is_empty(), "{}", clean.stderr);

    let refused = grpc(&dir, &["--env-var", ZW]).await;
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert_eq!(marked(&refused.stderr), [WARNING], "{}", refused.stderr);
    assert!(refused.stderr.contains("non-ASCII"), "{}", refused.stderr);

    // A listing calls nothing, so it stays one object.
    let listed = grpc(&dir, &["--list", "--json", "--env-var", ZW]).await;
    assert_eq!(listed.stdout.lines().count(), 1, "{}", listed.stdout);
    assert_eq!(marked(&listed.stderr), [WARNING], "{}", listed.stderr);
}

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_call_prints_the_warning_and_keeps_its_exit_code() {
    let url = http_peer().await;
    let block = http_block(&url) + &key_row("headers");
    let dir = mcp_collection(&item(&block, &[SUM], ""));
    let call = ["peer.yml", "--call", "sum", "--env-var"];
    let with =
        |value: &'static str, extra: &[&'static str]| [call.as_slice(), &[value], extra].concat();
    let text = mcp_call(dir.path(), &with(ZW, &[]), &[]).await;
    assert_eq!(text.code, Some(0), "{}", text.stderr);
    assert_eq!(marked(&text.stdout), [WARNING], "{}", text.stdout);

    let json = mcp_call(dir.path(), &with(ZW, &["--json"]), &[]).await;
    assert_eq!(json.code, Some(0), "{}", json.stderr);
    assert_eq!(json_warnings(&json.stdout), [WARNING], "{}", json.stdout);

    let clean = mcp_call(dir.path(), &with(CLEAN, &["--json"]), &[]).await;
    assert_eq!(clean.code, Some(0), "{}", clean.stderr);
    assert!(json_warnings(&clean.stdout).is_empty(), "{}", clean.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_reports_the_warning_on_grpc_and_mcp_rows() {
    let s = grpc_server().await;
    let under = key_row("metadata") + &messages(&[("m", "{\"text\":\"hi\"}")]);
    let grpc_dir = grpc_collection(&s.url(false), "/echo.Echo/Unary", &under, "");
    let url = http_peer().await;
    let block = http_block(&url) + &key_row("headers");
    let mcp_dir = mcp_collection(&item(&block, &[SUM], ""));
    // The gRPC call is refused for its non-ASCII metadata, as it was before the warning.
    for (dir, exit) in [(&grpc_dir, 2), (&mcp_dir, 0)] {
        let (code, report) = run_json(dir.path(), &["--env-var", ZW]);
        assert_eq!(code, exit, "{report}");
        let row = &report["results"][0];
        assert_eq!(row["warnings"], serde_json::json!([WARNING]), "{row}");
        let (code, report) = run_json(dir.path(), &["--env-var", CLEAN]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(report["results"][0]["warnings"], serde_json::json!([]));
    }
}

const RLO: &str = "rlo=\u{202e}";
const IN_MESSAGE: &str = "hidden character U+202E in the message, from variable \"rlo\"";

/// The `!` lines of `stdout` that sit under an event line, indented.
fn under_events(stdout: &str) -> Vec<&str> {
    (stdout.lines())
        .filter_map(|line| line.strip_prefix("  ! "))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ws_prints_a_message_warning_under_its_sent_line() {
    let echo = || Script::open(Then::Echo);
    let args = |extra: &[&'static str]| {
        let base = ["--no-messages", "--count", "1", "--env-var", RLO];
        [base.as_slice(), extra].concat()
    };
    let p = peer(echo()).await;
    let dir = ws_collection(&p.ws("/ws"), "", "");
    let text = ws(&dir, &args(&["--text", "a{{rlo}}b"])).await;
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert_eq!(under_events(&text.stdout), [IN_MESSAGE], "{}", text.stdout);
    assert!(marked(&text.stderr).is_empty(), "{}", text.stderr);

    let p = peer(echo()).await;
    let dir = ws_collection(&p.ws("/ws"), "", "");
    let json = ws(&dir, &args(&["--json", "--text", "a{{rlo}}b"])).await;
    assert_eq!(json.code, 0, "{}", json.stderr);
    assert_eq!(json_warnings(&json.stdout), [IN_MESSAGE], "{}", json.stdout);

    // A clean message keeps the line as it was, with no warnings key.
    let p = peer(echo()).await;
    let dir = ws_collection(&p.ws("/ws"), "", "");
    let clean = ws(
        &dir,
        &args(&["--json", "--text", "a{{zw}}b", "--env-var", ZW]),
    )
    .await;
    assert_eq!(clean.code, 0, "{}", clean.stderr);
    assert!(!clean.stdout.contains("\"warnings\""), "{}", clean.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socketio_prints_event_name_and_args_warnings_under_their_lines() {
    let server = sio_server().await;
    let dir = sio_collection(&server.http(), "");
    let args = |extra: &[&'static str]| {
        let base = [
            "--no-messages",
            "--idle",
            "200",
            "--env-var",
            RLO,
            "--env-var",
            ZW,
            "--emit",
            "ec{{zw}}ho=[]",
            "--emit",
            "echo=[\"{{rlo}}\"]",
        ];
        [base.as_slice(), extra].concat()
    };
    let in_name = "hidden character U+200B in the event name, from variable \"zw\"";
    let text = sio(&dir, &args(&[])).await;
    assert_eq!(
        under_events(&text.stdout),
        [in_name, IN_MESSAGE],
        "{}",
        text.stdout
    );
    let json = sio(&dir, &args(&["--json"])).await;
    assert_eq!(
        json_warnings(&json.stdout),
        [in_name, IN_MESSAGE],
        "{}",
        json.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grpc_prints_a_message_warning_under_its_sent_line() {
    let s = grpc_server().await;
    let under = messages(&[("m", "{\"text\":\"a{{rlo}}\"}")]);
    let dir = grpc_collection(&s.url(false), "/echo.Echo/Unary", &under, "");
    let text = grpc(&dir, &["--env-var", RLO]).await;
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert_eq!(under_events(&text.stdout), [IN_MESSAGE], "{}", text.stdout);
    let json = grpc(&dir, &["--json", "--env-var", RLO]).await;
    assert_eq!(json.code, 0, "{}", json.stderr);
    assert_eq!(json_warnings(&json.stdout), [IN_MESSAGE], "{}", json.stdout);

    let (code, report) = run_json(dir.path(), &["--env-var", RLO]);
    assert_eq!(code, 0, "{report}");
    let row = &report["results"][0];
    assert_eq!(row["warnings"], serde_json::json!([IN_MESSAGE]), "{row}");
}
