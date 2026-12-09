//! Reflection against a server sending bad descriptors: out-of-order and missing files,
//! cycles, depth, duplicates, garbage, editions and error answers.

use std::sync::Arc;

use crate::common::descriptors::{chain, echo_file, file};
use crate::common::hostile_reflection::{Answer, hostile_server, padded, serving};
use crate::grpc_reflect::{names, reflect};
use apinata_core::{GrpcSchema, GrpcSchemaError, SchemaSource};
use prost_reflect::prost_types::FileDescriptorProto;
use tonic_reflection::pb::v1::server_reflection_request::MessageRequest;

async fn schema(
    first: Vec<FileDescriptorProto>,
    by_name: Vec<FileDescriptorProto>,
) -> Result<GrpcSchema, GrpcSchemaError> {
    let server = hostile_server(serving(first, by_name)).await;
    reflect(&server.url, "", SchemaSource::reflection()).await
}

#[tokio::test]
async fn files_arriving_before_their_imports_are_ordered() {
    let first = vec![
        echo_file(&["mid.proto"]),
        file("mid.proto", &["base.proto"]),
        file("base.proto", &[]),
    ];
    assert_eq!(
        names(&schema(first, vec![]).await.expect("schema")),
        ["echo.Echo"]
    );
}

#[tokio::test]
async fn missing_imports_are_fetched_by_name() {
    let by_name = vec![file("base.proto", &["leaf.proto"]), file("leaf.proto", &[])];
    let got = schema(vec![echo_file(&["base.proto"])], by_name)
        .await
        .expect("schema");
    assert_eq!(names(&got), ["echo.Echo"]);
}

#[tokio::test]
async fn an_import_the_server_cannot_send_is_named() {
    let e = schema(vec![echo_file(&["gone.proto"])], vec![])
        .await
        .expect_err("missing");
    assert_eq!(
        e,
        GrpcSchemaError::MissingFile {
            file: "gone.proto".into()
        }
    );
}

#[tokio::test]
async fn a_chain_deeper_than_64_is_refused() {
    let mut files = chain(65);
    let first = vec![files.remove(0)];
    assert_eq!(
        schema(first, files).await.expect_err("deep"),
        GrpcSchemaError::TooDeep { max: 64 }
    );
    let mut files = chain(64);
    let first = vec![files.remove(0)];
    assert!(schema(first, files).await.is_ok());
}

#[tokio::test]
async fn an_import_cycle_is_refused() {
    let by_name = vec![file("a.proto", &["b.proto"]), file("b.proto", &["a.proto"])];
    let e = schema(vec![echo_file(&["a.proto"])], by_name)
        .await
        .expect_err("cycle");
    assert!(matches!(e, GrpcSchemaError::Cycle { .. }), "{e:?}");
}

#[tokio::test]
async fn a_name_sent_twice_with_different_files_is_refused() {
    let first = vec![
        echo_file(&["base.proto"]),
        file("base.proto", &[]),
        padded("base.proto", 3),
    ];
    let e = schema(first, vec![]).await.expect_err("dup");
    assert_eq!(
        e,
        GrpcSchemaError::Duplicate {
            file: "base.proto".into()
        }
    );
    let resent = vec![
        echo_file(&["base.proto"]),
        file("base.proto", &[]),
        file("base.proto", &[]),
    ];
    assert!(schema(resent, vec![]).await.is_ok());
}

#[tokio::test]
async fn bytes_that_are_not_a_file_descriptor_are_refused() {
    let server = hostile_server(Arc::new(|m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => Answer::Services(vec!["echo.Echo".into()]),
        _ => Answer::Raw(vec![b"\xff\xff\xff".to_vec()]),
    }))
    .await;
    let e = reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect_err("garbage");
    assert!(matches!(e, GrpcSchemaError::Descriptor { .. }), "{e:?}");
}

#[tokio::test]
async fn an_editions_file_from_the_server_is_named_not_a_panic() {
    let mut echo = echo_file(&[]);
    echo.syntax = Some("editions".into());
    let e = schema(vec![echo], vec![]).await.expect_err("editions");
    assert_eq!(
        e,
        GrpcSchemaError::Editions {
            file: "echo.proto".into()
        }
    );
}

#[tokio::test]
async fn a_symbol_the_server_cannot_describe_is_a_reflection_error() {
    let server = hostile_server(Arc::new(|m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => Answer::Services(vec!["echo.Echo".into()]),
        _ => Answer::Error("no such symbol".into()),
    }))
    .await;
    let e = reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect_err("error");
    assert!(
        matches!(&e, GrpcSchemaError::Reflection { message, .. } if message.contains("echo.Echo")),
        "{e:?}"
    );
}

/// A server answering every file name with `answer`, after listing `echo.Echo` whose file
/// imports `dep.proto`.
async fn asked_for_dep(answer: fn() -> Answer) -> GrpcSchemaError {
    let script = Arc::new(move |m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => Answer::Services(vec!["echo.Echo".into()]),
        MessageRequest::FileByFilename(_) => answer(),
        _ => Answer::Files(vec![echo_file(&["dep.proto"])]),
    });
    let server = hostile_server(script).await;
    reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect_err("refused")
}

#[tokio::test]
async fn an_empty_answer_for_an_import_is_a_missing_file() {
    let e = asked_for_dep(|| Answer::Files(vec![])).await;
    let file = "dep.proto".to_owned();
    assert_eq!(e, GrpcSchemaError::MissingFile { file });
}

#[tokio::test]
async fn an_unrelated_file_for_an_import_is_a_missing_file() {
    let e = asked_for_dep(|| Answer::Files(vec![file("other.proto", &[])])).await;
    let file = "dep.proto".to_owned();
    assert_eq!(e, GrpcSchemaError::MissingFile { file });
}

#[tokio::test]
async fn a_listing_answered_unimplemented_on_both_versions_is_no_reflection() {
    // The fixture offers only v1, so v1alpha is refused at the path and both versions say no.
    let script = Arc::new(|_: &MessageRequest| Answer::ErrorCode(12, "not here".into()));
    let server = hostile_server(script).await;
    let e = reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect_err("refused");
    assert_eq!(e, GrpcSchemaError::NoReflection);
}

#[tokio::test]
async fn a_map_entry_without_a_key_from_the_server_is_refused_without_a_panic() {
    use crate::common::descriptors::echo_with_map;
    // Before the check, the example walk is where prost-reflect panicked.
    let result = schema(vec![echo_with_map(vec![])], vec![])
        .await
        .map(|s| s.example_json("/echo.Echo/Unary"));
    assert_eq!(
        result,
        Err(GrpcSchemaError::Descriptor {
            message: "map entry `echo.EchoRequest.MapFieldEntry` has no usable key or value field"
                .into()
        })
    );
}

#[tokio::test]
async fn a_service_name_with_a_bidi_override_from_the_server_is_refused() {
    let mut echo = echo_file(&[]);
    echo.service[0].name = Some("Echo\u{202e}evil".into());
    let e = schema(vec![echo], vec![]).await.expect_err("refused");
    assert_eq!(
        e,
        GrpcSchemaError::Descriptor {
            message: "`echo.Echo evil` is not a valid protobuf name".into()
        }
    );
}

#[tokio::test]
async fn a_listing_refused_for_another_reason_is_a_reflection_error_not_no_reflection() {
    let script = Arc::new(|_: &MessageRequest| Answer::ErrorCode(13, "broken".into()));
    let server = hostile_server(script).await;
    let e = reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect_err("refused");
    assert_eq!(
        e,
        GrpcSchemaError::Reflection {
            message: "broken".into(),
            reach: None
        }
    );
}

#[tokio::test]
async fn an_answer_of_the_wrong_kind_for_an_import_is_refused() {
    let e = asked_for_dep(|| Answer::Services(vec!["echo.Echo".into()])).await;
    assert_eq!(
        e,
        GrpcSchemaError::Reflection {
            message: "the server sent an answer of the wrong kind".into(),
            reach: None
        }
    );
}

#[tokio::test]
async fn an_editions_file_sent_for_an_import_is_named() {
    let mut dep = file("dep.proto", &[]);
    dep.syntax = Some("editions".into());
    let e = schema(vec![echo_file(&["dep.proto"])], vec![dep])
        .await
        .expect_err("editions");
    assert_eq!(
        e,
        GrpcSchemaError::Editions {
            file: "dep.proto".into()
        }
    );
}
