//! The stdio child's lifetime and failures: stderr rows and their cap, an early exit, a
//! missing program, the kill on drop and a bounded close.

use std::time::{Duration, Instant};

use apinata_core::{ContextOptions, McpError, McpEventKind, McpOptions, McpSession, prepare_mcp};

use crate::common::ROOT;
use crate::common::bounded;
use crate::common::mcp::{mcp_exec, mcp_item};
#[cfg(target_os = "linux")]
use crate::common::mcp_stdio::{MARKER, first_text, stdio_fixture_top};
use crate::common::mcp_stdio::{approve, open_stdio, stdio_fixture};

/// The data of the session's rows of `kind`, waiting up to 10 s for at least `count`.
async fn rows(session: &McpSession, kind: McpEventKind, count: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let found: Vec<String> = session
            .events_since(0)
            .events
            .into_iter()
            .filter(|e| e.kind == kind)
            .map(|e| e.data)
            .collect();
        if found.len() >= count || Instant::now() > deadline {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn stderr_lines_become_masked_log_rows() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-stderr-value");
    let item = stdio_fixture("stderr", &[("API_TOKEN", "{{tok}}")], options);
    let session = open_stdio(&item).await;
    let found = rows(&session, McpEventKind::Stderr, 2).await;
    assert!(found.iter().any(|r| r == "stderr line one"), "{found:?}");
    assert!(
        found.iter().any(|r| r.starts_with("stderr says ")),
        "{found:?}"
    );
    assert!(
        found.iter().all(|r| !r.contains("s3cr3t-stderr-value")),
        "{found:?}"
    );
    session.close().await;
}

#[tokio::test]
async fn a_stderr_flood_is_capped_and_the_session_survives() {
    let item = stdio_fixture("serve", &[], ContextOptions::new());
    let session = open_stdio(&item).await;
    bounded(session.call_tool("stderr_flood", ""))
        .await
        .expect("called");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let events = session.events_since(0).events;
    let kept = events
        .iter()
        .filter(|e| e.kind == McpEventKind::Stderr)
        .count();
    assert!((1..=1000).contains(&kept), "{kept} stderr rows kept");
    assert!(
        events
            .iter()
            .any(|e| e.kind == McpEventKind::Error && e.data.contains("stderr")),
        "no note that stderr was cut"
    );
    assert_eq!(
        bounded(session.list_tools())
            .await
            .expect("still open")
            .len(),
        7
    );
    session.close().await;
}

#[tokio::test]
async fn a_server_that_exits_early_names_its_status_and_stderr() {
    let item = stdio_fixture("exit", &[], ContextOptions::new());
    let target = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    let (_state, consent) = approve(&item, &target);
    let err = bounded(mcp_exec().connect_mcp(&target, McpOptions::new().consent(consent)))
        .await
        .expect_err("exited");
    match &err {
        McpError::Exited { status, stderr } => {
            assert!(status.contains('3'), "{status}");
            assert!(stderr.contains("boom: missing config file"), "{stderr}");
        }
        other => panic!("{other:?}"),
    }
    assert!(
        err.to_string().contains("boom: missing config file"),
        "{err}"
    );
}

#[tokio::test]
async fn an_early_exit_masks_the_secrets_in_its_stderr() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-exit-value");
    let item = stdio_fixture("exit", &[("API_TOKEN", "{{tok}}")], options);
    let target = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    let (_state, consent) = approve(&item, &target);
    let err = bounded(mcp_exec().connect_mcp(&target, McpOptions::new().consent(consent)))
        .await
        .expect_err("exited");
    let McpError::Exited { stderr, .. } = &err else {
        panic!("{err:?}");
    };
    assert!(
        stderr.contains("boom: missing config file, token "),
        "{stderr}"
    );
    assert!(!stderr.contains("s3cr3t-exit-value"), "{stderr}");
    assert!(!err.to_string().contains("s3cr3t-exit-value"), "{err}");
}

#[tokio::test]
async fn a_missing_program_fails_to_spawn_and_names_it() {
    let it = mcp_item(
        ROOT,
        "stdio",
        "  command: apinata-no-such-program-xyz\n",
        "",
        ContextOptions::new(),
    );
    let target = prepare_mcp(&it.file, &it.ctx, it.dir.path()).expect("resolves");
    let (_state, consent) = approve(&it, &target);
    let err = bounded(mcp_exec().connect_mcp(&target, McpOptions::new().consent(consent)))
        .await
        .expect_err("not found");
    assert!(
        matches!(&err, McpError::Spawn { program, .. } if program == "apinata-no-such-program-xyz"),
        "{err:?}"
    );
    assert!(
        err.to_string().contains("apinata-no-such-program-xyz"),
        "{err}"
    );
}

#[cfg(target_os = "linux")]
pub(crate) fn alive(pid: u32) -> bool {
    // A zombie has exited; only its parent has not reaped it yet.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next())
            .is_some_and(|state| state != 'Z')
    })
}

#[cfg(target_os = "linux")]
async fn gone(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[cfg(target_os = "linux")]
async fn pids(session: &McpSession) -> Vec<u32> {
    let r = bounded(session.call_tool("pids", ""))
        .await
        .expect("called");
    let pids: Vec<u32> = first_text(&r)
        .split(' ')
        .map(|p| p.parse().unwrap())
        .collect();
    assert!(pids.iter().all(|p| alive(*p)), "{pids:?}");
    pids
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_server_that_never_answers_initialize_is_killed_when_connect_gives_up() {
    let spot = tempfile::TempDir::new().unwrap();
    let marker = spot.path().join("pid");
    let item = stdio_fixture_top(
        "mute",
        &[(MARKER, &marker.to_string_lossy())],
        "settings:\n  timeout: 1000\n",
        ContextOptions::new(),
    );
    let target = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    let (_state, consent) = approve(&item, &target);
    let err = bounded(mcp_exec().connect_mcp(&target, McpOptions::new().consent(consent)))
        .await
        .expect_err("timed out");
    assert!(matches!(err, McpError::TimedOut { .. }), "{err:?}");
    let pid: u32 = std::fs::read_to_string(&marker).unwrap().parse().unwrap();
    assert!(gone(pid).await, "{pid} outlived the failed connect");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dropping_a_session_kills_a_hung_child_and_its_children() {
    let item = stdio_fixture("stubborn", &[], ContextOptions::new());
    let session = open_stdio(&item).await;
    let pids = pids(&session).await;
    let hung =
        tokio::time::timeout(Duration::from_millis(200), session.call_tool("hang", "")).await;
    assert!(hung.is_err(), "the hang tool answered");
    drop(session);
    for pid in pids {
        assert!(gone(pid).await, "{pid} outlived its session");
    }
}

#[tokio::test]
async fn close_is_bounded_when_the_child_ignores_the_end_of_its_input() {
    let item = stdio_fixture("stubborn", &[], ContextOptions::new());
    let session = open_stdio(&item).await;
    #[cfg(target_os = "linux")]
    let pids = pids(&session).await;
    let started = Instant::now();
    bounded(session.close()).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    session.close().await;
    #[cfg(target_os = "linux")]
    for pid in pids {
        assert!(gone(pid).await, "{pid} outlived close");
    }
}

fn closed_rows(session: &McpSession) -> usize {
    session
        .events_since(0)
        .events
        .iter()
        .filter(|e| e.kind == McpEventKind::Closed)
        .count()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn kill_from_a_thread_without_a_runtime_ends_the_child_and_its_children() {
    let item = stdio_fixture("serve", &[], ContextOptions::new());
    let session = std::sync::Arc::new(open_stdio(&item).await);
    let pids = pids(&session).await;
    assert!(!session.is_closed());
    let killer = std::sync::Arc::clone(&session);
    std::thread::spawn(move || killer.kill())
        .join()
        .expect("kill did not panic");
    for pid in pids {
        assert!(gone(pid).await, "{pid} outlived kill");
    }
    assert_eq!(closed_rows(&session), 1);
    assert!(session.is_closed());
    assert!(matches!(
        bounded(session.list_tools()).await,
        Err(McpError::Closed)
    ));
    bounded(session.close()).await;
    session.kill();
    assert_eq!(closed_rows(&session), 1, "Closed is recorded once");
}

#[tokio::test]
async fn kill_after_close_records_nothing_more() {
    let item = stdio_fixture("serve", &[], ContextOptions::new());
    let session = open_stdio(&item).await;
    bounded(session.close()).await;
    session.kill();
    assert_eq!(closed_rows(&session), 1);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn kill_during_a_close_ends_a_child_that_ignores_the_end_of_its_input() {
    let item = stdio_fixture("stubborn", &[], ContextOptions::new());
    let session = std::sync::Arc::new(open_stdio(&item).await);
    let pids = pids(&session).await;
    let closer = std::sync::Arc::clone(&session);
    let closing = tokio::spawn(async move { closer.close().await });
    // By now the close holds the child through its 2 s grace; the kill must not wait it out.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let killed = Instant::now();
    session.kill();
    for pid in pids {
        while alive(pid) && killed.elapsed() < Duration::from_secs(1) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive(pid), "{pid} outlived the kill by a second");
    }
    bounded(closing).await.expect("the close ended");
    assert_eq!(closed_rows(&session), 1);
}

#[tokio::test]
async fn an_unknown_protocol_version_is_named_even_when_the_server_then_exits() {
    let item = stdio_fixture("old_version", &[], ContextOptions::new());
    let target = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    let (_state, consent) = approve(&item, &target);
    let err = bounded(mcp_exec().connect_mcp(&target, McpOptions::new().consent(consent)))
        .await
        .expect_err("refused");
    let McpError::Connect { message, .. } = &err else {
        panic!("{err:?}");
    };
    assert_eq!(
        message,
        "the server chose MCP version 2023-01-01, which is not supported"
    );
}
