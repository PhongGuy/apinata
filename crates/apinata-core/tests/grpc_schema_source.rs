//! The collection's `config.protobuf` and the schema source an item picks.

use crate::common::{ROOT, request, write_tree};
use apinata_core::{
    Collection, CollectionProxy, ContextOptions, FileAccess, GrpcSchemaError, ImportPath,
    SchemaSource, VarContext,
};

const CONFIG: &str = "config:\n  protobuf:\n    protoFiles:\n      - type: file\n        path: protos/a.proto\n      - type: file\n    importPaths:\n      - path: vendor\n      - path: old\n        disabled: true\n";

fn item(proto: &str) -> String {
    let path = if proto.is_empty() {
        String::new()
    } else {
        format!("  protoFilePath: {proto}\n")
    };
    format!(
        "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: grpc://127.0.0.1:1\n  method: /echo.Echo/Unary\n{path}"
    )
}

fn source(top: &str, proto: &str, access: FileAccess) -> Result<SchemaSource, GrpcSchemaError> {
    let root = format!("{ROOT}{top}");
    let dir = write_tree(&[("opencollection.yml", &root), ("g.yml", &item(proto))]);
    let c = Collection::open(dir.path()).expect("opens");
    let vars = VarContext::new(&c, ContextOptions::new().file_access(access)).expect("context");
    SchemaSource::for_item(request(&c, "g.yml"), &c, &vars)
}

#[test]
fn the_protobuf_block_reads_as_the_reference_does() {
    let root = format!("{ROOT}{CONFIG}");
    let dir = write_tree(&[("opencollection.yml", &root)]);
    let c = Collection::open(dir.path()).expect("opens");
    let config = c.file().protobuf();
    assert_eq!(config.proto_files, ["protos/a.proto", ""]);
    let paths: Vec<(&str, bool)> = config
        .import_paths
        .iter()
        .map(|p: &ImportPath| (p.path.as_str(), p.enabled))
        .collect();
    assert_eq!(paths, [("vendor", true), ("old", false)]);
}

#[test]
fn saving_another_setting_keeps_the_protobuf_block_in_place() {
    let root = format!("{ROOT}{CONFIG}");
    let dir = write_tree(&[("opencollection.yml", &root)]);
    let mut c = Collection::open(dir.path()).expect("opens");
    c.file_mut().set_proxy(&CollectionProxy::Off);
    c.file_mut().save().expect("saves");
    let text = std::fs::read_to_string(dir.path().join("opencollection.yml")).expect("read");
    let block = &CONFIG["config:\n".len()..];
    let at = text
        .find(block)
        .unwrap_or_else(|| panic!("protobuf kept:\n{text}"));
    assert!(at < text.find("  proxy:").expect("proxy"), "{text}");
}

#[test]
fn an_item_without_a_proto_file_reflects() {
    assert!(
        source(CONFIG, "", FileAccess::Collection)
            .expect("source")
            .is_reflection()
    );
}

#[test]
fn an_item_with_a_proto_file_uses_it() {
    assert!(
        !source(CONFIG, "protos/a.proto", FileAccess::Collection)
            .expect("source")
            .is_reflection()
    );
}

#[test]
fn a_proto_path_leaving_the_collection_names_its_key() {
    for given in ["../x.proto", "/etc/x.proto", "protos/../../x.proto"] {
        let e = source("", given, FileAccess::Collection).expect_err(given);
        assert_eq!(
            e,
            GrpcSchemaError::Outside {
                key: "grpc.protoFilePath".into()
            },
            "{given}"
        );
        assert_eq!(
            e.to_string(),
            "`grpc.protoFilePath` names a file outside the collection"
        );
    }
    assert!(
        source("", "../x.proto", FileAccess::Anywhere).is_ok(),
        "anywhere admits it"
    );
}

#[test]
fn an_import_path_leaving_the_collection_names_its_key_unless_disabled() {
    let top = "config:\n  protobuf:\n    importPaths:\n      - path: ok\n      - path: ../up\n";
    let e = source(top, "a.proto", FileAccess::Collection).expect_err("escape");
    assert_eq!(
        e,
        GrpcSchemaError::Outside {
            key: "config.protobuf.importPaths[1].path".into()
        }
    );
    let off =
        "config:\n  protobuf:\n    importPaths:\n      - path: ../up\n        disabled: true\n";
    assert!(source(off, "a.proto", FileAccess::Collection).is_ok());
}

#[test]
fn an_import_path_key_counts_disabled_and_empty_entries() {
    let top = "config:\n  protobuf:\n    importPaths:\n      - path: x\n        disabled: true\n      - path: ''\n      - path: ../up\n";
    let e = source(top, "a.proto", FileAccess::Collection).expect_err("escape");
    assert_eq!(
        e,
        GrpcSchemaError::Outside {
            key: "config.protobuf.importPaths[2].path".into()
        }
    );
}
