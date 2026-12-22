//! The kept response keeps its contract report, with instance paths scrubbed.

use crate::contract_cache::{BROKEN, SPEC, json_response};
use crate::support::ip;

use apinata_app::last_response::{Limits, ResponseStore};
use apinata_core::contract::Contract;
use apinata_core::{Collection, Outcome, RequestResult};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\n";

/// A failed result whose answer `body` to `url` was checked against `SPEC`.
fn checked(url: &str, body: &str) -> RequestResult {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("opencollection.yml"), ROOT).unwrap();
    let c = Collection::open(dir.path()).expect("opens");
    let contract = Contract::parse(&c, SPEC.as_bytes()).expect("parses");
    let response = json_response(body).with_url("http://127.0.0.1:9/pets");
    let report = contract.check(
        &ip("a.yml"),
        url,
        "http://127.0.0.1:9/pets",
        apinata_core::contract::WrittenPathFit::Exact,
        "GET",
        &response,
    );
    let mut r = RequestResult::from_parts(
        ip("a.yml"),
        "a",
        Outcome::Failed,
        Some(response),
        Vec::new(),
    );
    r.contract = Some(report);
    r
}

fn store() -> (tempfile::TempDir, ResponseStore) {
    let data = tempfile::tempdir().unwrap();
    let store = ResponseStore::new(data.path().join("responses"));
    (data, store)
}

#[test]
fn a_checked_result_loads_back_with_its_report() {
    let (_data, store) = store();
    let root = Path::new("/c");
    let at = UNIX_EPOCH + Duration::from_millis(1_760_000_000_123);
    for (url, body) in [("{{base}}/pets", BROKEN), ("http://127.0.0.1:9/pets", "{}")] {
        let saved = checked(url, body);
        store.save(root, &ip("a.yml"), &saved, at).unwrap();
        let got = store.load(root, &ip("a.yml")).expect("kept");
        assert_eq!(got.result.contract, saved.contract, "{url}");
        assert_eq!(got.result.contract_failed(), saved.contract_failed());
    }
}

#[test]
fn an_unchecked_result_loads_back_unchecked() {
    let (_data, store) = store();
    let root = Path::new("/c");
    let mut saved = checked("{{base}}/pets", BROKEN);
    saved.contract = None;
    store.save(root, &ip("a.yml"), &saved, UNIX_EPOCH).unwrap();
    let got = store.load(root, &ip("a.yml")).expect("kept");
    assert!(got.result.contract.is_none());
}

#[test]
fn a_secret_body_key_is_scrubbed_from_the_kept_instance_path() {
    const SECRET: &str = "Zq9kWx7/Mv3Pp5";
    let (_data, store) = store();
    let root = Path::new("/c");
    let saved = checked("{{base}}/tagged", &format!(r#"{{"{SECRET}":"x"}}"#));
    let failure = &saved.contract.as_ref().unwrap().checks[2].failures[0];
    assert_eq!(failure.instance_path, "/Zq9kWx7~1Mv3Pp5");
    store
        .save_redacted(
            root,
            &ip("a.yml"),
            &saved,
            &[SECRET.to_owned()],
            UNIX_EPOCH,
            Limits::default(),
        )
        .unwrap();
    let got = store.load(root, &ip("a.yml")).expect("kept");
    let kept = &got.result.contract.as_ref().expect("kept").checks[2].failures[0];
    assert!(
        !kept.instance_path.contains("Zq9kWx7"),
        "{}",
        kept.instance_path
    );
    assert!(
        !kept.instance_path.contains("Mv3Pp5"),
        "{}",
        kept.instance_path
    );
    assert_eq!(kept.reason, "expected integer, found string");
}
