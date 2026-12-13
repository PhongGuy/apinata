//! An MCP tab's tool call runs its after-call script, tests and assertions behind the gate.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::mcp_connect::{connect as connect_http, live, wait_open as wait_http};
use crate::mcp_launch_connect::{Local, open_always};
use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpChecks, McpListing, McpModel, McpSubject};
use apinata_app::mcp_result::ResultBlock;
use apinata_app::script_gate::{Prepared, call_texts, prepare_texts};
use apinata_core::{
    ContextOptions, ItemPath, McpEventKind, RequestFile, ScriptPhase, ScriptText, ScriptTextKind,
    VarContext,
};
use gpui_kit::{AppContext as _, Entity, TestAppContext};

/// A top-level `runtime.scripts` block holding each (type, code).
pub(crate) fn scripts(items: &[(&str, &str)]) -> String {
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
