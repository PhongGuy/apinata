//! Loading a description from a context copied out of the collection, off its thread.

use crate::contract_support::{ROOT, open, petstore};
use apinata_core::contract::{Contract, ContractContext, ContractError, WrittenPathFit};
use apinata_core::{FileAccess, ItemPath, Response};
use std::fs;
use tempfile::TempDir;

// The address the request went out to; the written URL already names the operation.
const SENT: &str = "http://127.0.0.1:1/pets";

fn spec_text() -> String {
    serde_json::to_string(&petstore()).expect("serializes")
}

fn answer() -> Response {
    Response::new(404).with_text_body("")
}

#[test]
fn parse_in_gives_what_parse_gives() {
    let (_dir, c) = open(ROOT);
    let text = spec_text();
    let context = ContractContext::of(&c);
    assert_eq!(context, ContractContext::of(&c));
    let path = ItemPath::new("pets.yml").expect("item path");
    let direct = Contract::parse(&c, text.as_bytes()).expect("parses");
    let detached = Contract::parse_in(&context, text.as_bytes()).expect("parses");
    assert_eq!(
        detached.check(
            &path,
            "{{base}}/pets",
            SENT,
            WrittenPathFit::Exact,
            "GET",
            &answer()
        ),
        direct.check(
            &path,
            "{{base}}/pets",
            SENT,
            WrittenPathFit::Exact,
            "GET",
            &answer()
        )
    );
}

#[test]
fn read_in_reads_and_parses_on_another_thread() {
    let (dir, c) = open(ROOT);
    fs::write(dir.path().join("p.json"), spec_text()).expect("spec");
    let context = ContractContext::of(&c);
    let path = dir.path().join("p.json");
    let loaded =
        std::thread::spawn(move || Contract::read_in(&context, &path, FileAccess::Anywhere))
            .join()
            .expect("the thread ran");
    let item = ItemPath::new("pets.yml").expect("item path");
    let report = loaded.expect("loads").check(
        &item,
        "{{base}}/pets",
        SENT,
        WrittenPathFit::Exact,
        "GET",
        &answer(),
    );
    assert_eq!(report.operation.as_deref(), Some("GET /pets"));
}

#[test]
fn read_in_fails_as_load_does() {
    let (dir, c) = open(ROOT);
    let context = ContractContext::of(&c);
    let missing = Contract::read_in(
        &context,
        &dir.path().join("nope.json"),
        FileAccess::Anywhere,
    );
    assert_eq!(
        missing.expect_err("missing").to_string(),
        "the OpenAPI description could not be read: there is no file at that path"
    );
    let elsewhere = TempDir::new().expect("tempdir");
    fs::write(elsewhere.path().join("p.json"), spec_text()).expect("spec");
    let outside = elsewhere.path().join("p.json");
    let refused = Contract::read_in(&context, &outside, FileAccess::Collection);
    assert!(
        matches!(refused, Err(ContractError::Outside)),
        "{refused:?}"
    );
    Contract::read_in(&context, &outside, FileAccess::Anywhere).expect("loads");
    fs::write(dir.path().join("bad.json"), "{").expect("spec");
    let bad = Contract::read_in(&context, &dir.path().join("bad.json"), FileAccess::Anywhere);
    assert!(matches!(bad, Err(ContractError::Parse(_))), "{bad:?}");
}
