//! `apinata mcp-call` against an MCP server over streamable HTTP on loopback: listing, saved
//! and ad hoc calls, and which failures exit 2 and which exit 3.

use std::path::Path;

use crate::common::mcp_peer::{collection, http_block, http_peer, item, mcp_call};
use crate::common::{ROOT, check, dead_port, get, write_tree};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);
const BROKEN: (&str, &str, &str) = ("broken", "fail", "{}");

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bare_call_lists_tools_resources_and_prompts() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], ""));
    let ran = mcp_call(dir.path(), &["peer.yml"], &[]).await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        ran.stderr.contains("connected: peer 1.0.0 (protocol "),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stdout.starts_with("tools:\n  add  Adds a and b\n"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout.contains("\n  hang  Never answers\n"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .contains("\nresources:\n  file:///readme.md  readme  text/markdown\n"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .ends_with("\nprompts:\n  summarise  Summarises a topic\n"),
        "{}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains("# "),
        "a bare run calls nothing: {}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_call_and_an_ad_hoc_tool_print_in_order_after_the_list() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], ""));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--tool",
            "add",
            "--args",
            r#"{"a": 20, "b": 22}"#,
            "--call",
            "sum",
            "--list",
        ],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let calls = ran.stdout.split_once("\nprompts:\n").expect("list first").1;
    assert_eq!(
        calls,
        "  summarise  Summarises a topic\n# sum (tool add)\n3\nstructured: {\"sum\":3}\n# tool add\n42\nstructured: {\"sum\":42}\n"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_error_exits_2_and_still_prints_the_result() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM, BROKEN], ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "broken", "--call", "sum"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert_eq!(
        ran.stdout,
        "# broken (tool fail)\nit broke\n# sum (tool add)\n3\nstructured: {\"sum\":3}\n"
    );
    assert!(
        ran.stderr.contains("error: broken returned a tool error"),
        "{}",
        ran.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_tool_on_the_server_exits_2() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[], ""));
    let ran = mcp_call(dir.path(), &["peer.yml", "--tool", "nope"], &[]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("error: nope: "), "{}", ran.stderr);
    assert!(ran.stderr.contains("no tool nope"), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_timeout_exits_2_and_the_next_call_still_runs() {
    let url = http_peer().await;
    let top = "settings:\n  timeout: 10000\n  callTimeout: 500\n";
    let dir = collection(&item(
        &http_block(&url),
        &[("wait", "hang", "{}"), SUM],
        top,
    ));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "wait", "--call", "sum"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("error: wait: the MCP server did not answer within 500 ms"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stdout
            .ends_with("# sum (tool add)\n3\nstructured: {\"sum\":3}\n"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_is_not_there_exits_2() {
    let url = format!("http://127.0.0.1:{}/mcp", dead_port());
    let dir = collection(&item(&http_block(&url), &[], ""));
    let ran = mcp_call(dir.path(), &["peer.yml"], &[]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(
        ran.stderr.contains("could not connect to the MCP server"),
        "{}",
        ran.stderr
    );
    assert_eq!(ran.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_and_collection_errors_exit_3_before_connecting() {
    let url = http_peer().await;
    let bad = ("bad", "add", "not json");
    let dir = collection(&item(&http_block(&url), &[SUM, bad], ""));
    let cases: [(&[&str], &str); 5] = [
        (
            &["peer.yml", "--call", "nope"],
            r#"no saved call is titled "nope"; the titles are: "sum", "bad""#,
        ),
        (
            &["peer.yml", "--tool", "add", "--args", "[1, 2]"],
            "--args: the arguments of call `add` must be a JSON object",
        ),
        (
            &["peer.yml", "--call", "bad"],
            "the arguments of call `bad` are not valid JSON",
        ),
        (&["peer.yml", "--args", "{}"], "--tool"),
        (
            &["peer.yml", "--http-version", "1.1"],
            "--http-version does not apply to MCP requests",
        ),
    ];
    for (args, said) in cases {
        let ran = mcp_call(dir.path(), args, &[]).await;
        assert_eq!(ran.code, Some(3), "{args:?}: {}", ran.stderr);
        assert!(ran.stderr.contains(said), "{args:?}: {}", ran.stderr);
        assert!(!ran.stderr.contains("connected:"), "{args:?} connected");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unresolved_variable_exits_2_naming_it_and_connects_nowhere() {
    let dir = collection(&item(
        &http_block("http://127.0.0.1:{{peerPort}}/mcp"),
        &[],
        "",
    ));
    let ran = mcp_call(dir.path(), &["peer.yml"], &[]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(ran.stderr.contains("peerPort"), "{}", ran.stderr);
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
    assert_eq!(ran.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_of_another_kind_is_refused() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &get(
                "A",
                1,
                "http://127.0.0.1:9/a",
                &check("res.status", "eq", "200"),
            ),
        ),
    ]);
    let ran = mcp_call(dir.path(), &["a.yml"], &[]).await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("a.yml is a HTTP request, not an MCP request"),
        "{}",
        ran.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_tool_name_exits_3_before_connecting() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[], ""));
    let ran = mcp_call(dir.path(), &["peer.yml", "--tool", ""], &[]).await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(ran.stderr.contains("--tool"), "{}", ran.stderr);
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_name_of_only_spaces_exits_3_before_connecting() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[], ""));
    let ran = mcp_call(dir.path(), &["peer.yml", "--tool", "   "], &[]).await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(ran.stderr.contains("--tool"), "{}", ran.stderr);
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_variable_prints_its_hint_line_and_exits_2() {
    let url = http_peer().await;
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: base\n    value: b\n",
        ),
        (
            "peer.yml",
            &item(
                &http_block(&url),
                &[("say", "echo", r#"{"note": "{{base}}"}"#)],
                "",
            ),
        ),
    ]);
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", "say"], &[]).await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("\nhint: base is defined in environment dev; pass --env dev"),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_call_title_does_not_pick_an_untitled_call() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[("", "add", "{}")], ""));
    let ran = mcp_call(dir.path(), &["peer.yml", "--call", ""], &[]).await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains(r#"no saved call is titled ""; this request has no titled calls"#),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
}

// The server echoes a secret it was sent only as an argument; the text output masks it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_the_server_echoes_is_masked_in_text_output() {
    const SECRET: &str = "s3cret-echo-2";
    let url = http_peer().await;
    let calls = [("say", "echo", r#"{"note": "{{API_TOKEN}}"}"#)];
    let dir = collection(&item(&http_block(&url), &calls, ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--env-var", "API_TOKEN", "--call", "say"],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        !ran.stdout.contains("s3cret"),
        "stdout leaks: {}",
        ran.stdout
    );
    assert!(
        !ran.stderr.contains("s3cret"),
        "stderr leaks: {}",
        ran.stderr
    );
    assert!(
        ran.stdout
            .contains("# say (tool echo)\n{\"note\":\"[redacted]\"}\n"),
        "{}",
        ran.stdout
    );
}

// The exiting `out!` family would skip the session drop, so mcp-call writes only through
// `out::try_write`.
#[test]
fn mcp_call_never_writes_through_the_exiting_macros() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in ["mcp_call_cmd.rs", "mcp_call_out.rs"] {
        let text = std::fs::read_to_string(src.join(name)).expect(name);
        for banned in ["outln!", "out!(", "out::write("] {
            assert!(!text.contains(banned), "{name} uses {banned}");
        }
        for banned in ["println!", "print!("] {
            let plain = text
                .match_indices(banned)
                .any(|(i, _)| i == 0 || text.as_bytes()[i - 1] != b'e');
            assert!(!plain, "{name} uses {banned}");
        }
    }
}
