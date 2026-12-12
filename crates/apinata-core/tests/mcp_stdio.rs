//! Connecting a stdio MCP item: the consent gate before any spawn, the child's environment,
//! and stdout lines that are not MCP messages.

use std::path::PathBuf;
use std::time::Duration;

use apinata_core::{
    Collection, ContextOptions, McpError, McpEventKind, McpOptions, ScriptTrust, VarContext,
    prepare_mcp,
};
use serde_json::Value;
use tempfile::TempDir;

use crate::common::mcp::{McpItem, mcp_exec};
use crate::common::mcp_stdio::{MARKER, approve, first_text, open_stdio, stdio_fixture};
use crate::common::{bounded, request};

const BASE_ENV: [&str; 10] = [
    "HOME", "PATH", "USER", "LOGNAME", "SHELL", "TERM", "LANG", "TMPDIR", "TMP", "TEMP",
];
const WINDOWS_ENV: [&str; 7] = [
    "SystemRoot",
    "windir",
    "ComSpec",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PATHEXT",
];

/// A fixture item in `mode` that leaves a marker file when it starts.
fn marked(mode: &str) -> (TempDir, PathBuf, McpItem) {
    let spot = TempDir::new().unwrap();
    let marker = spot.path().join("spawned");
    let item = stdio_fixture(
        mode,
        &[(MARKER, &marker.to_string_lossy())],
        ContextOptions::new(),
    );
    (spot, marker, item)
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn an_unconsented_connect_is_refused_before_anything_spawns() {
    let (_spot, marker, item) = marked("serve");
    let target = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    let err = bounded(mcp_exec().connect_mcp(&target, McpOptions::new()))
        .await
        .expect_err("refused");
    assert!(matches!(err, McpError::ConsentRequired { .. }), "{err:?}");

    let (_other_spot, _other_marker, other) = marked("garbage");
    let other_target = prepare_mcp(&other.file, &other.ctx, other.dir.path()).expect("resolves");
    let (_state, wrong) = approve(&other, &other_target);
    let err = bounded(mcp_exec().connect_mcp(&target, McpOptions::new().consent(wrong)))
        .await
        .expect_err("refused");
    assert!(matches!(err, McpError::ConsentRequired { .. }), "{err:?}");
    settle().await;
    assert!(!marker.exists(), "the command ran without consent");

    // With its own consent the same item starts, so the marker does prove a spawn.
    let session = open_stdio(&item).await;
    assert!(marker.exists());
    session.close().await;
}

#[tokio::test]
async fn a_command_changed_since_consent_needs_consent_again() {
    let (_spot, marker, item) = marked("serve");
    let before = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    let (state, consent) = approve(&item, &before);
    let path = item.dir.path().join("m.yml");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("--quiet", "--nocapture");
    std::fs::write(&path, text).unwrap();
    let c = Collection::open(item.dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let after = prepare_mcp(request(&c, "m.yml"), &ctx, item.dir.path()).expect("resolves");

    let trust = ScriptTrust::load(state.path().join("script-trust.json")).unwrap();
    assert!(trust.launch_consent(item.dir.path(), &before).is_some());
    assert!(trust.launch_consent(item.dir.path(), &after).is_none());
    let err = bounded(mcp_exec().connect_mcp(&after, McpOptions::new().consent(consent)))
        .await
        .expect_err("refused");
    assert!(matches!(err, McpError::ConsentRequired { .. }), "{err:?}");
    settle().await;
    assert!(!marker.exists());
}

#[tokio::test]
async fn loading_and_preparing_a_collection_never_spawns() {
    let (_spot, marker, item) = marked("serve");
    let c = Collection::open(item.dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    prepare_mcp(request(&c, "m.yml"), &ctx, item.dir.path()).expect("resolves");
    settle().await;
    assert!(!marker.exists(), "loading spawned the command");
}

#[tokio::test]
async fn the_child_sees_the_allowlist_and_its_own_env_only() {
    let item = stdio_fixture(
        "serve",
        &[("ITEM_ONLY", "from-the-item")],
        ContextOptions::new(),
    );
    let session = open_stdio(&item).await;
    let r = bounded(session.call_tool("env", "")).await.expect("called");
    let seen: serde_json::Map<String, Value> = serde_json::from_str(&first_text(&r)).expect("json");
    let item_rows = ["APINATA_TEST_MCP_MODE", "ITEM_ONLY"];
    let allowed = |name: &str| {
        BASE_ENV.contains(&name)
            || item_rows.contains(&name)
            || (cfg!(windows) && WINDOWS_ENV.iter().any(|w| w.eq_ignore_ascii_case(name)))
    };
    let extra: Vec<&String> = seen.keys().filter(|k| !allowed(k)).collect();
    assert!(extra.is_empty(), "the child saw {extra:?}");
    assert_eq!(
        seen.get("ITEM_ONLY").and_then(Value::as_str),
        Some("from-the-item")
    );
    if let Ok(path) = std::env::var("PATH") {
        assert_eq!(
            seen.get("PATH").and_then(Value::as_str),
            Some(path.as_str())
        );
    }
    // Cargo gives the test process names outside the list, so the filter had work to do.
    assert!(std::env::vars_os().any(|(k, _)| !allowed(&k.to_string_lossy())));
    session.close().await;
}

#[tokio::test]
async fn stdout_lines_that_are_not_mcp_messages_become_log_rows() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-stdout-value");
    let item = stdio_fixture("garbage", &[("API_TOKEN", "{{tok}}")], options);
    let session = open_stdio(&item).await;
    let r = bounded(session.call_tool("noise", ""))
        .await
        .expect("called");
    assert_eq!(first_text(&r), "ok");
    assert_eq!(
        bounded(session.list_tools())
            .await
            .expect("still open")
            .len(),
        7
    );
    let rows: Vec<String> = session
        .events_since(0)
        .events
        .into_iter()
        .filter(|e| e.kind == McpEventKind::Stdout)
        .map(|e| e.data)
        .collect();
    for line in [
        "starting up, not json",
        "{broken json",
        "[1, 2]",
        "noise mid-session",
    ] {
        assert!(
            rows.iter().any(|r| r == line),
            "{line} missing from {rows:?}"
        );
    }
    assert!(rows.iter().any(|r| r.starts_with("token is ")), "{rows:?}");
    assert!(
        rows.iter().all(|r| !r.contains("s3cr3t-stdout-value")),
        "a secret reached the log"
    );
    session.close().await;
}
