//! Parsing a description as a contract: what loads and what is refused.

use crate::contract_support::{ROOT, open};
use apinata_core::contract::{Contract, ContractError};

const PETS_JSON: &str = r#"{"openapi": "3.0.3", "info": {"title": "p", "version": "1"}, "paths": {"/pets": {"get": {"responses": {"200": {"description": "ok"}}}}}}"#;
const PETS_YAML: &str = "openapi: 3.1.0\ninfo:\n  title: p\n  version: '1'\npaths:\n  /pets:\n    get:\n      responses:\n        '200':\n          description: ok\n";

fn parse(text: &str) -> Result<Contract, ContractError> {
    let (_dir, c) = open(ROOT);
    Contract::parse(&c, text.as_bytes())
}

#[test]
fn json_and_yaml_descriptions_parse() {
    for text in [PETS_JSON, PETS_YAML] {
        let contract = parse(text).expect("parses");
        assert!(!contract.is_swagger2(), "{text}");
    }
}

#[test]
fn a_swagger_2_description_parses_and_says_so() {
    let text = r#"{"swagger": "2.0", "info": {"title": "p", "version": "1"}, "paths": {}}"#;
    assert!(parse(text).expect("parses").is_swagger2());
}

#[test]
fn each_unusable_input_has_its_error() {
    assert!(matches!(
        parse("{\"openapi\": "),
        Err(ContractError::Parse(_))
    ));
    assert!(matches!(
        parse("{\"info\": {}}"),
        Err(ContractError::NotOpenApi(_))
    ));
    assert!(matches!(
        parse("openapi: 4.0.0\n"),
        Err(ContractError::NotOpenApi(_))
    ));
    assert!(matches!(parse("[1, 2]"), Err(ContractError::NotOpenApi(_))));
}

#[test]
fn a_description_past_the_loader_cap_is_too_large() {
    let big = format!("openapi: 3.0.3\nx-pad: '{}'\n", "a".repeat(17 << 20));
    assert!(matches!(
        parse(&big),
        Err(ContractError::TooLarge { unit: "bytes", .. })
    ));
}

#[test]
fn a_contract_is_shared_cheaply_across_threads() {
    fn shareable<T: Clone + Send + Sync + 'static>() {}
    shareable::<Contract>();
}
