//! The WebSocket parity corpus `2026-12-03-websocket-parity`, and the helpers the WebSocket
//! tests read it with.

use std::fs;
use std::path::{Path, PathBuf};

pub fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/reference/2026-12-03-websocket-parity")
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

/// `text` written as `r.yml` in a fresh directory: the directory guard and the file's path.
pub fn staged(text: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let path = dir.path().join("r.yml");
    fs::write(&path, text).expect("copy");
    (dir, path)
}

#[test]
fn every_case_has_expected_bytes_and_a_normalised_fixture() {
    let cases = cases();
    assert_eq!(cases.len(), 33);
    let created: Vec<&str> = cases
        .iter()
        .filter(|c| c.fixture.is_none())
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(created, ["ws-new"]);
    for case in &cases {
        assert!(!expected(&case.id).is_empty(), "{}", case.id);
        if let Some(rel) = &case.fixture {
            assert!(!normalized(rel).is_empty(), "{rel}");
            assert!(!source(rel).is_empty(), "{rel}");
        }
    }
    // The reference parse injects zeroed settings, so a reference-saved file always has them.
    for rel in ["synthetic/ws-no-settings.yml", "synthetic/ws-list.yml"] {
        assert!(
            normalized(rel).ends_with("settings:\n  timeout: 0\n  keepAliveInterval: 0\n"),
            "{rel}"
        );
    }
    assert!(!source("synthetic/ws-no-settings.yml").contains("settings:"));
    assert!(!normalized("synthetic/ws-empty-flat.yml").contains("message:"));
    assert!(normalized("synthetic/ws-list.yml").contains("    - title: message 2\n"));
}
