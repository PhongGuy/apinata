//! `run_mcp_session`: one session of an MCP item, listed when asked, its calls in order as
//! events, and the setup row handed back only when no call row can carry it.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use apinata_core::{
    CancelHandle, ContextOptions, ItemPath, McpContent, McpSessionCall, McpSessionEvent,
    McpSessionListing, McpSessionRun, McpTarget, McpWhich, Outcome, RequestResult, RunError,
    RunOptions, run_mcp_session,
};

use crate::common::mcp::{McpItem, calls_yaml, http_item, mcp_exec, mcp_item};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, bounded};
use crate::script_support::{console, on, script, tests};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

/// What one session reported: its events in order and the row it returned.
struct Ran {
    events: Vec<McpSessionEvent>,
    setup: Option<RequestResult>,
}

/// Runs `calls` on `item` as one session under `opts` with a fresh executor, bounded to 60 s.
async fn session(item: &McpItem, calls: Vec<McpWhich>, list: bool, opts: RunOptions) -> Ran {
    let exec = Arc::new(mcp_exec());
    let path = ItemPath::new("m.yml").expect("item path");
    let cancel = CancelHandle::new();
    let call = McpSessionCall::new(path, calls).list(list);
    let with = McpSessionRun::new(
        &item.file,
        &item.ctx,
        &exec,
        &opts,
        &cancel,
        item.dir.path(),
    );
    let mut events = Vec::new();
    let mut on_event = |event: McpSessionEvent| events.push(event);
    let setup = bounded(run_mcp_session(call, with, &mut on_event)).await;
    Ran { events, setup }
}

fn typed(tool: &str, args: &str) -> McpWhich {
    McpWhich::Typed {
        tool: tool.to_owned(),
        args_text: args.to_owned(),
    }
}

/// `runtime.scripts` holding one script per (type, code).
fn scripts(entries: &[(&str, &str)]) -> String {
    let items: String = entries
        .iter()
        .map(|(kind, code)| script(kind, code))
        .collect();
    format!("runtime:\n  scripts:\n{items}")
}

fn kinds(ran: &Ran) -> Vec<&'static str> {
    ran.events
        .iter()
        .map(|event| match event {
            McpSessionEvent::Connected { .. } => "connected",
            McpSessionEvent::Listed(_) => "listed",
            McpSessionEvent::Call(_) => "call",
            _ => "other",
        })
        .collect()
}

/// Each call's row, in order.
fn rows(ran: &Ran) -> Vec<&RequestResult> {
    ran.events
        .iter()
        .filter_map(|event| match event {
            McpSessionEvent::Call(once) => Some(&once.result),
            _ => None,
        })
        .collect()
}

/// The first text block of each call's answer; empty when no call returned.
fn answers(ran: &Ran) -> Vec<String> {
    ran.events
        .iter()
        .filter_map(|event| match event {
            McpSessionEvent::Call(once) => {
                Some(match once.answer.as_ref().and_then(|a| a.content.first()) {
                    Some(McpContent::Text { text }) => text.clone(),
                    _ => String::new(),
                })
            }
            _ => None,
        })
        .collect()
}

fn listing(ran: &Ran) -> &McpSessionListing {
    ran.events
        .iter()
        .find_map(|event| match event {
            McpSessionEvent::Listed(listing) => Some(listing),
            _ => None,
        })
        .expect("a listing")
}

#[tokio::test]
async fn a_listed_session_connects_lists_then_calls_in_order() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, &calls_yaml(&[SUM]), "");
    let calls = vec![McpWhich::Saved(0), typed("add", r#"{"a": 2, "b": 3}"#)];
    let ran = session(&item, calls, true, RunOptions::new()).await;
    assert_eq!(kinds(&ran), ["connected", "listed", "call", "call"]);
    let listed = listing(&ran);
    let tools = &listed.tools;
    assert!(tools.iter().any(|t| t.name == "add"), "{tools:?}");
    assert!(listed.resources.is_ok() && listed.prompts.is_ok());
    assert_eq!(answers(&ran), ["3", "5"]);
    assert!(ran.setup.is_none());
    assert!(rows(&ran)[0].mcp.is_some() && rows(&ran)[1].mcp.is_none());
    // The listing reuses what setup fetched.
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_session_without_a_listing_emits_no_listed_event() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, &calls_yaml(&[SUM]), "");
    let ran = session(&item, vec![McpWhich::Saved(0)], false, RunOptions::new()).await;
    assert_eq!(kinds(&ran), ["connected", "call"]);
    assert_eq!(rows(&ran)[0].outcome, Outcome::Passed);
}

#[tokio::test]
async fn a_bare_list_returns_the_setup_row_with_both_session_scripts() {
    let server = mcp_server(McpScript::default()).await;
    let closed = "console.log('after')\ntest('closed', () => expect(bru.mcp.session.calls.length).to.equal(0))";
    let top = scripts(&[
        ("mcp:before-connect", "console.log('before')"),
        ("mcp:after-close", closed),
    ]);
    let item = http_item(&server.url, "", &top);
    let ran = session(&item, Vec::new(), true, on()).await;
    assert_eq!(kinds(&ran), ["connected", "listed"]);
    let row = ran.setup.as_ref().expect("the setup row");
    assert_eq!(row.outcome, Outcome::Passed, "{:?}", row.error);
    assert_eq!(console(row), ["log:before", "log:after"]);
    assert_eq!(tests(row), ["after-close closed: pass"]);
    assert!(row.mcp.is_none());
}

#[tokio::test]
async fn a_bare_list_fails_when_a_before_connect_test_fails() {
    let server = mcp_server(McpScript::default()).await;
    let failing = "test('x', () => expect(1).to.equal(2))";
    let item = http_item(
        &server.url,
        "",
        &scripts(&[("mcp:before-connect", failing)]),
    );
    let ran = session(&item, Vec::new(), true, on()).await;
    assert_eq!(kinds(&ran), ["connected", "listed"]);
    let row = ran.setup.as_ref().expect("the setup row");
    // With no call row, before-connect's tests are all that can decide the setup row.
    assert_eq!(row.outcome, Outcome::Failed);
    let listed = tests(row);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(listed[0].contains(" x: fail"), "{listed:?}");
    assert!(row.error.is_none(), "{:?}", row.error);
}

#[tokio::test]
async fn before_connect_lands_on_the_first_row_and_after_close_on_the_last() {
    let server = mcp_server(McpScript::default()).await;
    let top = scripts(&[
        ("mcp:before-connect", "console.log('before')"),
        (
            "mcp:after-close",
            "test('closed', () => expect(1).to.equal(2))",
        ),
    ]);
    let item = http_item(&server.url, &calls_yaml(&[SUM, SUM]), &top);
    let calls = vec![McpWhich::Saved(0), McpWhich::Saved(1)];
    let ran = session(&item, calls, false, on()).await;
    let rows = rows(&ran);
    assert_eq!(console(rows[0]), ["log:before"]);
    assert!(tests(rows[0]).is_empty(), "{:?}", tests(rows[0]));
    assert_eq!(rows[0].outcome, Outcome::Passed);
    assert_eq!(tests(rows[1]).len(), 1, "{:?}", tests(rows[1]));
    assert_eq!(rows[1].outcome, Outcome::Failed);
    assert!(ran.setup.is_none());
}

#[tokio::test]
async fn a_later_call_resolves_after_the_earlier_calls_script() {
    let server = mcp_server(McpScript::default()).await;
    let next = ("next", "add", r#"{"a": {{n}}, "b": 1}"#);
    let set = "bru.setVar('n', bru.mcp.response.result.structuredContent.sum)";
    let top = scripts(&[("after-response", set)]);
    let item = http_item(&server.url, &calls_yaml(&[SUM, next]), &top);
    let calls = vec![McpWhich::Saved(0), McpWhich::Saved(1)];
    let ran = session(&item, calls, false, on()).await;
    assert_eq!(answers(&ran), ["3", "4"], "{:?}", rows(&ran)[1].error);
}

#[tokio::test]
async fn a_refused_target_sits_on_every_row_and_on_a_bare_lists_setup_row() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, &calls_yaml(&[SUM, SUM]), "");
    let refuse = || Arc::new(|_: &McpTarget| Some("not here".to_owned()));
    let calls = vec![McpWhich::Saved(0), McpWhich::Saved(1)];
    let ran = session(&item, calls, true, RunOptions::new().mcp_guard(refuse())).await;
    assert_eq!(kinds(&ran), ["call", "call"]);
    for row in rows(&ran) {
        assert!(
            matches!(&row.error, Some(RunError::Refused { message, .. }) if message == "not here"),
            "{:?}",
            row.error
        );
    }
    assert!(ran.setup.is_none());
    let bare = session(
        &item,
        Vec::new(),
        true,
        RunOptions::new().mcp_guard(refuse()),
    )
    .await;
    assert!(bare.events.is_empty());
    let row = bare.setup.as_ref().expect("the setup row");
    assert_eq!(row.outcome, Outcome::Errored);
    assert!(
        matches!(&row.error, Some(RunError::Refused { .. })),
        "{:?}",
        row.error
    );
    assert!(
        server
            .seen
            .client_capabilities
            .lock()
            .expect("lock")
            .is_none()
    );
}

#[tokio::test]
async fn a_before_connect_skip_skips_every_row_unconnected() {
    let server = mcp_server(McpScript::default()).await;
    let top = scripts(&[("mcp:before-connect", "bru.runner.skipRequest()")]);
    let item = http_item(&server.url, &calls_yaml(&[SUM]), &top);
    let ran = session(&item, vec![McpWhich::Saved(0)], true, on()).await;
    assert_eq!(kinds(&ran), ["call"]);
    assert_eq!(rows(&ran)[0].outcome, Outcome::Skipped);
    assert_eq!(
        rows(&ran)[0].skipped_by,
        Some(apinata_core::SkipCause::ScriptSkip)
    );
    let bare = session(&item, Vec::new(), true, on()).await;
    assert!(bare.events.is_empty());
    assert_eq!(
        bare.setup.as_ref().expect("the setup row").outcome,
        Outcome::Skipped
    );
    assert_eq!(
        bare.setup.as_ref().expect("the setup row").skipped_by,
        Some(apinata_core::SkipCause::ScriptSkip)
    );
    assert!(
        server
            .seen
            .client_capabilities
            .lock()
            .expect("lock")
            .is_none()
    );
}

#[tokio::test]
async fn a_failed_tool_listing_fails_every_row_without_connecting() {
    let script = McpScript {
        tools_fail: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let item = http_item(&server.url, &calls_yaml(&[SUM]), "");
    let ran = session(&item, vec![McpWhich::Saved(0)], true, RunOptions::new()).await;
    assert_eq!(kinds(&ran), ["call"]);
    assert_eq!(rows(&ran)[0].outcome, Outcome::Errored);
    assert!(rows(&ran)[0].error.is_some());
    assert_eq!(answers(&ran), [""]);
}

#[tokio::test]
async fn a_failed_prompt_listing_keeps_the_other_lists_and_the_calls() {
    let script = McpScript {
        prompts_fail: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let item = http_item(&server.url, &calls_yaml(&[SUM]), "");
    let ran = session(&item, vec![McpWhich::Saved(0)], true, RunOptions::new()).await;
    let listed = listing(&ran);
    assert!(listed.resources.is_ok());
    assert!(listed.prompts.is_err());
    assert_eq!(answers(&ran), ["3"]);
}

#[tokio::test]
async fn a_server_that_declares_no_tools_lists_none_and_sends_no_call() {
    let script = McpScript {
        tools_undeclared: true,
        ..McpScript::default()
    };
    let server = mcp_server(script).await;
    let item = http_item(&server.url, "", "");
    let ran = session(&item, vec![typed("slow", "{}")], true, RunOptions::new()).await;
    assert_eq!(kinds(&ran), ["connected", "listed", "call"]);
    let listed = listing(&ran);
    assert!(listed.tools.is_empty());
    assert!(listed.resources.as_ref().is_ok_and(|r| !r.is_empty()));
    assert!(listed.prompts.as_ref().is_ok_and(|p| !p.is_empty()));
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 0);
    let row = rows(&ran)[0];
    assert_eq!(row.outcome, Outcome::Failed);
    let error = row.error.as_ref().map(ToString::to_string);
    assert_eq!(error.as_deref(), Some("the server offers no tool `slow`"));
    assert_eq!(answers(&ran), [""]);
    // A `slow` call that reached the server would be counted as waiting there.
    assert_eq!(server.seen.waiting.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn debug_of_the_events_shows_sizes_and_never_a_secret() {
    const SECRET: &str = "8642097531";
    let server = mcp_server(McpScript::default()).await;
    let options = ContextOptions::new().sensitive_env_var("n", SECRET);
    let under = format!("  url: \"{}\"\n", server.url);
    let item = mcp_item(ROOT, "http", &under, "", options);
    let calls = vec![typed("add", r#"{"a": {{n}}, "b": 0}"#)];
    let ran = session(&item, calls, true, RunOptions::new()).await;
    assert_eq!(answers(&ran), [SECRET]);
    let shown = format!("{:?}", ran.events);
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(shown.contains("answer_bytes"), "{shown}");
    assert!(shown.contains("hidden: "), "{shown}");
}
