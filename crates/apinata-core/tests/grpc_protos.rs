//! Schemas compiled from the collection's .proto files: imports through import paths and the
//! well-known types, and every way a file can be refused.

use crate::common::{ROOT, bounded, executor, request, write_tree};
use apinata_core::{
    Collection, ContextOptions, FileAccess, GrpcMethodType, GrpcSchema, GrpcSchemaError,
    SchemaSource, VarContext, prepare_grpc,
};
use std::path::Path;

const SVC: &str = "syntax = \"proto3\";\npackage demo;\nimport \"common/types.proto\";\nimport \"google/protobuf/empty.proto\";\nservice Demo {\n  rpc Get(common.Req) returns (common.Res);\n  rpc Watch(common.Req) returns (stream common.Res);\n  rpc Ping(google.protobuf.Empty) returns (google.protobuf.Empty);\n}\n";
const TYPES: &str = "syntax = \"proto3\";\npackage common;\nmessage Req { string id = 1; }\nmessage Res { string id = 1; }\n";
const VENDOR: &str = "config:\n  protobuf:\n    importPaths:\n      - path: vendor\n";

/// A collection with `opencollection.yml` = ROOT + `top`, `g.yml` naming `proto`, and `files`.
fn collection(top: &str, proto: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = format!("{ROOT}{top}");
    let item = format!(
        "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: grpc://127.0.0.1:1\n  method: /demo.Demo/Get\n  protoFilePath: {proto}\n"
    );
    let mut all = vec![
        ("opencollection.yml", root.as_str()),
        ("g.yml", item.as_str()),
    ];
    all.extend_from_slice(files);
    write_tree(&all)
}

async fn compile_at(dir: &Path) -> Result<GrpcSchema, GrpcSchemaError> {
    let c = Collection::open(dir).expect("opens");
    let vars = VarContext::new(
        &c,
        ContextOptions::new().file_access(FileAccess::Collection),
    )
    .expect("context");
    let file = request(&c, "g.yml");
    let source = SchemaSource::for_item(file, &c, &vars)?;
    let target = prepare_grpc(file, &vars).expect("target");
    bounded(executor().grpc_schema(&target, source)).await
}

async fn compile(
    top: &str,
    proto: &str,
    files: &[(&str, &str)],
) -> Result<GrpcSchema, GrpcSchemaError> {
    let dir = collection(top, proto, files);
    compile_at(dir.path()).await
}

#[tokio::test]
async fn a_proto_file_compiles_with_its_imports() {
    let files = [
        ("protos/svc.proto", SVC),
        ("vendor/common/types.proto", TYPES),
    ];
    let schema = compile(VENDOR, "protos/svc.proto", &files)
        .await
        .expect("schema");
    let names: Vec<String> = schema.services().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["demo.Demo"]);
    assert_eq!(
        schema.method_type("/demo.Demo/Watch"),
        Some(GrpcMethodType::ServerStreaming)
    );
}

#[tokio::test]
async fn a_disabled_import_path_is_not_searched_and_the_line_is_named() {
    let off =
        "config:\n  protobuf:\n    importPaths:\n      - path: vendor\n        disabled: true\n";
    let files = [
        ("protos/svc.proto", SVC),
        ("vendor/common/types.proto", TYPES),
    ];
    let e = compile(off, "protos/svc.proto", &files)
        .await
        .expect_err("missing import");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoFile {
            file: "protos/svc.proto".into(),
            line: Some(3),
            reason: "an import was not found".into()
        }
    );
    assert_eq!(
        e.to_string(),
        "`protos/svc.proto` line 3: an import was not found"
    );
}

#[tokio::test]
async fn a_syntax_error_names_the_line_and_never_quotes_the_file() {
    let bad = "syntax = \"proto3\";\nmessage M {\n  sekrit_value_123 x = ;\n}\n";
    let e = compile("", "bad.proto", &[("bad.proto", bad)])
        .await
        .expect_err("parse");
    assert!(
        matches!(&e, GrpcSchemaError::ProtoFile { file, line: Some(3), .. } if file == "bad.proto"),
        "{e:?}"
    );
    assert!(!e.to_string().contains("sekrit"), "{e}");
}

#[tokio::test]
async fn an_unresolved_type_never_quotes_its_name() {
    let bad = "syntax = \"proto3\";\nmessage M {\n  SekritType x = 1;\n}\n";
    let e = compile("", "bad.proto", &[("bad.proto", bad)])
        .await
        .expect_err("check");
    assert!(
        matches!(&e, GrpcSchemaError::ProtoFile { file, .. } if file == "bad.proto"),
        "{e:?}"
    );
    assert!(!e.to_string().contains("Sekrit"), "{e}");
}

#[tokio::test]
async fn a_missing_proto_file_is_named() {
    let e = compile("", "protos/none.proto", &[])
        .await
        .expect_err("missing");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoMissing {
            file: "protos/none.proto".into()
        }
    );
}

#[tokio::test]
async fn an_import_climbing_out_is_refused() {
    let svc = "syntax = \"proto3\";\nimport \"../../../outside.proto\";\n";
    let e = compile(VENDOR, "a.proto", &[("a.proto", svc)])
        .await
        .expect_err("escape");
    assert!(
        matches!(
            e,
            GrpcSchemaError::Outside { .. } | GrpcSchemaError::ProtoFile { .. }
        ),
        "{e:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_proto_file_leaving_the_root_names_the_item_key() {
    let outside = tempfile::TempDir::new().expect("tempdir");
    std::fs::write(
        outside.path().join("secret.proto"),
        "syntax = \"proto3\";\n",
    )
    .expect("write");
    let dir = collection("", "protos/link.proto", &[("protos/keep", "")]);
    std::os::unix::fs::symlink(
        outside.path().join("secret.proto"),
        dir.path().join("protos/link.proto"),
    )
    .expect("link");
    let e = compile_at(dir.path()).await.expect_err("escape");
    assert_eq!(
        e,
        GrpcSchemaError::Outside {
            key: "grpc.protoFilePath".into()
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_import_dir_leaving_the_root_names_the_import_path_key() {
    let outside = tempfile::TempDir::new().expect("tempdir");
    std::fs::create_dir_all(outside.path().join("common")).expect("mkdir");
    std::fs::write(outside.path().join("common/types.proto"), TYPES).expect("write");
    let dir = collection(
        VENDOR,
        "protos/svc.proto",
        &[("protos/svc.proto", SVC), ("vendor/keep", "")],
    );
    std::os::unix::fs::symlink(
        outside.path().join("common"),
        dir.path().join("vendor/common"),
    )
    .expect("link");
    let e = compile_at(dir.path()).await.expect_err("escape");
    assert_eq!(
        e,
        GrpcSchemaError::Outside {
            key: "config.protobuf.importPaths[0].path".into()
        }
    );
}

#[tokio::test]
async fn a_file_over_4_mib_is_refused() {
    let big = format!("syntax = \"proto3\";\n//{}\n", "x".repeat(4 << 20));
    let e = compile("", "big.proto", &[("big.proto", &big)])
        .await
        .expect_err("big");
    assert_eq!(
        e,
        GrpcSchemaError::FileTooLarge {
            file: "big.proto".into(),
            max: 4 << 20
        }
    );
}

#[tokio::test]
async fn more_than_16_mib_across_files_is_refused() {
    let filler = format!("syntax = \"proto3\";\n//{}\n", "x".repeat(3 << 20));
    let names: Vec<String> = (0..6).map(|i| format!("f{i}.proto")).collect();
    let imports: String = names.iter().map(|n| format!("import \"{n}\";\n")).collect();
    let main = format!("syntax = \"proto3\";\n{imports}");
    let mut files: Vec<(&str, &str)> = names
        .iter()
        .map(|n| (n.as_str(), filler.as_str()))
        .collect();
    files.push(("main.proto", &main));
    let e = compile("", "main.proto", &files).await.expect_err("total");
    assert_eq!(e, GrpcSchemaError::TooLarge { max: 16 << 20 });
}

#[tokio::test]
async fn an_editions_file_is_named() {
    let ed = "// a comment first\nedition = \"2023\";\npackage e;\n";
    let e = compile("", "e.proto", &[("e.proto", ed)])
        .await
        .expect_err("editions");
    assert_eq!(
        e,
        GrpcSchemaError::Editions {
            file: "e.proto".into()
        }
    );
}
