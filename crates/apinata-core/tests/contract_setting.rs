//! The per-collection contract switch and source, and where a description is found.

use crate::contract_support::{ROOT, open};
use apinata_core::contract::{Contract, ContractSetting};
use apinata_core::import::{SpecLocation, recorded_spec};
use std::fs;

fn with_contract(block: &str) -> String {
    format!("{ROOT}extensions:\n  apinata:\n    contract:\n{block}")
}

#[test]
fn the_setting_reads_as_off_unless_enabled_is_true() {
    let cases = [
        (ROOT.to_owned(), ContractSetting::new(false, None)),
        (
            with_contract("      enabled: true\n"),
            ContractSetting::new(true, None),
        ),
        (
            with_contract("      enabled: \"true\"\n      source: specs/p.yaml\n"),
            ContractSetting::new(false, Some("specs/p.yaml".into())),
        ),
        (
            with_contract("      source: \"\"\n"),
            ContractSetting::new(false, None),
        ),
    ];
    for (text, want) in cases {
        let (_dir, c) = open(&text);
        assert_eq!(c.file().contract(), want, "{text}");
    }
}

#[test]
fn the_block_is_written_in_order_and_removed_when_off_with_no_source() {
    let (dir, mut c) = open(ROOT);
    let saved = |c: &mut apinata_core::Collection| {
        c.file_mut().save().expect("saves");
        fs::read_to_string(dir.path().join("opencollection.yml")).expect("read")
    };
    c.file_mut().set_contract(&ContractSetting::new(
        true,
        Some("specs/petstore.yaml".into()),
    ));
    let text = saved(&mut c);
    // ASSUMED: the writer emits this block with two-space indents and plain scalars, as it does
    // for `hostOverrides`; if not, match the writer's real form and say so in the commit.
    assert!(
        text.contains("extensions:\n  apinata:\n    contract:\n      enabled: true\n      source: specs/petstore.yaml\n"),
        "{text}"
    );
    c.file_mut().set_contract(&ContractSetting::new(
        false,
        Some("specs/petstore.yaml".into()),
    ));
    let text = saved(&mut c);
    assert!(
        text.contains("    contract:\n      enabled: false\n      source: specs/petstore.yaml\n"),
        "{text}"
    );
    c.file_mut()
        .set_contract(&ContractSetting::new(false, None));
    let text = saved(&mut c);
    assert!(
        !text.contains("contract") && !text.contains("extensions"),
        "{text}"
    );
}

#[test]
fn a_contract_source_never_becomes_the_import_record() {
    let (_dir, mut c) = open(ROOT);
    c.file_mut()
        .set_contract(&ContractSetting::new(true, Some("specs/p.yaml".into())));
    assert_eq!(recorded_spec(&c), None);
}

#[test]
fn the_source_is_the_setting_else_the_import_record() {
    let (dir, c) = open(&with_contract(
        "      enabled: true\n      source: specs/p.yaml\n",
    ));
    assert_eq!(
        Contract::source(&c),
        Some(SpecLocation::File(dir.path().join("specs/p.yaml")))
    );
    let (_d, c) = open(&with_contract("      source: http://127.0.0.1:9/p.json\n"));
    assert_eq!(
        Contract::source(&c),
        Some(SpecLocation::Link("http://127.0.0.1:9/p.json".into()))
    );
    let recorded =
        format!("{ROOT}extensions:\n  apinata:\n    openapi:\n      source: spec.json\n");
    let (dir, c) = open(&recorded);
    assert_eq!(
        Contract::source(&c),
        Some(SpecLocation::File(dir.path().join("spec.json")))
    );
    let (_d, c) = open(ROOT);
    assert_eq!(Contract::source(&c), None);
}

#[test]
fn the_setting_that_leaves_the_file_unchanged_is_the_saved_one_alone() {
    let spaced = with_contract("      enabled: true\n      source: \"specs/p.yaml \"\n");
    let on = |source: &str| ContractSetting::new(true, Some(source.into()));
    for (text, saved) in [
        (ROOT.to_owned(), ContractSetting::new(false, None)),
        (spaced, on("specs/p.yaml ")),
    ] {
        let (_dir, mut c) = open(&text);
        let clean = |c: &apinata_core::Collection| c.file().contract_when_unchanged();
        assert_eq!(clean(&c), Some(saved.clone()), "unedited: {text}");
        c.file_mut().set_contract(&on("other.yaml"));
        assert_eq!(clean(&c), Some(saved.clone()), "over another: {text}");
        // It says what writing it back does.
        c.file_mut().set_contract(&saved);
        assert!(!c.file().is_dirty(), "{text}");
        c.file_mut().set_docs("changed");
        assert_eq!(clean(&c), None, "another setting is changed: {text}");
    }
}

#[test]
fn a_saved_block_the_writer_would_spell_otherwise_is_no_way_back() {
    let (_dir, mut c) = open(&with_contract("      source: specs/p.yaml\n"));
    c.file_mut()
        .set_contract(&ContractSetting::new(true, Some("other.yaml".into())));
    // Written back, the block gains the `enabled` line the file never had.
    assert_eq!(c.file().contract_when_unchanged(), None);
}
