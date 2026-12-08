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
    compile_with(dir, FileAccess::Collection).await
}

async fn compile_with(dir: &Path, access: FileAccess) -> Result<GrpcSchema, GrpcSchemaError> {
    let c = Collection::open(dir).expect("opens");
    let vars = VarContext::new(&c, ContextOptions::new().file_access(access)).expect("context");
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

/// A proto2 file whose file option `ropt` holds `depth` nested `r { }` blocks around `inner`.
fn nested_option(depth: usize, inner: &str) -> String {
    format!(
        "syntax = \"proto2\";\nimport \"google/protobuf/descriptor.proto\";\nmessage R {{ optional R r = 1; optional string s = 2; }}\nextend google.protobuf.FileOptions {{ optional R ropt = 50000; }}\noption (ropt) = {{ {}{inner}{} }};\n",
        "r { ".repeat(depth),
        " }".repeat(depth)
    )
}

#[tokio::test]
async fn a_long_import_chain_is_too_deep_before_it_is_compiled() {
    let texts: Vec<(String, String)> = (0..1000)
        .map(|i| {
            let import = if i < 999 {
                format!("import \"a{}.proto\";\n", i + 1)
            } else {
                String::new()
            };
            (
                format!("a{i}.proto"),
                format!("syntax = \"proto3\";\n{import}"),
            )
        })
        .collect();
    let files: Vec<(&str, &str)> = texts
        .iter()
        .map(|(n, t)| (n.as_str(), t.as_str()))
        .collect();
    let e = compile("", "a0.proto", &files).await.expect_err("deep");
    assert_eq!(e, GrpcSchemaError::TooDeep { max: 64 });
}

#[tokio::test]
async fn more_than_1000_files_are_refused() {
    let names: Vec<String> = (0..1000).map(|i| format!("l{i}.proto")).collect();
    let imports: String = names.iter().map(|n| format!("import \"{n}\";\n")).collect();
    let main = format!("syntax = \"proto3\";\n{imports}");
    let mut files: Vec<(&str, &str)> = names
        .iter()
        .map(|n| (n.as_str(), "syntax = \"proto3\";\n"))
        .collect();
    files.push(("main.proto", &main));
    let e = compile("", "main.proto", &files).await.expect_err("many");
    assert_eq!(e, GrpcSchemaError::TooManyFiles { max: 1000 });
}

#[tokio::test]
async fn a_deeply_nested_option_value_is_refused() {
    let deep = nested_option(2000, "");
    let e = compile("", "o.proto", &[("o.proto", &deep)])
        .await
        .expect_err("nested");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoFile {
            file: "o.proto".into(),
            line: Some(5),
            reason: "an option value is nested too deeply".into()
        }
    );
}

#[tokio::test]
async fn an_option_value_32_deep_compiles_and_33_is_refused() {
    let ok = nested_option(32, "");
    compile("", "o.proto", &[("o.proto", &ok)])
        .await
        .expect("32 deep compiles");
    let over = nested_option(33, "");
    let e = compile("", "o.proto", &[("o.proto", &over)])
        .await
        .expect_err("33 deep");
    assert!(
        matches!(&e, GrpcSchemaError::ProtoFile { reason, .. } if reason == "an option value is nested too deeply"),
        "{e:?}"
    );
}

#[tokio::test]
async fn braces_inside_an_option_string_are_not_nesting() {
    let text = nested_option(1, &format!("s: \"{}\"", "{<[".repeat(40)));
    compile("", "o.proto", &[("o.proto", &text)])
        .await
        .expect("compiles");
}

#[tokio::test]
async fn the_proto_file_is_read_from_its_own_path_before_the_import_paths() {
    let right = "syntax = \"proto3\";\npackage right;\nservice S { }\n";
    let wrong = "syntax = \"proto3\";\npackage wrong;\nservice S { }\n";
    let files = [("protos/svc.proto", right), ("vendor/svc.proto", wrong)];
    let schema = compile(VENDOR, "protos/svc.proto", &files)
        .await
        .expect("schema");
    let names: Vec<String> = schema.services().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["right.S"]);
}

#[tokio::test]
async fn a_file_that_is_not_utf8_is_named() {
    let dir = collection("", "bin.proto", &[]);
    std::fs::write(
        dir.path().join("bin.proto"),
        b"syntax = \"proto3\";\n\xff\xfe\n",
    )
    .expect("write");
    let e = compile_at(dir.path()).await.expect_err("utf-8");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoFile {
            file: "bin.proto".into(),
            line: None,
            reason: "it is not UTF-8 text".into()
        }
    );
}

#[tokio::test]
async fn an_import_cycle_could_not_be_compiled() {
    let a = "syntax = \"proto3\";\nimport \"b.proto\";\n";
    let b = "syntax = \"proto3\";\nimport \"a.proto\";\n";
    let e = compile("", "a.proto", &[("a.proto", a), ("b.proto", b)])
        .await
        .expect_err("cycle");
    assert!(
        matches!(&e, GrpcSchemaError::ProtoFile { file, reason, .. } if file == "a.proto" && reason == "it could not be compiled"),
        "{e:?}"
    );
}

#[tokio::test]
async fn an_editions_file_after_a_byte_order_mark_is_named() {
    let ed = "\u{feff}edition = \"2023\";\n";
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

#[tokio::test]
async fn an_import_climbing_out_is_not_valid_protobuf_at_its_line() {
    let svc = "syntax = \"proto3\";\nimport \"../../../outside.proto\";\n";
    let e = compile(VENDOR, "a.proto", &[("a.proto", svc)])
        .await
        .expect_err("escape");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoFile {
            file: "a.proto".into(),
            line: Some(2),
            reason: "it is not valid protobuf".into()
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_proto_file_under_an_import_path_names_the_item_key() {
    let outside = tempfile::TempDir::new().expect("tempdir");
    std::fs::write(
        outside.path().join("secret.proto"),
        "syntax = \"proto3\";\n",
    )
    .expect("write");
    let dir = collection(VENDOR, "vendor/link.proto", &[("vendor/keep", "")]);
    std::os::unix::fs::symlink(
        outside.path().join("secret.proto"),
        dir.path().join("vendor/link.proto"),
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

#[tokio::test]
async fn the_loader_stops_at_1000_files_before_reading_another() {
    // The import past the cap is not protobuf, so only a cap checked before reading it
    // reports the count.
    let names: Vec<String> = (0..1000).map(|i| format!("l{i}.proto")).collect();
    let imports = |n: usize| -> String {
        names[..n]
            .iter()
            .map(|n| format!("import \"{n}\";\n"))
            .collect()
    };
    let at_cap = format!("syntax = \"proto3\";\n{}", imports(999));
    let over = format!("syntax = \"proto3\";\n{}", imports(1000));
    let mut files: Vec<(&str, &str)> = names[..999]
        .iter()
        .map(|n| (n.as_str(), "syntax = \"proto3\";\n"))
        .collect();
    files.push((names[999].as_str(), "not protobuf at all"));
    files.push(("main.proto", &at_cap));
    files.push(("over.proto", &over));
    let dir = collection("", "main.proto", &files);
    compile_at(dir.path()).await.expect("1000 files compile");
    let item = std::fs::read_to_string(dir.path().join("g.yml")).expect("item");
    std::fs::write(
        dir.path().join("g.yml"),
        item.replace("main.proto", "over.proto"),
    )
    .expect("write");
    let e = compile_at(dir.path()).await.expect_err("many");
    assert_eq!(e, GrpcSchemaError::TooManyFiles { max: 1000 });
}

#[tokio::test]
async fn an_import_path_above_the_collection_is_searched_when_access_is_anywhere() {
    let top = "config:\n  protobuf:\n    importPaths:\n      - path: ../shared\n";
    let dir = tempfile::TempDir::new().expect("tempdir");
    let shared = dir.path().join("shared/common");
    std::fs::create_dir_all(&shared).expect("mkdir");
    std::fs::write(shared.join("types.proto"), TYPES).expect("write");
    let col = dir.path().join("col");
    let made = collection(top, "svc.proto", &[("svc.proto", SVC)]);
    std::fs::rename(made.path(), &col).expect("move");
    let schema = compile_with(&col, FileAccess::Anywhere)
        .await
        .expect("schema");
    assert_eq!(
        schema.method_type("/demo.Demo/Get"),
        Some(GrpcMethodType::Unary)
    );
    assert_eq!(
        compile_with(&col, FileAccess::Collection)
            .await
            .expect_err("collection access"),
        GrpcSchemaError::Outside {
            key: "config.protobuf.importPaths[0].path".into()
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_linked_import_dir_key_counts_disabled_and_blank_rows() {
    let outside = tempfile::TempDir::new().expect("tempdir");
    std::fs::create_dir_all(outside.path().join("common")).expect("mkdir");
    std::fs::write(outside.path().join("common/types.proto"), TYPES).expect("write");
    let top = "config:\n  protobuf:\n    importPaths:\n      - path: old\n        disabled: true\n      - path: ''\n      - path: vendor\n";
    let dir = collection(
        top,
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
            key: "config.protobuf.importPaths[2].path".into()
        }
    );
}

#[tokio::test]
async fn a_deeply_nested_field_option_names_its_line() {
    let text = format!(
        "syntax = \"proto2\";\nimport \"google/protobuf/descriptor.proto\";\nmessage R {{ optional R r = 1; }}\nextend google.protobuf.FieldOptions {{ optional R fopt = 50000; }}\nmessage M {{\n  optional string a = 1;\n  optional string b = 2 [(fopt) = {{ {}{} }}];\n}}\n",
        "r { ".repeat(40),
        " }".repeat(40)
    );
    let e = compile("", "o.proto", &[("o.proto", &text)])
        .await
        .expect_err("nested");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoFile {
            file: "o.proto".into(),
            line: Some(7),
            reason: "an option value is nested too deeply".into()
        }
    );
}

#[tokio::test]
async fn the_walk_stops_at_the_first_missing_import() {
    // The second import would be refused for its size; stopping at the first one never
    // reads it.
    let main = "syntax = \"proto3\";\nimport \"gone.proto\";\nimport \"big.proto\";\n";
    let big = format!("syntax = \"proto3\";\n//{}\n", "x".repeat(4 << 20));
    let e = compile(
        "",
        "main.proto",
        &[("main.proto", main), ("big.proto", &big)],
    )
    .await
    .expect_err("missing");
    assert_eq!(
        e,
        GrpcSchemaError::ProtoFile {
            file: "main.proto".into(),
            line: Some(2),
            reason: "an import was not found".into()
        }
    );
}
