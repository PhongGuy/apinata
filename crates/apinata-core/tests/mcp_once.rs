//! `run_mcp_once`: one saved or typed call of an MCP item through a run's setup, guards and
//! checks, with the tool's answer and the item's after-close script.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use apinata_core::{
    CancelHandle, ContextOptions, ItemPath, McpContent, McpOnce, McpOnceCall, McpTarget, McpWhich,
    Outcome, ResolveError, RunError, RunOptions, run_mcp_once,
};

use crate::common::mcp::{McpItem, calls_yaml, http_item, mcp_exec, mcp_item};
use crate::common::mcp_server::{McpScript, mcp_server};
use crate::common::{ROOT, bounded};
use crate::script_support::{on, script, tests};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

/// `runtime.scripts` holding one `kind` script with `code`.
fn scripts(kind: &str, code: &str) -> String {
    format!("runtime:\n  scripts:\n{}", script(kind, code))
}

fn typed(tool: &str, args: &str) -> McpWhich {
    McpWhich::Typed {
        tool: tool.to_owned(),
        args_text: args.to_owned(),
    }
}

fn t(text: &str) -> McpContent {
    McpContent::Text {
        text: text.to_owned(),
    }
}

/// The answer's blocks; empty when no call returned.
fn blocks(once: &McpOnce) -> Vec<McpContent> {
    (once.answer.as_ref()).map_or_else(Vec::new, |a| a.content.clone())
}

/// Runs `which` on `item` once under `opts` with a fresh executor, bounded to 60 s.
async fn once(item: &McpItem, which: McpWhich, opts: RunOptions) -> McpOnce {
    let exec = Arc::new(mcp_exec());
    let path = ItemPath::new("m.yml").expect("item path");
    let cancel = CancelHandle::new();
    let (call, root) = (McpOnceCall::new(path, which), item.dir.path());
    bounded(run_mcp_once(
        call, &item.file, &item.ctx, &exec, &opts, &cancel, root,
    ))
    .await
}

#[tokio::test]
async fn a_saved_call_runs_with_its_summary_and_answer() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, &calls_yaml(&[("x", "fail", ""), SUM]), "");
    let got = once(&item, McpWhich::Saved(1), RunOptions::new()).await;
    assert_eq!(
        got.result.outcome,
        Outcome::Passed,
        "{:?}",
        got.result.error
    );
    let s = got.result.mcp.as_ref().expect("a saved call's summary");
    assert_eq!(
        (s.index, s.title.as_str(), s.tool.as_str(), s.is_error),
        (1, "sum", "add", Some(false))
    );
    assert_eq!(blocks(&got), [t("3")]);
    assert_eq!(server.seen.tool_lists.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_typed_call_has_no_saved_summary_and_hides_what_it_expanded() {
    const SECRET: &str = "73519";
    let server = mcp_server(McpScript::default()).await;
    let options = ContextOptions::new().sensitive_env_var("n", SECRET);
    let under = format!("  url: \"{}\"\n", server.url);
    let item = mcp_item(ROOT, "http", &under, "", options);
    let got = once(
        &item,
        typed("add", r#"{"a": {{n}}, "b": 0}"#),
        RunOptions::new(),
    )
    .await;
    assert_eq!(
        got.result.outcome,
        Outcome::Passed,
        "{:?}",
        got.result.error
    );
    assert!(got.result.mcp.is_none());
    assert_eq!(blocks(&got), [t(SECRET)]);
    assert!(got.result.hidden_values().iter().any(|v| v == SECRET));
}

#[tokio::test]
async fn debug_shows_the_answers_size_and_never_the_answer() {
    const SECRET: &str = "8642097531";
    let server = mcp_server(McpScript::default()).await;
    let options = ContextOptions::new().sensitive_env_var("n", SECRET);
    let under = format!("  url: \"{}\"\n", server.url);
    let item = mcp_item(ROOT, "http", &under, "", options);
    let got = once(
        &item,
        typed("add", r#"{"a": {{n}}, "b": 0}"#),
        RunOptions::new(),
    )
    .await;
    assert_eq!(blocks(&got), [t(SECRET)]);
    let shown = format!("{got:?}");
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(shown.contains("answer_bytes"), "{shown}");
}

#[tokio::test]
async fn a_typed_tool_the_server_does_not_list_fails_without_a_call() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, "", "");
    let got = once(&item, typed("echo", "{}"), RunOptions::new()).await;
    assert_eq!(got.result.outcome, Outcome::Failed);
    let error = got.result.error.as_ref().map(ToString::to_string);
    assert_eq!(error.as_deref(), Some("the server offers no tool `echo`"));
    assert!(got.answer.is_none());
}

#[tokio::test]
async fn typed_arguments_that_are_not_json_error_naming_the_tool_only() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, "", "");
    let got = once(&item, typed("add", "{nope"), RunOptions::new()).await;
    assert_eq!(got.result.outcome, Outcome::Errored);
    assert!(
        matches!(
            &got.result.error,
            Some(RunError::Resolve(ResolveError::McpArgsJson { title, .. })) if title == "add"
        ),
        "{:?}",
        got.result.error
    );
    assert!(got.answer.is_none());
}

const CLOSED: &str = "test('closed', () => expect(bru.mcp.session.calls.map(c => [c.index, c.tool])).to.deep.equal([[null, 'add']]))";

#[tokio::test]
async fn after_close_runs_once_after_a_typed_call_and_sees_it_unnumbered() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, "", &scripts("mcp:after-close", CLOSED));
    let got = once(&item, typed("add", r#"{"a": 2, "b": 3}"#), on()).await;
    assert_eq!(blocks(&got), [t("5")]);
    assert_eq!(tests(&got.result), ["after-close closed: pass"]);
    assert_eq!(
        got.result.outcome,
        Outcome::Passed,
        "{:?}",
        got.result.error
    );
}

#[tokio::test]
async fn an_mcp_guard_refusal_connects_nothing() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, &calls_yaml(&[SUM]), "");
    let refuse = Arc::new(|_: &McpTarget| Some("not here".to_owned()));
    let got = once(
        &item,
        McpWhich::Saved(0),
        RunOptions::new().mcp_guard(refuse),
    )
    .await;
    assert_eq!(got.result.outcome, Outcome::Errored);
    assert!(
        matches!(&got.result.error, Some(RunError::Refused { message, .. }) if message == "not here"),
        "{:?}",
        got.result.error
    );
    assert!(got.answer.is_none());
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
async fn a_before_connect_skip_ends_the_call_skipped_and_unconnected() {
    let server = mcp_server(McpScript::default()).await;
    let top = scripts("mcp:before-connect", "bru.runner.skipRequest()");
    let item = http_item(&server.url, &calls_yaml(&[SUM]), &top);
    let got = once(&item, McpWhich::Saved(0), on()).await;
    assert_eq!(got.result.outcome, Outcome::Skipped);
    assert_eq!(
        got.result.skipped_by,
        Some(apinata_core::SkipCause::ScriptSkip)
    );
    assert!(got.answer.is_none());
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
async fn a_cancel_during_the_call_cancels_it() {
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, "", "");
    let cancel = CancelHandle::new();
    let task = tokio::spawn({
        let cancel = cancel.clone();
        async move {
            let exec = Arc::new(mcp_exec());
            let path = ItemPath::new("m.yml").expect("item path");
            let (opts, root) = (RunOptions::new(), item.dir.path());
            let call = McpOnceCall::new(path, typed("slow", "{}"));
            run_mcp_once(call, &item.file, &item.ctx, &exec, &opts, &cancel, root).await
        }
    });
    bounded(async {
        while server.seen.waiting.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    cancel.cancel();
    let got = bounded(task).await.expect("joins");
    assert_eq!(got.result.outcome, Outcome::Cancelled);
    assert!(got.answer.is_none());
}

// The after-close script reads why a call was not sent, without the hidden character the
// row's own error names.
#[tokio::test]
async fn after_close_reads_bad_arguments_without_the_hidden_character() {
    const SEEN: &str = "test('closed', () => expect(bru.mcp.session.calls.map(c => c.error)).to.deep.equal(['the arguments of call `add` are not valid JSON']))";
    let server = mcp_server(McpScript::default()).await;
    let item = http_item(&server.url, "", &scripts("mcp:after-close", SEEN));
    let got = once(&item, typed("add", "{\"a\":\u{200b}1}"), on()).await;
    assert_eq!(tests(&got.result), ["after-close closed: pass"]);
    let error = got.result.error.as_ref().map(ToString::to_string);
    assert_eq!(
        error.as_deref(),
        Some(
            "the arguments of call `add` are not valid JSON: hidden character U+200B at line 1 \
             column 6"
        )
    );
}
