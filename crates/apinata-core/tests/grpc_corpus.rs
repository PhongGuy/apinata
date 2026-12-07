//! The gRPC parity corpus `2026-12-07-grpc-parity`, and the helpers the gRPC tests read it with.

use std::fs;
use std::path::{Path, PathBuf};

pub fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reference/2026-12-07-grpc-parity")
}

#[derive(serde::Deserialize)]
pub struct Case {
    pub id: String,
    pub fixture: Option<String>,
}

pub fn cases() -> Vec<Case> {
    serde_json::from_str(&fs::read_to_string(corpus().join("cases.json")).expect("cases"))
        .expect("valid cases.json")
}

pub fn expected(id: &str) -> String {
    fs::read_to_string(corpus().join("expected").join(format!("{id}.yml"))).expect(id)
}

pub fn normalized(rel: &str) -> String {
    fs::read_to_string(corpus().join("normalized").join(rel)).expect(rel)
}

pub fn source(rel: &str) -> String {
    fs::read_to_string(corpus().join("sources").join(rel)).expect(rel)
}

#[test]
fn every_case_has_expected_bytes_and_a_normalised_fixture() {
    let cases = cases();
    assert_eq!(cases.len(), 21);
    let created: Vec<&str> = cases
        .iter()
        .filter(|c| c.fixture.is_none())
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(created, ["grpc-new"]);
    for case in &cases {
        assert!(!expected(&case.id).is_empty(), "{}", case.id);
        if let Some(rel) = &case.fixture {
            assert!(!normalized(rel).is_empty(), "{rel}");
            assert!(!source(rel).is_empty(), "{rel}");
        }
    }
    // The reference writes a plain-string message back as a one-entry list, and always writes
    // `url` and `method`.
    assert!(source("synthetic/grpc-plain-message.yml").contains("  message: '{\"a\": 1}'\n"));
    assert!(normalized("synthetic/grpc-plain-message.yml").contains("    - title: message 1\n"));
    assert!(normalized("synthetic/grpc-bare.yml").contains("grpc:\n  url: \"\"\n  method: \"\"\n"));
}
