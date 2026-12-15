//! `apinata mcp-call` on a stdio item: nothing runs without --allow-stdio, the resolved command
//! line is printed first with secret env values masked, and the child gets the real value.

use crate::common::mcp_peer::{MARKER, collection, item, mcp_call, stdio_block};

const SECRET: &str = "s3cret-token-1";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_allow_stdio_nothing_runs_and_the_command_is_shown() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let block = stdio_block("serve", &[(MARKER, &marker.to_string_lossy())]);
    let dir = collection(&item(&block, &[], ""));
    let ran = mcp_call(dir.path(), &["peer.yml", "--tool", "add"], &[]).await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(ran.stderr.contains("command: "), "{}", ran.stderr);
    assert!(
        ran.stderr.contains("common::mcp_peer::serve_mcp_peer"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains("  env APINATA_TEST_MCP_PEER=serve\n"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains(
            "runs a local command; check the command above, then pass --allow-stdio to run it"
        ),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
    assert!(!marker.exists(), "the command ran");
    assert_eq!(ran.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_allow_stdio_the_server_runs_and_answers() {
    let dir = collection(&item(
        &stdio_block("serve", &[]),
        &[("sum", "add", r#"{"a": 2, "b": 5}"#)],
        "",
    ));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--allow-stdio", "--list", "--call", "sum"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    let command_at = ran.stderr.find("command: ").expect("command shown");
    let connected_at = ran.stderr.find("connected: peer 1.0.0").expect("connected");
    assert!(command_at < connected_at, "{}", ran.stderr);
    assert!(
        ran.stdout.starts_with("tools:\n  add  Adds a and b\n"),
        "{}",
        ran.stdout
    );
    assert!(
        ran.stdout
            .ends_with("# sum (tool add)\n7\nstructured: {\"sum\":7}\n"),
        "{}",
        ran.stdout
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_env_value_is_masked_in_print_but_reaches_the_child() {
    let block = stdio_block("serve", &[("API_TOKEN", "{{API_TOKEN}}")]);
    let dir = collection(&item(&block, &[], ""));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--allow-stdio",
            "--env-var",
            "API_TOKEN",
            "--tool",
            "token",
        ],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        ran.stderr.contains("  env API_TOKEN=****\n"),
        "{}",
        ran.stderr
    );
    assert!(
        ran.stdout.contains(&format!("len={}", SECRET.len())),
        "{}",
        ran.stdout
    );
    assert!(!ran.stdout.contains(SECRET), "stdout leaks: {}", ran.stdout);
    assert!(!ran.stderr.contains(SECRET), "stderr leaks: {}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_the_command_is_refused_before_anything_runs() {
    let block = "mcp:\n  transport: stdio\n  command: \"{{API_TOKEN}}\"\n";
    let dir = collection(&item(block, &[], ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--allow-stdio", "--env-var", "API_TOKEN"],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("the MCP command reads a secret variable"),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains(SECRET), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unresolved_variable_in_env_or_arguments_exits_2_and_spawns_nothing() {
    let marks = tempfile::tempdir().expect("tempdir");
    let marker = marks.path().join("pid");
    let mark = marker.to_string_lossy().into_owned();
    let in_env = stdio_block("serve", &[(MARKER, &mark), ("PEER_KEY", "{{peerKey}}")]);
    let in_args = stdio_block("serve", &[(MARKER, &mark)]);
    let cases = [
        (
            item(&in_env, &[], ""),
            vec!["peer.yml", "--allow-stdio", "--tool", "add"],
        ),
        (
            item(&in_args, &[("sum", "add", r#"{"a": "{{peerKey}}"}"#)], ""),
            vec!["peer.yml", "--allow-stdio", "--call", "sum"],
        ),
    ];
    for (text, args) in cases {
        let dir = collection(&text);
        let ran = mcp_call(dir.path(), &args, &[]).await;
        assert_eq!(ran.code, Some(2), "{args:?}: {}", ran.stderr);
        assert!(ran.stderr.contains("peerKey"), "{args:?}: {}", ran.stderr);
        assert!(
            !ran.stderr.contains("connected:"),
            "{args:?}: {}",
            ran.stderr
        );
        assert!(!marker.exists(), "{args:?}: the command ran");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_saved_arguments_reaches_the_server_but_is_masked_in_print() {
    let block = stdio_block("serve", &[]);
    let dir = collection(&item(
        &block,
        &[("sum", "add", r#"{"a": 1, "b": 1, "note": "{{API_TOKEN}}"}"#)],
        "",
    ));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--allow-stdio",
            "--env-var",
            "API_TOKEN",
            "--call",
            "sum",
        ],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    assert!(
        ran.stdout.contains("# sum (tool add)\n2\n"),
        "{}",
        ran.stdout
    );
    assert!(!ran.stdout.contains(SECRET) && !ran.stderr.contains(SECRET));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_exits_early_exits_2_with_its_masked_stderr() {
    let block = stdio_block("exit", &[("API_TOKEN", "{{API_TOKEN}}")]);
    let dir = collection(&item(&block, &[], ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--allow-stdio", "--env-var", "API_TOKEN"],
        &[("API_TOKEN", SECRET)],
    )
    .await;
    assert_eq!(ran.code, Some(2), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("the MCP server exited before it answered"),
        "{}",
        ran.stderr
    );
    assert!(ran.stderr.contains("boom: no config"), "{}", ran.stderr);
    assert!(!ran.stderr.contains(SECRET), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_askpass_env_value_is_warned_about_but_a_plain_editor_is_not() {
    const ASKPASS: &str = "/nonexistent/apinata-1479-askpass";
    let block = stdio_block(
        "serve",
        &[("GIT_ASKPASS", "{{API_TOKEN}}"), ("EDITOR", "vim")],
    );
    let dir = collection(&item(&block, &[], ""));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--no-keychain",
            "--env-var",
            "API_TOKEN",
            "--tool",
            "add",
        ],
        &[("API_TOKEN", ASKPASS)],
    )
    .await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr.contains(
            "  env GIT_ASKPASS=****\n  warning: env GIT_ASKPASS is hidden and makes the program load or run code from it\n"
        ),
        "{}",
        ran.stderr
    );
    assert!(ran.stderr.contains("  env EDITOR=vim\n"), "{}", ran.stderr);
    assert_eq!(
        ran.stderr.matches("warning: env").count(),
        1,
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains(ASKPASS), "{}", ran.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_code_loading_env_value_is_warned_about_without_its_value() {
    const PRELOAD: &str = "/nonexistent/apinata-1475.so";
    let block = stdio_block("serve", &[("LD_PRELOAD", "{{API_TOKEN}}")]);
    let dir = collection(&item(&block, &[], ""));
    let ran = mcp_call(
        dir.path(),
        &[
            "peer.yml",
            "--no-keychain",
            "--env-var",
            "API_TOKEN",
            "--tool",
            "add",
        ],
        &[("API_TOKEN", PRELOAD)],
    )
    .await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr.contains(
            "  env LD_PRELOAD=****\n  warning: env LD_PRELOAD is hidden and makes the program load or run code from it\n"
        ),
        "{}",
        ran.stderr
    );
    assert_eq!(
        ran.stderr.matches("warning: env").count(),
        1,
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains(PRELOAD), "{}", ran.stderr);
}
