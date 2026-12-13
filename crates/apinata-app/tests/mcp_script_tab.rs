//! An MCP tab edits its after-call script and tests in the MCP script section.

use crate::support::*;

use apinata_app::request_editor::{RequestEditor, Section};
use apinata_core::{ScriptPhase, ScriptTrust, script_hash};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

/// An HTTP MCP item with `extra` appended (a `runtime` block or nothing).
pub fn mcp_with(extra: &str) -> String {
    format!(
        "info:\n  name: m\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"http://127.0.0.1:9/mcp\"\n{extra}"
    )
}

pub const SCRIPTS: &str = "\nruntime:\n  scripts:\n    - type: before-request\n      code: console.log(\"pre\");\n    - type: after-response\n      code: bru.setVar(\"n\", 1);\n";

/// `m.yml` holding `item`, open in a real tab; returns the collection, app and its editor.
pub fn open_mcp(cx: &mut TestAppContext, item: &str) -> (TempDir, Started, Entity<RequestEditor>) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("m.yml", item)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("m.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let e = cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    });
    e.update(cx, |e, cx| e.show(Section::Script, cx));
    frame(cx, s.win);
    (col, s, e)
}

#[gpui_kit::test]
fn loading_an_mcp_item_types_nothing(cx: &mut TestAppContext) {
    let (_col, s, e) = open_mcp(cx, &mcp_with(SCRIPTS));
    let mcp = cx.read(|app| e.read(app).mcp_script().clone());
    let after = mcp
        .read_with(cx, |m, _| m.code(ScriptPhase::PostResponse).cloned())
        .unwrap();
    assert_eq!(
        after.read_with(cx, |c, _| c.value().to_string()),
        "bru.setVar(\"n\", 1);"
    );
    // ASSUMED in the design: a load sets text without a change event, so nothing is typed.
    assert!(e.read_with(cx, |e, cx| e.typed_scripts(cx)).is_empty());
    assert!(!view_of(cx, &s.ws, &s.root, "m.yml").dirty);
    // The request section is neither drawn nor loaded on an MCP tab.
    let http = cx.read(|app| e.read(app).script().clone());
    let pre = http
        .read_with(cx, |h, _| h.code(ScriptPhase::PreRequest).cloned())
        .unwrap();
    assert_eq!(pre.read_with(cx, |c, _| c.value().to_string()), "");
    assert!(!shown(cx, s.win, "script-pre-request-code"));
    assert!(shown(cx, s.win, "script-post-response-code"));
}

#[gpui_kit::test]
fn a_test_typed_on_an_mcp_tab_saves_and_is_approved(cx: &mut TestAppContext) {
    let (col, s, e) = open_mcp(cx, &mcp_with(""));
    let text = "test('ok', () => {});";
    replace_code(cx, s.win, Some("script-section"), "script-tests-code", text);
    cx.run_until_parked();
    let typed = e.read_with(cx, |e, cx| script_texts(e.typed_scripts(cx)));
    assert_eq!(typed, vec![text.to_owned()]);
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
    let file = col.path().join("m.yml");
    wait_real(cx, |_| {
        std::fs::read_to_string(&file)
            .unwrap_or_default()
            .contains("type: tests")
    });
    settle(cx);
    let trust = s.files.path().join("script-trust.json");
    let approved = ScriptTrust::load(trust)
        .map(|t| t.is_approved(&s.root, &script_hash(text)))
        .unwrap_or(false);
    assert!(approved, "a script typed on an MCP tab is approved on save");
}
