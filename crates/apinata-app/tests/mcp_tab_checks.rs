//! An MCP tab's tool call runs its after-call script, tests and assertions behind the gate.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::mcp_connect::{connect as connect_http, live, wait_open as wait_http};
use crate::mcp_launch_connect::{Local, answer, open_always};
use crate::support::*;

use apinata_app::mcp_model::{
    McpCallOutcome, McpChecks, McpListing, McpModel, McpPhase, McpSubject,
};
use apinata_app::mcp_result::ResultBlock;
use apinata_app::request_editor::Section;
use apinata_app::script_gate::{Prepared, call_texts, prepare_texts};
use apinata_core::{
    ContextOptions, ItemPath, McpEventKind, Outcome, RequestFile, ScriptPhase, ScriptText,
    ScriptTextKind, VarContext, Verdict,
};
use gpui_kit::{AppContext as _, Entity, TestAppContext};

/// A top-level `runtime.scripts` block holding each (type, code).
fn scripts(items: &[(&str, &str)]) -> String {
    let mut text = String::from("\nruntime:\n  scripts:\n");
    for (kind, code) in items {
        let code = serde_json::to_string(code).unwrap();
        text.push_str(&format!("    - type: {kind}\n      code: {code}\n"));
    }
    text
}

/// What the tab offers the gate for `tools.yml` holding `top`, read from disk.
fn offered(top: &str) -> Vec<(ItemPath, ScriptText)> {
    let item = format!("{}{top}", mcp_item("http://127.0.0.1:9/mcp"));
    let col = write_tree(&[("opencollection.yml", ROOT), ("tools.yml", &item)]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    let file = RequestFile::load(col.path().join("tools.yml")).unwrap();
    call_texts(&ip("tools.yml"), &file, &ctx)
}

fn phases(texts: &[(ItemPath, ScriptText)]) -> Vec<ScriptPhase> {
    (texts.iter())
        .map(|(item, t)| {
            assert_eq!(*item, ip("tools.yml"));
            match t.kind {
                ScriptTextKind::Script { phase, .. } => phase,
                ref other => panic!("{other:?}"),
            }
        })
        .collect()
}

/// `Some(enabled)` when `prepare_texts` decided at once, `None` when it asks.
fn gated(
    cx: &mut TestAppContext,
    root: PathBuf,
    texts: Vec<(ItemPath, ScriptText)>,
) -> Option<bool> {
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    cx.update(|cx| {
        cx.spawn(async move |cx| {
            let ready = match prepare_texts(root, texts, cx) {
                Prepared::Ready(gated) => Some(gated.scripts.is_enabled()),
                Prepared::Ask(_) => None,
            };
            *out.borrow_mut() = Some(ready);
        })
        .detach()
    });
    cx.run_until_parked();
    slot.take().expect("prepare_texts finished")
}

#[test]
fn the_tab_offers_only_its_after_call_and_tests_texts() {
    let top = scripts(&[
        ("mcp:before-connect", "console.log('b')"),
        ("after-response", "console.log('a')"),
        ("tests", "test('t', () => {})"),
        ("mcp:after-close", "console.log('c')"),
    ]);
    assert_eq!(
        phases(&offered(&top)),
        [ScriptPhase::PostResponse, ScriptPhase::Tests]
    );
    assert!(offered(&scripts(&[("mcp:before-connect", "console.log('b')")])).is_empty());
}

#[gpui_kit::test]
fn an_undecided_collection_asks_only_when_the_call_has_a_text(cx: &mut TestAppContext) {
    http_ready(cx);
    let item = mcp_item("http://127.0.0.1:9/mcp");
    let col = write_tree(&[("opencollection.yml", ROOT), ("tools.yml", &item)]);
    let s = started(cx, &col);
    let after = offered(&scripts(&[("after-response", "console.log('a')")]));
    assert_eq!(gated(cx, s.root.clone(), after), None);
    let none = offered(&scripts(&[("mcp:before-connect", "console.log('b')")]));
    assert_eq!(gated(cx, s.root.clone(), none), Some(true));
}

/// The checks kept once the call in flight ends.
pub(crate) fn judged(cx: &mut TestAppContext, model: &Entity<McpModel>) -> Option<McpChecks> {
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    model.read_with(cx, |m, _| m.last_checks().cloned())
}

pub(crate) const ADD: &str = r#"{"a": 2, "b": 3}"#;

/// The stdio fixture item with a saved call "Sum" adding 2 and 3, then `top`.
pub(crate) fn checked_item(marker: &Path, top: &str) -> String {
    let args = serde_json::to_string(ADD).unwrap();
    let calls = format!(
        "  calls:\n    - title: Sum\n      selected: false\n      tool: add\n      arguments: {args}\n"
    );
    let item = stdio_item(marker, &[]).replacen("\nsettings:", &format!("{calls}\nsettings:"), 1);
    format!("{item}{top}")
}

fn local_with(cx: &mut TestAppContext, top: &str, allowed: bool) -> Local {
    http_ready(cx);
    let spot = tempfile::tempdir().unwrap();
    let item = checked_item(&spot.path().join("pid"), top);
    let col = write_tree(&[("opencollection.yml", ROOT), ("local.yml", &item)]);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        if allowed {
            allow_scripts(p, &root);
        }
    });
    let ws = s.ws.clone();
    let model = cx.new(|_| McpModel::new(ws));
    let l = Local {
        spot,
        _col: col,
        s,
        model,
    };
    open_always(cx, &l);
    l
}

fn tool_calls(cx: &mut TestAppContext, model: &Entity<McpModel>) -> usize {
    let call = McpEventKind::Sent {
        method: Some("tools/call".into()),
    };
    model.read_with(cx, |m, _| {
        m.log().events().filter(|e| e.kind == call).count()
    })
}

#[gpui_kit::test]
fn a_read_keeps_no_checks_and_a_connect_starts_with_none(cx: &mut TestAppContext) {
    let l = live(cx);
    connect_http(cx, &l);
    assert!(
        l.model.read_with(cx, |m, _| m.last_checks().is_none()),
        "a connect starts clean"
    );
    wait_http(cx, &l);
    wait_real(cx, |cx| {
        l.model
            .read_with(cx, |m, _| matches!(m.resources(), McpListing::Listed(_)))
    });
    l.model
        .update(cx, |m, cx| m.select_resource("file:///readme.md", cx));
    assert!(l.model.update(cx, |m, cx| m.read_resource(cx)));
    assert!(judged(cx, &l.model).is_none(), "a read keeps no checks");
    let subject = l.model.read_with(cx, |m, _| match m.last_call() {
        Some(McpCallOutcome::Done { subject, .. }) => Some(subject.clone()),
        _ => None,
    });
    assert_eq!(
        subject,
        Some(McpSubject::Resource("file:///readme.md".into()))
    );
}

#[gpui_kit::test]
fn a_stdio_tool_call_still_answers(cx: &mut TestAppContext) {
    let l = local_with(cx, "", true);
    let root = l.s.root.clone();
    assert!(l.model.update(cx, |m, cx| {
        m.select_tool("add", cx);
        m.set_args("add", ADD.to_owned(), cx);
        m.call(&root, ip("local.yml"), cx)
    }));
    judged(cx, &l.model);
    let blocks = l.model.read_with(cx, |m, _| match m.last_call() {
        Some(McpCallOutcome::Done { blocks, .. }) => blocks.clone(),
        other => panic!("{other:?}"),
    });
    assert_eq!(
        blocks,
        [ResultBlock {
            label: "Text".into(),
            body: "5".into()
        }]
    );
    assert_eq!(tool_calls(cx, &l.model), 1);
}

/// A passing assertion on the sum, then a passing and a failing test.
pub(crate) fn checks() -> String {
    let tests = "test('passes', () => {});\ntest('fails', () => expect(1).to.equal(2));";
    format!(
        "{}  assertions:\n    - expression: res.body.content[0].text\n      operator: eq\n      value: \"'5'\"\n",
        scripts(&[("tests", tests)])
    )
}

fn run_saved(cx: &mut TestAppContext, l: &Local, tool: &str, index: Option<usize>) {
    let root = l.s.root.clone();
    assert!(l.model.update(cx, |m, cx| m.run_saved(
        &root,
        ip("local.yml"),
        tool,
        ADD,
        index,
        cx
    )));
}

/// Whether the collection's runtime variables hold `name`.
fn has_var(cx: &mut TestAppContext, l: &Local, name: &str) -> bool {
    let vars =
        l.s.ws
            .read_with(cx, |w, cx| w.runtime_vars(&l.s.root, cx))
            .expect("open");
    vars.entries().iter().any(|v| v.name() == name)
}

fn asking(cx: &mut TestAppContext, l: &Local) {
    wait_real(cx, |cx| {
        frame(cx, l.s.win);
        present(cx, l.s.win, "script-trust-skip")
    });
    assert_eq!(tool_calls(cx, &l.model), 0, "sent while asking");
}

#[gpui_kit::test]
fn an_allowed_saved_call_runs_its_assertion_and_tests(cx: &mut TestAppContext) {
    let l = local_with(cx, &checks(), true);
    run_saved(cx, &l, "add", Some(0));
    let c = judged(cx, &l.model).expect("an answered call has checks");
    assert!(c.scripts_ran && c.had_scripts);
    assert_eq!(c.result.outcome, Outcome::Failed);
    assert!(matches!(c.result.assertions[..], [ref a] if matches!(a.verdict(), Verdict::Pass)));
    let names: Vec<&str> = c.result.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["passes", "fails"]);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| !l.model.read_with(cx, |m, _| m.is_live()));
    assert!(
        l.model.read_with(cx, |m, _| m.last_checks().is_some()),
        "a disconnect keeps them"
    );
}

#[gpui_kit::test]
fn the_saved_index_reaches_scripts_only_for_its_own_tool(cx: &mut TestAppContext) {
    let code = "test('at ' + bru.mcp.request.title + '#' + bru.mcp.request.index, () => {});";
    let l = local_with(cx, &scripts(&[("tests", code)]), true);
    let name = |c: &McpChecks| c.result.tests.first().map(|t| t.name.clone());
    run_saved(cx, &l, "add", Some(0));
    let saved = judged(cx, &l.model).expect("checks");
    assert_eq!(name(&saved).as_deref(), Some("at Sum#0"));
    assert!(saved.result.mcp.is_some());
    // The Call button's typed call is in no file.
    let root = l.s.root.clone();
    assert!(l.model.update(cx, |m, cx| {
        m.select_tool("add", cx);
        m.set_args("add", ADD.to_owned(), cx);
        m.call(&root, ip("local.yml"), cx)
    }));
    let typed = judged(cx, &l.model).expect("checks");
    assert_eq!(name(&typed).as_deref(), Some("at #null"));
    assert!(typed.result.mcp.is_none());
    // Call 0 is add, so a pid call at index 0 is not call 0.
    run_saved(cx, &l, "pid", Some(0));
    assert_eq!(
        name(&judged(cx, &l.model).expect("checks")).as_deref(),
        Some("at #null")
    );
}

#[gpui_kit::test]
fn an_unsaved_typed_script_is_asked_about_before_the_call(cx: &mut TestAppContext) {
    let l = local_with(cx, "", false);
    let tab =
        l.s.ws
            .update(cx, |w, cx| {
                w.open_item(&l.s.root, ip("local.yml"), true, cx)
            })
            .expect("opens");
    frame(cx, l.s.win);
    let e = cx.read(|app| {
        l.s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    });
    e.update(cx, |e, cx| e.show(Section::Script, cx));
    frame(cx, l.s.win);
    replace_code(
        cx,
        l.s.win,
        Some("script-section"),
        "script-tests-code",
        "test('typed', () => {});",
    );
    cx.run_until_parked();
    run_saved(cx, &l, "add", Some(0));
    asking(cx, &l);
    answer(cx, &l, "script-trust-skip");
    let c = judged(cx, &l.model).expect("an answered call has checks");
    assert!(!c.scripts_ran && c.had_scripts);
    let entries: Vec<(&str, bool)> = (c.result.tests.iter())
        .map(|t| {
            let off = matches!(&t.verdict, Verdict::Skipped { reason, .. } if reason == "scripts are off");
            (t.name.as_str(), off)
        })
        .collect();
    assert_eq!(entries, [("this request's tests", true)]);
    assert_eq!(tool_calls(cx, &l.model), 1);
}

#[gpui_kit::test]
fn a_file_script_equal_to_before_connect_is_still_asked_about(cx: &mut TestAppContext) {
    let same = "console.log('same')";
    let l = local_with(
        cx,
        &scripts(&[("mcp:before-connect", same), ("after-response", same)]),
        false,
    );
    run_saved(cx, &l, "add", Some(0));
    asking(cx, &l);
    answer(cx, &l, "script-trust-skip");
    assert!(!judged(cx, &l.model).expect("checks").scripts_ran);
}

#[gpui_kit::test]
fn a_disconnect_mid_check_keeps_nothing(cx: &mut TestAppContext) {
    let code = "bru.setVar('started', '1');\nawait bru.sleep(4000);\nbru.setVar('late', '1');";
    let l = local_with(cx, &scripts(&[("after-response", code)]), true);
    run_saved(cx, &l, "add", Some(0));
    // The script's first line proves the check, not the call, is what the disconnect drops.
    wait_real(cx, |cx| has_var(cx, &l, "started"));
    assert!(
        l.model.read_with(cx, |m, _| m.is_calling()),
        "the check finished too early"
    );
    l.model.update(cx, |m, cx| m.disconnect(cx));
    // The test dispatcher drops the cancelled call task, and so aborts its tokio work, only when run.
    cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(5000));
    cx.run_until_parked();
    assert!(
        !has_var(cx, &l, "late"),
        "the check ran on after the disconnect"
    );
    l.model.read_with(cx, |m, _| {
        assert!(m.last_call().is_none() && m.last_checks().is_none())
    });
}

#[gpui_kit::test]
fn a_cancel_mid_check_reads_cancelled(cx: &mut TestAppContext) {
    let code = "bru.setVar('started', '1');\nawait bru.sleep(4000);\nbru.setVar('late', '1');";
    let l = local_with(cx, &scripts(&[("after-response", code)]), true);
    run_saved(cx, &l, "add", Some(0));
    wait_real(cx, |cx| has_var(cx, &l, "started"));
    assert!(
        l.model.read_with(cx, |m, _| m.is_calling()),
        "the check finished too early"
    );
    assert!(l.model.update(cx, |m, cx| m.cancel_call(cx)));
    l.model.read_with(cx, |m, _| {
        assert_eq!(
            m.last_call(),
            Some(&McpCallOutcome::Cancelled {
                subject: McpSubject::Tool("add".into())
            })
        );
        assert!(m.last_checks().is_none() && !m.is_calling());
        assert_eq!(*m.phase(), McpPhase::Open);
    });
}

#[gpui_kit::test]
fn a_cancel_while_the_script_question_is_up_closes_it(cx: &mut TestAppContext) {
    let l = local_with(
        cx,
        &scripts(&[("after-response", "console.log('x')")]),
        false,
    );
    run_saved(cx, &l, "add", Some(0));
    asking(cx, &l);
    assert!(l.model.update(cx, |m, cx| m.cancel_call(cx)));
    wait_real(cx, |cx| {
        frame(cx, l.s.win);
        !present(cx, l.s.win, "script-trust-skip")
    });
    assert_eq!(tool_calls(cx, &l.model), 0, "nothing was sent");
    l.model.read_with(cx, |m, _| {
        assert!(matches!(
            m.last_call(),
            Some(McpCallOutcome::Cancelled { .. })
        ));
        assert_eq!(*m.phase(), McpPhase::Open);
    });
}

// Calls the stdio fixture's `pid` tool and returns the process id it answers with.
fn pid_now(cx: &mut TestAppContext, l: &Local) -> String {
    let root = l.s.root.clone();
    assert!(l.model.update(cx, |m, cx| {
        m.select_tool("pid", cx);
        m.call(&root, ip("local.yml"), cx)
    }));
    judged(cx, &l.model);
    match l.model.read_with(cx, |m, _| m.last_call().cloned()) {
        Some(McpCallOutcome::Done { blocks, .. }) => blocks[0].body.clone(),
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn a_cancelled_stdio_call_keeps_the_same_server(cx: &mut TestAppContext) {
    let l = local_with(cx, "", true);
    let before = pid_now(cx, &l);
    let root = l.s.root.clone();
    assert!(l.model.update(cx, |m, cx| {
        m.select_tool("slow", cx);
        m.call(&root, ip("local.yml"), cx)
    }));
    wait_real(cx, |cx| tool_calls(cx, &l.model) == 2);
    assert!(l.model.update(cx, |m, cx| m.cancel_call(cx)));
    assert!(matches!(
        l.model.read_with(cx, |m, _| m.last_call().cloned()),
        Some(McpCallOutcome::Cancelled { .. })
    ));
    assert_eq!(pid_now(cx, &l), before, "the same server process answers");
    assert_eq!(std::fs::read_to_string(l.marker()).unwrap(), before);
}
