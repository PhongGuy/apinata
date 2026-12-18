//! The gRPC edit API: the method, its kind, the proto file, metadata through the shared header
//! setters and the messages, each written as the reference writer would.

use crate::grpc_corpus::{cases, expected, normalized, source};
use crate::websocket_corpus::staged;

use apinata_core::{
    AuthSpec, EditError, GrpcMessage, GrpcMethodType, KeyValue, RequestFile, RequestKind,
};
use std::fs;

fn edit(id: &str, r: &mut RequestFile) {
    let ok = |res: Result<(), EditError>| res.expect(id);
    match id {
        _ if id.starts_with("grpc-name-") => r.set_name("renamed"),
        "grpc-url-set" => r.set_url("localhost:50051"),
        "grpc-method-set" => ok(r.set_grpc_method("/pkg.Service/Other")),
        "grpc-method-type-add" => ok(r.set_grpc_method_type(Some(GrpcMethodType::BidiStreaming))),
        "grpc-method-type-set" => ok(r.set_grpc_method_type(Some(GrpcMethodType::Unary))),
        "grpc-proto-add" => ok(r.set_grpc_proto_path(Some("protos/b.proto"))),
        "grpc-proto-clear" => ok(r.set_grpc_proto_path(None)),
        "grpc-metadata-add" => {
            let mut off = KeyValue::new("x-off", "2");
            off.enabled = false;
            ok(r.set_headers(vec![KeyValue::new("x-a", "1"), off]));
        }
        "grpc-metadata-clear" => ok(r.set_headers(Vec::new())),
        "grpc-auth-add" => r.set_auth(AuthSpec::Bearer {
            token: "{{token}}".into(),
        }),
        "grpc-auth-inherit" => r.set_auth(AuthSpec::Inherit),
        "grpc-message-add" => {
            let mut m = r.grpc_messages();
            m.push(GrpcMessage::new("message 2", "{\"a\": 1}"));
            ok(r.set_grpc_messages(&m));
        }
        "grpc-message-edit" => {
            let mut m = r.grpc_messages();
            m[0].message = "{\n  \"id\": 2\n}".into();
            ok(r.set_grpc_messages(&m));
        }
        "grpc-message-untitled" => {
            let mut m = r.grpc_messages();
            m[0].title = String::new();
            ok(r.set_grpc_messages(&m));
        }
        "grpc-message-remove-all" => ok(r.set_grpc_messages(&[])),
        other => panic!("no Apinata edit for {other}"),
    }
}

#[test]
fn every_edit_case_writes_the_reference_bytes() {
    let (mut failures, mut ran) = (Vec::new(), 0);
    for case in cases() {
        let Some(fixture) = case.fixture else {
            continue;
        };
        let (_dir, path) = staged(&normalized(&fixture));
        let mut r = RequestFile::load(&path).expect("loads");
        edit(&case.id, &mut r);
        r.save().expect("saves");
        let actual = fs::read_to_string(&path).expect("read back");
        if actual != expected(&case.id) {
            failures.push(format!(
                "{}\n  expected {:?}\n  actual   {actual:?}",
                case.id,
                expected(&case.id)
            ));
        }
        ran += 1;
    }
    assert_eq!(ran, 20, "every case with a fixture ran");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_getters_read_every_grpc_field() {
    let (_dir, path) = staged(&normalized("synthetic/grpc-full.yml"));
    let r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.url(), "{{host}}/api");
    assert_eq!(r.grpc_method(), "/helloworld.Greeter/SayHello");
    assert_eq!(r.grpc_method_type(), Some(GrpcMethodType::ServerStreaming));
    assert_eq!(r.grpc_proto_path().as_deref(), Some("protos/greeter.proto"));
    assert_eq!(
        r.grpc_messages(),
        [
            GrpcMessage::new("first", "{\"name\": \"{{user}}\"}"),
            GrpcMessage::new("second", "{}")
        ]
    );
    let names: Vec<String> = r.headers().into_iter().map(|h| h.name).collect();
    assert_eq!(names, ["x-trace", "trace-bin"]);
}

#[test]
fn a_plain_string_message_reads_as_one_message_and_survives_until_edited() {
    let text = source("synthetic/grpc-plain-message.yml");
    let (_dir, path) = staged(&text);
    let mut r = RequestFile::load(&path).expect("loads");
    let messages = r.grpc_messages();
    assert_eq!(messages, [GrpcMessage::new("message 1", "{\"a\": 1}")]);
    r.set_grpc_messages(&messages).expect("same list");
    assert!(!r.is_dirty(), "an equal list writes nothing");
    r.save().expect("saves");
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn absent_and_unknown_fields_read_as_defaults_and_are_kept() {
    let text = "info:\n  name: g\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: \"\"\n  method: \"\"\n  methodType: weird\n  protoFilePath: \"\"\n";
    let (_dir, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.grpc_method(), "");
    assert_eq!(r.grpc_method_type(), None);
    assert_eq!(r.grpc_proto_path(), None);
    assert!(r.grpc_messages().is_empty());
    r.save().expect("saves");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        text,
        "an untouched unknown type is kept"
    );
    r.set_grpc_method_type(None).expect("removes");
    r.set_grpc_proto_path(Some("")).expect("removes");
    r.save().expect("saves");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "info:\n  name: g\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: \"\"\n  method: \"\"\n"
    );
}

#[test]
fn method_types_round_trip_by_name() {
    for (kind, name) in [
        (GrpcMethodType::Unary, "unary"),
        (GrpcMethodType::ClientStreaming, "client-streaming"),
        (GrpcMethodType::ServerStreaming, "server-streaming"),
        (GrpcMethodType::BidiStreaming, "bidi-streaming"),
    ] {
        assert_eq!(kind.as_str(), name);
        assert_eq!(GrpcMethodType::from_name(name), Some(kind));
    }
    assert_eq!(GrpcMethodType::from_name("Unary"), None);
}

#[test]
fn other_kinds_read_nothing_and_refuse_every_setter() {
    let text = "info:\n  name: h\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: http://x.test\n  message: kept\n";
    let (_dir, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(
        (r.grpc_method(), r.grpc_messages()),
        (String::new(), Vec::new())
    );
    let refusals = [
        r.set_grpc_method("/a/B").expect_err("method"),
        r.set_grpc_method_type(Some(GrpcMethodType::Unary))
            .expect_err("type"),
        r.set_grpc_proto_path(Some("a.proto")).expect_err("proto"),
        r.set_grpc_messages(&[GrpcMessage::new("m", "{}")])
            .expect_err("messages"),
    ];
    for e in refusals {
        assert!(
            matches!(
                e,
                EditError::WrongKind {
                    kind: RequestKind::Http,
                    ..
                }
            ),
            "{e:?}"
        );
    }
    assert!(!r.is_dirty());
}

/// Add a second message, then hand back the list as it was loaded, the way undo does.
fn add_then_undo(text: &str) {
    let (_dir, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    let loaded = r.grpc_messages();
    let mut added = loaded.clone();
    added.push(GrpcMessage::new("message 2", "{}"));
    r.set_grpc_messages(&added).expect("adds");
    assert!(r.is_dirty());
    r.set_grpc_messages(&loaded).expect("undoes");
    assert!(
        !r.is_dirty(),
        "undo back to the loaded list leaves the file clean"
    );
    r.save().expect("saves");
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn undoing_an_added_message_keeps_a_plain_string_message() {
    add_then_undo(&source("synthetic/grpc-plain-message.yml"));
}

#[test]
fn undoing_an_added_message_keeps_a_blank_string_message() {
    let text = source("synthetic/grpc-plain-message.yml").replace(r#"'{"a": 1}'"#, "''");
    assert!(
        text.contains("message: ''"),
        "fixture shape changed:\n{text}"
    );
    add_then_undo(&text);
}

#[test]
fn a_proto_path_outside_the_collection_is_refused_unless_it_is_unchanged() {
    let base = "info:\n  name: G\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /p.S/M\n  protoFilePath: /abs/a.proto\n  auth: inherit\n";
    let (_dir, path) = staged(base);
    let mut r = RequestFile::load(&path).expect("loads");
    for outside in ["/etc/passwd", "../a.proto", "protos/../../a.proto"] {
        assert_eq!(
            r.set_grpc_proto_path_inside(Some(outside)),
            Err(EditError::OutsideCollection {
                field: "proto_path".to_owned()
            }),
            "{outside}"
        );
        assert!(!r.is_dirty(), "{outside}");
    }
    assert_eq!(r.set_grpc_proto_path_inside(Some("/abs/a.proto")), Ok(()));
    assert!(!r.is_dirty(), "an unchanged path writes nothing");
    assert_eq!(r.set_grpc_proto_path_inside(Some("protos/a.proto")), Ok(()));
    assert_eq!(r.grpc_proto_path().as_deref(), Some("protos/a.proto"));
    assert_eq!(r.set_grpc_proto_path_inside(None), Ok(()));
    assert_eq!(r.grpc_proto_path(), None);

    let http =
        "info:\n  name: r\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://x.test/\n";
    let (_dir, path) = staged(http);
    let mut r = RequestFile::load(&path).expect("loads");
    assert!(matches!(
        r.set_grpc_proto_path_inside(Some("a.proto")),
        Err(EditError::WrongKind {
            kind: RequestKind::Http,
            ..
        })
    ));
}

#[test]
fn a_proto_path_absolute_or_climbing_under_either_platform_is_refused() {
    let base = "info:\n  name: G\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /p.S/M\n  protoFilePath: 'C:\\protos\\a.proto'\n  auth: inherit\n";
    let (_dir, path) = staged(base);
    let mut r = RequestFile::load(&path).expect("loads");
    let outside = [
        "/protos/a.proto",
        "D:\\protos\\a.proto",
        "C:/protos/a.proto",
        "c:a.proto",
        "\\\\server\\share\\a.proto",
        "//server/share/a.proto",
        "\\protos\\a.proto",
        "..\\a.proto",
        "protos\\..\\..\\a.proto",
        "protos/..\\../a.proto",
        ".\\..\\a.proto",
        "x\\y/../../a.proto",
        "v:1/a.proto",
        "..",
    ];
    for outside in outside {
        assert_eq!(
            r.set_grpc_proto_path_inside(Some(outside)),
            Err(EditError::OutsideCollection {
                field: "proto_path".to_owned()
            }),
            "{outside}"
        );
        assert!(!r.is_dirty(), "{outside}");
    }
    let saved = "C:\\protos\\a.proto";
    assert_eq!(r.set_grpc_proto_path_inside(Some(saved)), Ok(()));
    assert!(!r.is_dirty(), "an unchanged path writes nothing");
    let inside = [
        "a.proto",
        "./protos/a.proto",
        "protos\\v1\\a.proto",
        "protos/v1/../a.proto",
        "protos\\v1\\..\\a.proto",
        "protos/a..proto",
        "..protos/a.proto",
    ];
    for inside in inside {
        assert_eq!(
            r.set_grpc_proto_path_inside(Some(inside)),
            Ok(()),
            "{inside}"
        );
        assert_eq!(r.grpc_proto_path().as_deref(), Some(inside));
    }
}
