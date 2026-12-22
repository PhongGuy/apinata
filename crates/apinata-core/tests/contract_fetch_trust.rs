//! The per-host answer to "fetch this collection's OpenAPI description?", kept in the script
//! trust file.

use apinata_core::{ScriptDecision, ScriptTrust};
use std::fs;
use tempfile::TempDir;

#[test]
fn answers_round_trip_per_collection_and_host() {
    let state = TempDir::new().unwrap();
    let (one, two) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(&file);
    assert_eq!(trust.contract_fetch(one.path(), "specs.example.com"), None);
    trust.set_contract_fetch(one.path(), "Specs.Example.com", Some(true));
    trust.set_contract_fetch(one.path(), "other.example.com", Some(false));
    trust.save().unwrap();
    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(
        back.contract_fetch(one.path(), "specs.example.com"),
        Some(true)
    );
    assert_eq!(
        back.contract_fetch(one.path(), "SPECS.example.com"),
        Some(true)
    );
    assert_eq!(
        back.contract_fetch(one.path(), "other.example.com"),
        Some(false)
    );
    assert_eq!(back.contract_fetch(one.path(), "third.example.com"), None);
    assert_eq!(back.contract_fetch(two.path(), "specs.example.com"), None);
    // The answer is its own permission: it decides nothing about scripts.
    assert_eq!(back.decision(one.path()), None);
}

#[test]
fn forgetting_an_answer_removes_it_and_leaves_the_rest() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    ScriptTrust::update(&file, |t| {
        t.set_decision(coll.path(), Some(ScriptDecision::Allowed));
        t.set_contract_fetch(coll.path(), "specs.example.com", Some(false));
    })
    .unwrap();
    ScriptTrust::update(&file, |t| {
        t.set_contract_fetch(coll.path(), "specs.example.com", None)
    })
    .unwrap();
    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.contract_fetch(coll.path(), "specs.example.com"), None);
    assert_eq!(back.decision(coll.path()), Some(ScriptDecision::Allowed));
    assert!(
        !fs::read_to_string(&file)
            .unwrap()
            .contains("contract_hosts")
    );
}

#[test]
fn a_hand_edited_answer_that_is_no_boolean_reads_as_unanswered() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    ScriptTrust::update(&file, |t| {
        t.set_contract_fetch(coll.path(), "specs.example.com", Some(true))
    })
    .unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"contract_hosts\""), "{text}");
    fs::write(&file, text.replace("true", "\"yes\"")).unwrap();
    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.contract_fetch(coll.path(), "specs.example.com"), None);
}
