//! An MCP tab's call judged after it returns: the texts its gate offers, and `check_mcp_call`.

use apinata_core::{
    ContextOptions, ScriptPhase, ScriptText, ScriptTextKind, script_texts, script_texts_for,
};

use crate::common::mcp::{McpItem, calls_yaml, mcp_item};
use crate::common::{ROOT, request, setup};
use crate::script_support::script;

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
