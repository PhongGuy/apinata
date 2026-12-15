//! An MCP tab's call judged after it returns: the texts its gate offers, and `check_mcp_call`.

use std::sync::Arc;
use std::time::Duration;

use apinata_core::{
    CancelHandle, ContextOptions, ExecutionMode, ItemPath, McpAnswered, McpCallResult, McpContent,
    Outcome, RequestResult, RunOptions, ScriptPhase, ScriptText, ScriptTextKind, Verdict,
    check_mcp_call, mcp_call, script_texts, script_texts_for,
};

use crate::common::mcp::{McpItem, calls_yaml, mcp_exec, mcp_item};
use crate::common::{ROOT, request, setup};
use crate::script_support::{console, on, script, tests};

const ADD: &str = r#"{"a": 2, "b": 3}"#;

/// Every phase, so keeping these keeps everything.
const ALL: [ScriptPhase; 7] = [
    ScriptPhase::PreRequest,
    ScriptPhase::PostResponse,
    ScriptPhase::Tests,
    ScriptPhase::BeforeCallStart,
    ScriptPhase::AfterCallEnd,
    ScriptPhase::BeforeConnect,
    ScriptPhase::AfterClose,
];

/// A script per phase, a JavaScript variable, a JavaScript left side and a template right side.
const HTTP: &str = "info:\n  name: R\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/ok\"\nruntime:\n  scripts:\n    - type: before-request\n      code: \"bru.setVar('a', 1)\"\n    - type: after-response\n      code: \"bru.setVar('b', 2)\"\n    - type: tests\n      code: \"test('t', () => {})\"\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: \"res.status * 2\"\n        method: jsonq\n      variable:\n        name: twice\n        scope: runtime\n  assertions:\n    - expression: \"res.status + 1\"\n      operator: eq\n      value: \"201\"\n    - expression: res.status\n      operator: eq\n      value: \"${200}\"\n";

/// `runtime.scripts` holding each (type, code).
fn scripts(items: &[(&str, &str)]) -> String {
    let body: String = items
        .iter()
        .map(|(kind, code)| script(kind, code))
        .collect();
    format!("runtime:\n  scripts:\n{body}")
}

/// An HTTP MCP item `m.yml` nothing serves, with one saved call "Sum" to `add` with `args`.
fn mcp_with(top: &str, options: ContextOptions, args: &str) -> McpItem {
    let under = format!(
        "  url: \"http://127.0.0.1:1/mcp\"\n{}",
        calls_yaml(&[("Sum", "add", args)])
    );
    mcp_item(ROOT, "http", &under, top, options)
}

fn mcp(top: &str, options: ContextOptions) -> McpItem {
    mcp_with(top, options, ADD)
}

fn kinds(texts: &[ScriptText]) -> Vec<String> {
    (texts.iter())
        .map(|t| match &t.kind {
            ScriptTextKind::Script { phase, .. } => phase.as_str().to_owned(),
            ScriptTextKind::Variable { name } => format!("variable {name}"),
            ScriptTextKind::AssertionLeft => "left".to_owned(),
            ScriptTextKind::AssertionRight => "right".to_owned(),
            _ => "other".to_owned(),
        })
        .collect()
}

#[test]
fn every_phase_lists_exactly_what_script_texts_lists() {
    let (_dir, c, ctx) = setup(&[("opencollection.yml", ROOT), ("r.yml", HTTP)]);
    let req = request(&c, "r.yml");
    let all = script_texts(req, &ctx);
    let want = [
        "pre-request",
        "post-response",
        "tests",
        "variable twice",
        "left",
        "right",
    ];
    assert_eq!(kinds(&all), want);
    assert_eq!(script_texts_for(req, &ctx, &ALL), all);
    // Variables and assertions belong to no phase, so they stay whatever phases are asked for.
    let after = script_texts_for(req, &ctx, &[ScriptPhase::PostResponse]);
    assert_eq!(
        kinds(&after),
        ["post-response", "variable twice", "left", "right"]
    );
}

#[test]
fn an_after_call_script_equal_to_before_connect_is_offered_as_after_call() {
    let same = "console.log('same')";
    let top = scripts(&[
        ("mcp:before-connect", same),
        ("after-response", same),
        ("mcp:after-close", "console.log('bye')"),
    ]);
    let item = mcp(&top, ContextOptions::new());
    // The full list keeps the first copy, before-connect's, so filtering it would drop the call's.
    let all = script_texts(&item.file, &item.ctx);
    assert_eq!(kinds(&all), ["before-connect", "after-close"]);
    let phases = [ScriptPhase::PostResponse, ScriptPhase::Tests];
    let call = script_texts_for(&item.file, &item.ctx, &phases);
    assert_eq!(kinds(&call), ["post-response"]);
    assert_eq!(call[0].text, same);
}

#[test]
fn an_offered_text_still_masks_a_secret() {
    let code = "const k = 'S3cret-value-9'";
    let options = ContextOptions::new().sensitive_env_var("tok", "S3cret-value-9");
    let item = mcp(&scripts(&[("tests", code)]), options);
    let phases = [ScriptPhase::PostResponse, ScriptPhase::Tests];
    let call = script_texts_for(&item.file, &item.ctx, &phases);
    assert_eq!(call.len(), 1);
    assert_eq!(call[0].text, code);
    assert_eq!(
        (call[0].shown.as_str(), call[0].masked),
        ("const k = '<secret>'", true)
    );
}

const FIVE: &str = "  assertions:\n    - expression: res.body.content[0].text\n      operator: eq\n      value: \"'5'\"\n";

fn standalone() -> RunOptions {
    on().execution_mode(ExecutionMode::Standalone)
}

/// Saved call 0 of `item`, answered "5" after 4 ms, as saved call `saved`.
fn answered(item: &McpItem, saved: Option<usize>) -> McpAnswered {
    let outgoing = mcp_call(&item.file, &item.ctx, 0).expect("resolves");
    let five = McpCallResult::new(
        false,
        vec![McpContent::Text {
            text: "5".to_owned(),
        }],
        None,
    );
    McpAnswered::new(outgoing, five, Duration::from_millis(4)).saved_call(saved)
}

async fn check(item: &McpItem, answered: McpAnswered, opts: RunOptions) -> RequestResult {
    let exec = Arc::new(mcp_exec());
    let path = ItemPath::new("m.yml").expect("item path");
    check_mcp_call(
        path,
        &item.file,
        answered,
        &item.ctx,
        &exec,
        &opts,
        &CancelHandle::new(),
    )
    .await
}

fn verdicts(r: &RequestResult) -> Vec<&'static str> {
    (r.assertions.iter())
        .map(|a| match a.verdict() {
            Verdict::Pass => "pass",
            Verdict::Fail { .. } => "fail",
            _ => "skipped",
        })
        .collect()
}

#[tokio::test]
async fn assertions_and_tests_run_and_a_failing_test_fails_the_call() {
    let code = "test('passes', () => {});\ntest('fails', () => expect(1).to.equal(2));";
    let item = mcp(
        &format!("{}{FIVE}", scripts(&[("tests", code)])),
        ContextOptions::new(),
    );
    let r = check(&item, answered(&item, Some(0)), standalone()).await;
    assert_eq!(verdicts(&r), ["pass"], "{:?}", r.assertions);
    let found = tests(&r);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0], "tests passes: pass");
    assert!(found[1].starts_with("tests fails: fail"), "{found:?}");
    assert_eq!(r.outcome, Outcome::Failed);
}

#[tokio::test]
async fn only_a_saved_call_has_a_title_an_index_and_a_summary() {
    let code = "test('at ' + bru.mcp.request.title + '#' + bru.mcp.request.index, () => {});";
    let item = mcp(&scripts(&[("tests", code)]), ContextOptions::new());
    let typed = check(&item, answered(&item, None), standalone()).await;
    assert_eq!(tests(&typed), ["tests at #null: pass"]);
    assert!(typed.mcp.is_none());
    let saved = check(&item, answered(&item, Some(0)), standalone()).await;
    assert_eq!(tests(&saved), ["tests at Sum#0: pass"]);
    let s = saved.mcp.as_ref().expect("a saved call's summary");
    assert_eq!(
        (s.index, s.title.as_str(), s.tool.as_str()),
        (0, "Sum", "add")
    );
    assert_eq!(s.is_error, Some(false));
}

#[tokio::test]
async fn a_throwing_after_call_script_errors_an_entry_and_logs_it() {
    let item = mcp(
        &scripts(&[("after-response", "throw new Error('after broke')")]),
        ContextOptions::new(),
    );
    let r = check(&item, answered(&item, Some(0)), standalone()).await;
    let errored = (r.tests.iter()).any(|t| t.script_error && t.phase == ScriptPhase::PostResponse);
    assert!(errored, "{:?}", tests(&r));
    let lines = console(&r);
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("error:") && l.contains("after broke")),
        "{lines:?}"
    );
}

#[tokio::test]
async fn set_var_reaches_the_contexts_runtime_variables() {
    let item = mcp(
        &scripts(&[("after-response", "bru.setVar('seen', 'yes')")]),
        ContextOptions::new(),
    );
    check(&item, answered(&item, Some(0)), standalone()).await;
    let entries = item.ctx.runtime_vars().entries();
    let seen = entries
        .iter()
        .find(|v| v.name() == "seen")
        .and_then(|v| v.value());
    assert_eq!(seen, Some("yes"));
}

#[tokio::test]
async fn with_scripts_off_assertions_still_run_and_the_tests_script_is_skipped() {
    let top = format!(
        "{}{FIVE}",
        scripts(&[
            ("after-response", "bru.setVar('ran', '1')"),
            ("tests", "test('t', () => {})"),
        ])
    );
    let item = mcp(&top, ContextOptions::new());
    let r = check(&item, answered(&item, Some(0)), RunOptions::new()).await;
    assert_eq!(verdicts(&r), ["pass"]);
    assert_eq!(
        tests(&r),
        ["tests this request's tests: skipped scripts are off"]
    );
    assert_eq!(r.outcome, Outcome::Passed);
    assert!(
        !r.is_unverified(),
        "the passing assertion still verifies it"
    );
}

#[tokio::test]
async fn with_scripts_off_a_call_whose_only_check_is_a_tests_script_is_unverified() {
    let item = mcp(
        &scripts(&[("tests", "test('t', () => {})")]),
        ContextOptions::new(),
    );
    let r = check(&item, answered(&item, Some(0)), RunOptions::new()).await;
    assert_eq!(
        tests(&r),
        ["tests this request's tests: skipped scripts are off"]
    );
    assert_eq!(r.outcome, Outcome::Passed);
    assert!(r.is_unverified() && !r.has_no_checks());
}

#[tokio::test]
async fn with_scripts_off_an_after_call_script_alone_records_nothing() {
    let item = mcp(
        &scripts(&[("after-response", "bru.setVar('ran', '1')")]),
        ContextOptions::new(),
    );
    let r = check(&item, answered(&item, Some(0)), RunOptions::new()).await;
    assert!(r.tests.is_empty(), "{:?}", tests(&r));
    assert!(r.has_no_checks());
}

#[tokio::test]
async fn the_calls_and_the_targets_hidden_values_are_masked() {
    let code = "console.log(bru.mcp.request.arguments.a, 'tgt-s3cr3t');\ntest('saw ' + bru.mcp.request.arguments.a, () => {});";
    // A process.env value expanded into the arguments is sensitive, so `outgoing.hidden()` carries it.
    let options = ContextOptions::new().process_env([("N", "918273645")]);
    let item = mcp_with(
        &scripts(&[("tests", code)]),
        options,
        r#"{"a": {{process.env.N}}, "b": 0}"#,
    );
    let answered = answered(&item, Some(0)).hidden(vec!["tgt-s3cr3t".to_owned()]);
    let r = check(&item, answered, standalone()).await;
    let shown: Vec<String> = console(&r)
        .iter()
        .chain(tests(&r).iter())
        .map(|l| r.redact(l))
        .collect();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(
        shown
            .iter()
            .all(|l| !l.contains("918273645") && !l.contains("tgt-s3cr3t")),
        "{shown:?}"
    );
    assert!(shown.iter().all(|l| l.contains("[redacted]")), "{shown:?}");
}
