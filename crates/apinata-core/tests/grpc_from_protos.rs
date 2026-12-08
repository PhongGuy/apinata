//! A schema compiled from proto files with no call target, and a source built from a given
//! `config.protobuf` rather than the collection file's.

use crate::common::{ROOT, bounded, request, write_tree};
use apinata_core::{
    Collection, ContextOptions, FileAccess, GrpcMethodType, GrpcSchema, GrpcSchemaError,
    ImportPath, ProtobufConfig, SchemaSource, VarContext,
};

const SVC: &str = "syntax = \"proto3\";\npackage demo;\nimport \"common/types.proto\";\nservice Demo {\n  rpc Get(common.Req) returns (common.Res);\n}\n";
const TYPES: &str = "syntax = \"proto3\";\npackage common;\nmessage Req { string id = 1; }\nmessage Res { string id = 1; }\n";
const VENDOR: &str = "config:\n  protobuf:\n    importPaths:\n      - path: vendor\n";

/// `g.yml` with an empty URL naming `proto` (blank: none), the collection root with `top`.
fn collection(top: &str, proto: &str) -> tempfile::TempDir {
    let line = if proto.is_empty() {
        String::new()
    } else {
        format!("  protoFilePath: {proto}\n")
    };
    let root = format!("{ROOT}{top}");
    let item = format!(
        "info:\n  name: g\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: \"\"\n  method: /demo.Demo/Get\n{line}"
    );
    write_tree(&[
        ("opencollection.yml", root.as_str()),
        ("g.yml", item.as_str()),
        ("protos/svc.proto", SVC),
        ("vendor/common/types.proto", TYPES),
    ])
}

fn source(
    dir: &tempfile::TempDir,
    config: &ProtobufConfig,
) -> Result<SchemaSource, GrpcSchemaError> {
    let c = Collection::open(dir.path()).expect("opens");
    let options = ContextOptions::new().file_access(FileAccess::Collection);
    let vars = VarContext::new(&c, options).expect("context");
    SchemaSource::for_item_with(request(&c, "g.yml"), config, &vars)
}

#[tokio::test]
async fn a_proto_source_compiles_without_a_target() {
    let dir = collection("", "protos/svc.proto");
    let config = ProtobufConfig::new(Vec::new(), vec![ImportPath::new("vendor", true)]);
    let source = source(&dir, &config).expect("a source");
    let schema = bounded(GrpcSchema::from_protos(&source))
        .await
        .expect("a proto source")
        .expect("compiles");
    assert_eq!(
        schema.method_type("/demo.Demo/Get"),
        Some(GrpcMethodType::Unary)
    );
}

#[tokio::test]
async fn an_item_without_a_proto_file_has_no_proto_schema() {
    let dir = collection("", "");
    let source = source(&dir, &ProtobufConfig::default()).expect("a source");
    assert!(source.is_reflection());
    assert!(bounded(GrpcSchema::from_protos(&source)).await.is_none());
}

#[tokio::test]
async fn the_given_config_wins_over_the_collection_file() {
    // The file enables `vendor`; the config handed in disables it, so the import is missing.
    let dir = collection(VENDOR, "protos/svc.proto");
    let config = ProtobufConfig::new(Vec::new(), vec![ImportPath::new("vendor", false)]);
    let source = source(&dir, &config).expect("a source");
    let e = bounded(GrpcSchema::from_protos(&source))
        .await
        .expect("a proto source")
        .expect_err("the import is not searched");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoFile {
            file: "protos/svc.proto".into(),
            line: Some(3),
            reason: "an import was not found".into()
        }
    );
}

#[test]
fn an_escaping_import_path_names_its_key() {
    let dir = collection("", "protos/svc.proto");
    let config = ProtobufConfig::new(Vec::new(), vec![ImportPath::new("../out", true)]);
    assert_eq!(
        source(&dir, &config).expect_err("outside"),
        GrpcSchemaError::Outside {
            key: "config.protobuf.importPaths[0].path".into()
        }
    );
}

#[test]
fn the_constructors_equal_what_the_file_reads() {
    let top = "config:\n  protobuf:\n    protoFiles:\n      - type: file\n        path: a.proto\n    importPaths:\n      - path: v\n        disabled: true\n";
    let dir = collection(top, "");
    let c = Collection::open(dir.path()).expect("opens");
    assert_eq!(
        c.file().protobuf(),
        ProtobufConfig::new(vec!["a.proto".into()], vec![ImportPath::new("v", false)])
    );
}
