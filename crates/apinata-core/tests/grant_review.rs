//! What a human must see before a granted run.

use crate::script_support;

use apinata_core::{
    Collection, ContextOptions, ModuleChangeKind, ModuleRecord, ScriptTextKind, ScriptTrust,
    VarContext, grant_review, plan_script_texts, script_hash,
};
use script_support::*;

const SHARED: &str = "test('shared', () => {})";
const COLLECTION: &str = "bru.setVar('c', 1);";
const VAR: &str = "  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: \"1 + 2\"\n        method: jsonq\n      variable:\n        name: y\n        scope: runtime\n";

#[test]
fn the_review_lists_ungranted_segments_once_and_changed_modules() {
    let dir = write_tree(&[
        (
            "opencollection.yml",
            &root(&script("tests", COLLECTION), None),
        ),
        (
            "a.yml",
            &scripted("A", "http://127.0.0.1:9", &script("tests", SHARED), VAR),
        ),
        (
            "b.yml",
            &scripted("B", "http://127.0.0.1:9", &script("tests", SHARED), ""),
        ),
        ("lib/sign.js", "module.exports = 's';"),
    ]);
    let c = Collection::open(dir.path()).unwrap();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    let texts = plan_script_texts(&c.plan(dir.path()).unwrap(), &ctx);
    assert!(
        texts
            .iter()
            .any(|(_, t)| matches!(t.kind, ScriptTextKind::Variable { .. }))
    );
    let state = tempfile::TempDir::new().unwrap();
    let mut store = ScriptTrust::empty(state.path().join("t.json"));
    let collection_hash = texts
        .iter()
        .find(|(_, t)| t.text.contains("setVar('c'"))
        .map(|(_, t)| t.hash.clone())
        .unwrap();
    store.grant(dir.path(), [collection_hash]);
    let mut record = ModuleRecord::new();
    record.set_file("lib/sign.js".into(), Some(script_hash("old")));
    store.record_modules(dir.path(), &record);

    let review = grant_review(&store, dir.path(), &texts);
    let listed: Vec<(String, String)> = review
        .scripts
        .iter()
        .map(|(item, t)| (item.as_str().to_owned(), t.text.clone()))
        .collect();
    assert_eq!(listed, [("a.yml".to_owned(), SHARED.to_owned())]);
    let modules: Vec<ModuleChangeKind> = review.modules.iter().map(|m| m.kind.clone()).collect();
    assert_eq!(
        modules,
        [ModuleChangeKind::File {
            path: "lib/sign.js".into(),
            now: Some(script_hash("module.exports = 's';")),
        }]
    );
    assert!(!review.is_empty());

    store.grant(dir.path(), texts.iter().map(|(_, t)| t.hash.clone()));
    let mut fresh = ModuleRecord::new();
    fresh.set_file(
        "lib/sign.js".into(),
        Some(script_hash("module.exports = 's';")),
    );
    store.record_modules(dir.path(), &fresh);
    assert!(grant_review(&store, dir.path(), &texts).is_empty());
}
