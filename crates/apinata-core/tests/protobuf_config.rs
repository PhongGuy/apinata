//! `config.protobuf` of `opencollection.yml` written with the reference's bytes, and a value
//! that does not change leaves the file alone.

use crate::common::{ROOT, write_tree};
use crate::config_parity::check_corpus;

use apinata_core::{Collection, ImportPath, ProtobufConfig};

const CORPUS: &str = "2026-12-08-protobuf-config-parity";

fn files(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| (*p).to_owned()).collect()
}

#[test]
fn protobuf_edits_match_the_reference() {
    check_corpus(CORPUS, "protobuf-", |id, c| {
        let (protos, imports): (&[&str], Vec<ImportPath>) = match id {
            "protobuf-add-file" => (&["protos/a.proto"], vec![]),
            "protobuf-add-import" => (&[], vec![ImportPath::new("vendor", true)]),
            "protobuf-add-both" => (
                &["protos/a.proto", "b/c.proto"],
                vec![
                    ImportPath::new("vendor", true),
                    ImportPath::new("old", false),
                ],
            ),
            "protobuf-edit-keeps-neighbours" => (
                &["protos/a.proto", "protos/new.proto"],
                vec![
                    ImportPath::new("vendor", true),
                    ImportPath::new("old", false),
                ],
            ),
            "protobuf-disable-import" => (
                &["protos/a.proto"],
                vec![
                    ImportPath::new("vendor", false),
                    ImportPath::new("old", false),
                ],
            ),
            "protobuf-enable-import" => (
                &["protos/a.proto"],
                vec![
                    ImportPath::new("vendor", true),
                    ImportPath::new("old", true),
                ],
            ),
            "protobuf-clear-files" => (
                &[],
                vec![
                    ImportPath::new("vendor", true),
                    ImportPath::new("old", false),
                ],
            ),
            "protobuf-clear-all" => (&[], vec![]),
            other => panic!("unexpected case {other}"),
        };
        let file = c.file_mut();
        file.set_protobuf(&ProtobufConfig::new(files(protos), imports));
        file.save().expect("saves");
    });
}

#[test]
fn setting_the_protobuf_just_read_writes_nothing() {
    // `disabled: false` and a missing `type` are spellings the reference would rewrite.
    let top = "config:\n  protobuf:\n    protoFiles:\n      - path: a.proto\n    importPaths:\n      - path: vendor\n        disabled: false\n";
    let dir = write_tree(&[("opencollection.yml", &format!("{ROOT}{top}"))]);
    let mut c = Collection::open(dir.path()).expect("opens");
    let same = c.file().protobuf();
    c.file_mut().set_protobuf(&same);
    assert!(!c.file().is_dirty());
}

#[test]
fn clearing_the_only_config_removes_config() {
    let top = "config:\n  protobuf:\n    protoFiles:\n      - type: file\n        path: a.proto\n";
    let dir = write_tree(&[("opencollection.yml", &format!("{ROOT}{top}"))]);
    let mut c = Collection::open(dir.path()).expect("opens");
    c.file_mut().set_protobuf(&ProtobufConfig::default());
    c.file_mut().save().expect("saves");
    let text = std::fs::read_to_string(dir.path().join("opencollection.yml")).expect("read");
    assert!(!text.contains("config"), "{text}");
    assert!(text.contains("name: t"), "{text}");
}
