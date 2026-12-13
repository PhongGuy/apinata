//! An MCP tab's tool call runs its after-call script, tests and assertions behind the gate.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use crate::support::*;

use apinata_app::script_gate::{Prepared, call_texts, prepare_texts};
use apinata_core::{
    ContextOptions, ItemPath, RequestFile, ScriptPhase, ScriptText, ScriptTextKind, VarContext,
};
use gpui_kit::TestAppContext;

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
