//! Reading or fetching a contract's description, within its scope and bounds.

use crate::contract_support::{ROOT, open, petstore};
use apinata_core::FileAccess;
use apinata_core::contract::{Contract, ContractError};
use apinata_core::import::{SourceFetch, SpecLocation};
use std::fs;
use tempfile::TempDir;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn spec_text() -> String {
    serde_json::to_string(&petstore()).expect("serializes")
}

#[tokio::test]
async fn a_file_inside_the_collection_loads_under_either_scope() {
    let (dir, c) = open(ROOT);
    fs::create_dir(dir.path().join("specs")).expect("dir");
    fs::write(dir.path().join("specs/p.json"), spec_text()).expect("spec");
    let at = SpecLocation::File(dir.path().join("specs/p.json"));
    for scope in [FileAccess::Collection, FileAccess::Anywhere] {
        Contract::load(&c, &at, &SourceFetch::default(), scope)
            .await
            .expect("loads");
    }
}

#[tokio::test]
async fn a_file_outside_the_collection_is_refused_only_when_the_scope_says_so() {
    let (dir, c) = open(ROOT);
    let elsewhere = TempDir::new().expect("tempdir");
    fs::write(elsewhere.path().join("p.json"), spec_text()).expect("spec");
    let at = SpecLocation::File(elsewhere.path().join("p.json"));
    let refused = Contract::load(&c, &at, &SourceFetch::default(), FileAccess::Collection).await;
    assert!(
        matches!(refused, Err(ContractError::Outside)),
        "{refused:?}"
    );
    Contract::load(&c, &at, &SourceFetch::default(), FileAccess::Anywhere)
        .await
        .expect("loads");
    let climbing = SpecLocation::File(dir.path().join("../p.json"));
    let refused = Contract::load(
        &c,
        &climbing,
        &SourceFetch::default(),
        FileAccess::Collection,
    )
    .await;
    assert!(
        matches!(refused, Err(ContractError::Outside)),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_missing_file_or_one_past_the_cap_is_an_error() {
    let (dir, c) = open(ROOT);
    let missing = SpecLocation::File(dir.path().join("nope.json"));
    let got = Contract::load(&c, &missing, &SourceFetch::default(), FileAccess::Anywhere).await;
    assert!(matches!(got, Err(ContractError::Read(_))), "{got:?}");
    fs::write(dir.path().join("p.json"), spec_text()).expect("spec");
    let mut small = SourceFetch::default();
    small.max_bytes = 16;
    let at = SpecLocation::File(dir.path().join("p.json"));
    let got = Contract::load(&c, &at, &small, FileAccess::Collection).await;
    assert_eq!(
        got.err(),
        Some(ContractError::TooLarge {
            limit: 16,
            unit: "bytes"
        })
    );
}

#[tokio::test]
async fn a_text_that_is_not_openapi_is_refused() {
    let (dir, c) = open(ROOT);
    fs::write(dir.path().join("p.json"), "{\"info\": {}}").expect("file");
    let at = SpecLocation::File(dir.path().join("p.json"));
    let got = Contract::load(&c, &at, &SourceFetch::default(), FileAccess::Collection).await;
    assert!(matches!(got, Err(ContractError::NotOpenApi(_))), "{got:?}");
}

#[tokio::test]
async fn a_link_is_fetched_and_a_failed_fetch_never_names_the_url() {
    let server = MockServer::start().await;
    Mock::given(path("/spec.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(spec_text()))
        .mount(&server)
        .await;
    Mock::given(path("/broken.json"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let (_dir, c) = open(ROOT);
    let ok = SpecLocation::Link(format!("{}/spec.json", server.uri()));
    Contract::load(&c, &ok, &SourceFetch::default(), FileAccess::Collection)
        .await
        .expect("loads");
    let broken = SpecLocation::Link(format!("{}/broken.json", server.uri()));
    let err = Contract::load(&c, &broken, &SourceFetch::default(), FileAccess::Collection)
        .await
        .expect_err("fails");
    assert!(matches!(err, ContractError::Fetch(_)), "{err:?}");
    let text = err.to_string();
    assert!(
        !text.contains(&server.uri()) && !text.contains("broken.json"),
        "{text}"
    );
}
