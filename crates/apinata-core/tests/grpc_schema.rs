//! A gRPC schema read from an encoded descriptor set: each method's shape, and refusals.

use crate::common::descriptors::{chain, echo_file, encode, file};
use crate::common::grpc_server::echo_descriptor_set;
use apinata_core::{GrpcMethodType, GrpcSchema, GrpcSchemaError};
use prost_reflect::prost_types::{FileDescriptorProto, ServiceDescriptorProto};

fn echo() -> GrpcSchema {
    GrpcSchema::from_descriptor_set(&echo_descriptor_set()).expect("reads")
}

#[test]
fn a_descriptor_set_gives_each_methods_shape() {
    let schema = echo();
    let shape = |rpc: &str| schema.method_type(rpc);
    assert_eq!(shape("/echo.Echo/Unary"), Some(GrpcMethodType::Unary));
    assert_eq!(
        shape("/echo.Echo/ServerStream"),
        Some(GrpcMethodType::ServerStreaming)
    );
    assert_eq!(
        shape("/echo.Echo/ClientStream"),
        Some(GrpcMethodType::ClientStreaming)
    );
    assert_eq!(
        shape("/echo.Echo/Bidi"),
        Some(GrpcMethodType::BidiStreaming)
    );
    assert_eq!(
        shape("echo.Echo/Unary"),
        Some(GrpcMethodType::Unary),
        "leading / optional"
    );
}

#[test]
fn an_unknown_service_or_method_has_no_shape() {
    let schema = echo();
    for rpc in [
        "/echo.Echo/Nope",
        "/echo.Other/Unary",
        "/echo.Echo",
        "",
        "/echo.Echo/Unary/x",
    ] {
        assert_eq!(schema.method_type(rpc), None, "{rpc}");
    }
}

#[test]
fn bytes_that_are_not_a_descriptor_set_are_refused() {
    let e = GrpcSchema::from_descriptor_set(b"\xff\xff\xff").expect_err("garbage");
    assert!(matches!(e, GrpcSchemaError::Descriptor { .. }), "{e:?}");
    assert!(
        e.to_string()
            .starts_with("the descriptor set could not be read: "),
        "{e}"
    );
}

#[test]
fn debug_names_the_files_only() {
    assert!(format!("{:?}", echo()).contains("echo.proto"));
}

fn build(files: Vec<FileDescriptorProto>) -> Result<GrpcSchema, GrpcSchemaError> {
    GrpcSchema::from_descriptor_set(&encode(files))
}

#[test]
fn services_list_each_method_with_its_path_and_kind() {
    let services = echo().services();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].name, "echo.Echo");
    let methods: Vec<(&str, &str, GrpcMethodType)> = services[0]
        .methods
        .iter()
        .map(|m| (m.name.as_str(), m.path.as_str(), m.kind))
        .collect();
    use GrpcMethodType::{BidiStreaming, ClientStreaming, ServerStreaming, Unary};
    assert_eq!(
        methods,
        [
            ("Unary", "/echo.Echo/Unary", Unary),
            ("ServerStream", "/echo.Echo/ServerStream", ServerStreaming),
            ("ClientStream", "/echo.Echo/ClientStream", ClientStreaming),
            ("Bidi", "/echo.Echo/Bidi", BidiStreaming),
        ]
    );
}

#[test]
fn reflection_services_are_left_out_of_the_list() {
    let mut reflection = file("reflection.proto", &[]);
    reflection.package = Some("grpc.reflection.v1".into());
    reflection.service = vec![ServiceDescriptorProto {
        name: Some("ServerReflection".into()),
        ..Default::default()
    }];
    let schema = build(vec![echo_file(&[]), reflection]).expect("builds");
    let names: Vec<String> = schema.services().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["echo.Echo"]);
}

#[test]
fn files_before_their_imports_are_ordered_first() {
    let files = vec![
        echo_file(&["mid.proto"]),
        file("mid.proto", &["base.proto"]),
        file("base.proto", &[]),
    ];
    let schema = build(files).expect("ordered");
    assert_eq!(
        schema.method_type("/echo.Echo/Unary"),
        Some(GrpcMethodType::Unary)
    );
}

#[test]
fn a_chain_of_64_files_builds_and_65_is_too_deep() {
    assert!(build(chain(64)).is_ok());
    let e = build(chain(65)).expect_err("too deep");
    assert_eq!(e, GrpcSchemaError::TooDeep { max: 64 });
    assert_eq!(
        e.to_string(),
        "the schema's imports nest more than 64 files deep"
    );
}

#[test]
fn a_short_path_onto_a_measured_chain_is_still_too_deep() {
    // The 60-file chain is measured first, so the 10 files reaching it later never walk a
    // path past 64 themselves; only the depth they add up to is over.
    let mut files = chain(60);
    let name = |i: usize| format!("r{i}.proto");
    for i in 0..10 {
        let next = if i + 1 < 10 {
            name(i + 1)
        } else {
            "echo.proto".to_owned()
        };
        files.push(file(&name(i), &[&next]));
    }
    assert_eq!(
        build(files).expect_err("too deep"),
        GrpcSchemaError::TooDeep { max: 64 }
    );
}

#[test]
fn import_cycles_are_refused() {
    let e = build(vec![
        echo_file(&["a.proto"]),
        file("a.proto", &["b.proto"]),
        file("b.proto", &["a.proto"]),
    ])
    .expect_err("cycle");
    assert!(
        matches!(&e, GrpcSchemaError::Cycle { file } if file == "a.proto" || file == "b.proto"),
        "{e:?}"
    );
    let e = build(vec![file("self.proto", &["self.proto"])]).expect_err("self");
    assert_eq!(
        e,
        GrpcSchemaError::Cycle {
            file: "self.proto".into()
        }
    );
}

#[test]
fn two_different_files_with_one_name_are_refused_and_a_repeat_is_not() {
    let mut other = file("base.proto", &[]);
    other.package = Some("other".into());
    let e = build(vec![echo_file(&[]), file("base.proto", &[]), other]).expect_err("dup");
    assert_eq!(
        e,
        GrpcSchemaError::Duplicate {
            file: "base.proto".into()
        }
    );
    assert_eq!(e.to_string(), "two different files are named `base.proto`");
    let same = vec![
        echo_file(&[]),
        file("base.proto", &[]),
        file("base.proto", &[]),
    ];
    assert!(build(same).is_ok());
}

#[test]
fn more_than_1000_files_are_refused() {
    let many = |n: usize| {
        let mut files = vec![echo_file(&[])];
        files.extend((1..n).map(|i| file(&format!("f{i}.proto"), &[])));
        files
    };
    assert!(build(many(1000)).is_ok());
    assert_eq!(
        build(many(1001)).expect_err("flood"),
        GrpcSchemaError::TooManyFiles { max: 1000 }
    );
}

#[test]
fn a_missing_import_is_named() {
    let e = build(vec![echo_file(&["gone.proto"])]).expect_err("missing");
    assert_eq!(
        e,
        GrpcSchemaError::MissingFile {
            file: "gone.proto".into()
        }
    );
    assert_eq!(e.to_string(), "the schema has no file `gone.proto`");
}

#[test]
fn editions_and_unknown_syntax_are_refused_without_a_panic() {
    let with = |syntax: &str| {
        let mut f = file("e.proto", &[]);
        f.syntax = Some(syntax.into());
        build(vec![f])
    };
    let e = with("editions").expect_err("editions");
    assert_eq!(
        e,
        GrpcSchemaError::Editions {
            file: "e.proto".into()
        }
    );
    assert_eq!(
        e.to_string(),
        "`e.proto` uses protobuf editions, which aren't supported yet"
    );
    assert_eq!(
        with("proto4").expect_err("unknown"),
        GrpcSchemaError::UnknownSyntax {
            file: "e.proto".into()
        }
    );
    let mut proto2 = file("p.proto", &[]);
    proto2.syntax = None;
    assert!(build(vec![proto2]).is_ok(), "absent syntax is proto2");
}

#[test]
fn a_deeply_nested_option_value_from_a_server_is_refused_without_a_crash() {
    use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
    use prost_reflect::prost_types::uninterpreted_option::NamePart;
    use prost_reflect::prost_types::{
        DescriptorProto, FieldDescriptorProto, FileOptions, UninterpretedOption,
    };
    let descriptor = prost_reflect::DescriptorPool::global()
        .get_file_by_name("google/protobuf/descriptor.proto")
        .expect("well-known")
        .file_descriptor_proto()
        .clone();
    let r_field = |name: &str, number: i32, extendee: Option<&str>| FieldDescriptorProto {
        name: Some(name.to_owned()),
        number: Some(number),
        label: Some(Label::Optional as i32),
        r#type: Some(Type::Message as i32),
        type_name: Some(".R".to_owned()),
        extendee: extendee.map(str::to_owned),
        ..Default::default()
    };
    let option = UninterpretedOption {
        name: vec![NamePart {
            name_part: "ropt".to_owned(),
            is_extension: true,
        }],
        aggregate_value: Some(format!("{}{}", "r { ".repeat(2000), " }".repeat(2000))),
        ..Default::default()
    };
    let hostile = FileDescriptorProto {
        name: Some("r.proto".to_owned()),
        syntax: Some("proto2".to_owned()),
        dependency: vec!["google/protobuf/descriptor.proto".to_owned()],
        message_type: vec![DescriptorProto {
            name: Some("R".to_owned()),
            field: vec![r_field("r", 1, None)],
            ..Default::default()
        }],
        extension: vec![r_field("ropt", 50000, Some(".google.protobuf.FileOptions"))],
        options: Some(FileOptions {
            uninterpreted_option: vec![option],
            ..Default::default()
        }),
        ..Default::default()
    };
    let e =
        GrpcSchema::from_descriptor_set(&encode(vec![descriptor, hostile])).expect_err("nested");
    assert_eq!(
        e,
        GrpcSchemaError::Descriptor {
            message: "an option value is nested too deeply".into()
        }
    );
}

#[test]
fn a_descriptor_set_nesting_messages_150_deep_fails_to_decode() {
    use prost_reflect::prost_types::DescriptorProto;
    let mut message = DescriptorProto {
        name: Some("M".to_owned()),
        ..Default::default()
    };
    for _ in 0..150 {
        message = DescriptorProto {
            name: Some("M".to_owned()),
            nested_type: vec![message],
            ..Default::default()
        };
    }
    let mut deep = file("deep.proto", &[]);
    deep.message_type = vec![message];
    let e = GrpcSchema::from_descriptor_set(&encode(vec![deep])).expect_err("too deep");
    assert!(matches!(e, GrpcSchemaError::Descriptor { .. }), "{e:?}");
}

/// Why a map entry prost-reflect cannot read is refused.
const BAD_MAP_ENTRY: &str =
    "map entry `echo.EchoRequest.MapFieldEntry` has no usable key or value field";

#[test]
fn a_map_entry_without_a_usable_key_or_value_is_refused_without_a_panic() {
    use crate::common::descriptors::{echo_with_map, entry_field};
    use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
    let key = |label, ty| entry_field("key", 1, label, ty);
    let value = |label, ty| entry_field("value", 2, label, ty);
    let opt = Label::Optional;
    let cases = [
        vec![],
        vec![key(opt, Type::String)],
        vec![value(opt, Type::String)],
        vec![key(Label::Repeated, Type::String), value(opt, Type::String)],
        vec![key(opt, Type::Double), value(opt, Type::String)],
        vec![key(opt, Type::Bytes), value(opt, Type::String)],
        vec![key(opt, Type::String), value(Label::Repeated, Type::String)],
        vec![
            key(opt, Type::String),
            value(opt, Type::String),
            entry_field("extra", 3, opt, Type::String),
        ],
    ];
    for (i, entry) in cases.into_iter().enumerate() {
        // Before the check, the example walk is where prost-reflect panicked.
        let result = build(vec![echo_with_map(entry)]).map(|s| s.example_json("/echo.Echo/Unary"));
        assert_eq!(
            result,
            Err(GrpcSchemaError::Descriptor {
                message: BAD_MAP_ENTRY.into()
            }),
            "case {i}"
        );
    }
    let good = build(vec![echo_with_map(vec![
        key(opt, Type::Int64),
        value(opt, Type::Int32),
    ])])
    .expect("a well-formed map builds");
    let example = good.example_json("/echo.Echo/Unary").expect("example");
    assert!(
        example.contains("\"map_field\": {\n    \"0\": 0\n  }"),
        "{example}"
    );
}

#[test]
fn a_map_keyed_by_an_enum_or_a_message_is_refused() {
    use crate::common::descriptors::{echo_with_map, entry_field};
    use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
    use prost_reflect::prost_types::{
        EnumDescriptorProto, EnumValueDescriptorProto, FieldDescriptorProto,
    };
    let opt = Label::Optional;
    let value = entry_field("value", 2, opt, Type::String);
    let enum_key = FieldDescriptorProto {
        type_name: Some(".echo.Color".into()),
        ..entry_field("key", 1, opt, Type::Enum)
    };
    let message_key = FieldDescriptorProto {
        type_name: Some(".echo.EchoRequest".into()),
        ..entry_field("key", 1, opt, Type::Message)
    };
    for (kind, key) in [("enum", enum_key), ("message", message_key)] {
        let mut echo = echo_with_map(vec![key, value.clone()]);
        echo.enum_type.push(EnumDescriptorProto {
            name: Some("Color".into()),
            value: vec![EnumValueDescriptorProto {
                name: Some("RED".into()),
                number: Some(0),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert_eq!(
            build(vec![echo]).map(|s| s.example_json("/echo.Echo/Unary")),
            Err(GrpcSchemaError::Descriptor {
                message: BAD_MAP_ENTRY.into()
            }),
            "{kind} key"
        );
    }
}

#[test]
fn service_method_and_package_names_that_are_not_identifiers_are_refused() {
    let named = |package: &str, service: &str, method: &str| {
        let mut echo = echo_file(&[]);
        echo.package = Some(package.into());
        echo.service[0].name = Some(service.into());
        echo.service[0].method[0].name = Some(method.into());
        for m in &mut echo.service[0].method {
            m.input_type = Some(format!(".{package}.EchoRequest"));
            m.output_type = Some(format!(".{package}.EchoReply"));
        }
        build(vec![echo])
    };
    let long = "D".repeat(129);
    let refused = [
        (
            "echo",
            "Echo\u{202e}evil\u{7}",
            "Unary",
            "`echo.Echo evil ` is not a valid protobuf name",
        ),
        (
            "echo",
            "Echo",
            long.as_str(),
            "`DDDD` is not a valid protobuf name",
        ),
        (
            "e\u{202e}cho",
            "Echo",
            "Unary",
            "`e cho.Echo` is not a valid protobuf name",
        ),
        (
            "echo",
            "Echo",
            "1Unary",
            "`1Unary` is not a valid protobuf name",
        ),
        (
            "echo",
            "Echo",
            "Un-ary",
            "`Un-ary` is not a valid protobuf name",
        ),
    ];
    for (package, service, method, message) in refused {
        let e = named(package, service, method).expect_err(method);
        let GrpcSchemaError::Descriptor { message: got } = &e else {
            panic!("{e:?}");
        };
        if method == long {
            assert!(
                got.starts_with("`DDDD") && got.ends_with("` is not a valid protobuf name"),
                "{got}"
            );
        } else {
            assert_eq!(got, message);
        }
    }
    let longest = "D".repeat(128);
    let ok = named("my_pkg.v1", "_Echo2", &longest).expect("128-character identifiers build");
    assert_eq!(
        ok.services()[0].methods[0].path,
        format!("/my_pkg.v1._Echo2/{longest}")
    );
}

#[test]
fn a_json_name_with_a_hidden_character_or_over_128_characters_is_refused() {
    let with_json_name = |name: &str| {
        let mut echo = echo_file(&[]);
        echo.message_type[0].field[0].json_name = Some(name.into());
        build(vec![echo])
    };
    for name in ["te\u{202e}xt", &"t".repeat(129)] {
        let e = with_json_name(name).expect_err("refused");
        assert_eq!(
            e,
            GrpcSchemaError::Descriptor {
                message: "field `echo.EchoRequest.text` has an unusable JSON name".into()
            }
        );
    }
    assert!(with_json_name(&"t".repeat(128)).is_ok());
    assert!(
        with_json_name("text-with dash").is_ok(),
        "json_name is any visible text"
    );
}

#[test]
fn two_different_nameless_files_are_called_unnamed() {
    let mut other = file("", &[]);
    other.package = Some("other".into());
    let e = build(vec![file("", &[]), other]).expect_err("dup");
    assert_eq!(e, GrpcSchemaError::Duplicate { file: "".into() });
    assert_eq!(e.to_string(), "two different files are unnamed");
}

#[test]
fn an_extension_name_with_a_hidden_character_is_refused() {
    use prost_reflect::prost_types::descriptor_proto::ExtensionRange;
    use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
    use prost_reflect::prost_types::{DescriptorProto, FieldDescriptorProto};
    let with_extension = |name: &str| {
        let mut f = file("ext.proto", &[]);
        f.syntax = Some("proto2".into());
        f.package = Some("ext".into());
        f.message_type.push(DescriptorProto {
            name: Some("Base".into()),
            extension_range: vec![ExtensionRange {
                start: Some(100),
                end: Some(200),
                ..Default::default()
            }],
            ..Default::default()
        });
        f.extension.push(FieldDescriptorProto {
            name: Some(name.into()),
            number: Some(100),
            label: Some(Label::Optional as i32),
            r#type: Some(Type::String as i32),
            extendee: Some(".ext.Base".into()),
            ..Default::default()
        });
        build(vec![f])
    };
    assert_eq!(
        with_extension("x\u{202e}y").expect_err("refused"),
        GrpcSchemaError::Descriptor {
            message: "extension `ext.x y` has an unusable JSON name".into()
        }
    );
    assert!(with_extension("ok_ext").is_ok());
}
