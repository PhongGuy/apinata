//! Reflection's bounds against a hostile server: count, bytes, one oversize answer, services,
//! a stall, the overall deadline and the length of the server's own error text.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::common::descriptors::{echo_file, file};
use crate::common::hostile_reflection::{Answer, hostile_server, padded, serving};
use crate::grpc_reflect::reflect;
use apinata_core::{GrpcSchemaError, SchemaSource};
use tonic_reflection::pb::v1::server_reflection_request::MessageRequest;

async fn refused(
    script: crate::common::hostile_reflection::Script,
    source: SchemaSource,
) -> GrpcSchemaError {
    let server = hostile_server(script).await;
    reflect(&server.url, "", source).await.expect_err("refused")
}

#[tokio::test]
async fn a_flood_of_files_is_refused() {
    let mut first = vec![echo_file(&[])];
    first.extend((1..=1000).map(|i| file(&format!("f{i}.proto"), &[])));
    let e = refused(serving(first, vec![]), SchemaSource::reflection()).await;
    assert_eq!(e, GrpcSchemaError::TooManyFiles { max: 1000 });
}

#[tokio::test]
async fn more_than_16_mib_of_descriptors_is_refused() {
    let names: Vec<String> = (0..6).map(|i| format!("big{i}.proto")).collect();
    let deps: Vec<&str> = names.iter().map(String::as_str).collect();
    let by_name = names.iter().map(|n| padded(n, 3 << 20)).collect();
    let e = refused(
        serving(vec![echo_file(&deps)], by_name),
        SchemaSource::reflection(),
    )
    .await;
    assert_eq!(e, GrpcSchemaError::TooLarge { max: 16 << 20 });
    assert_eq!(
        e.to_string(),
        "the schema's files are larger than 16 MiB in total"
    );
}

#[tokio::test]
async fn one_answer_over_4_mib_is_refused_by_the_decoder() {
    let first = vec![echo_file(&[]), padded("huge.proto", 5 << 20)];
    let e = refused(serving(first, vec![]), SchemaSource::reflection()).await;
    assert!(matches!(e, GrpcSchemaError::Reflection { .. }), "{e:?}");
}

#[tokio::test]
async fn a_listing_of_too_many_services_is_refused_before_asking() {
    let script = Arc::new(|m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => {
            Answer::Services((0..=1000).map(|i| format!("s.S{i}")).collect())
        }
        _ => Answer::Files(vec![echo_file(&[])]),
    });
    let e = refused(script, SchemaSource::reflection()).await;
    assert_eq!(e, GrpcSchemaError::TooManyServices { max: 1000 });
}

#[tokio::test]
async fn a_server_that_stops_answering_times_out() {
    let script = Arc::new(|m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => Answer::Services(vec!["echo.Echo".into()]),
        _ => Answer::Stall,
    });
    let started = Instant::now();
    let e = refused(
        script,
        SchemaSource::reflection().timeout(Duration::from_millis(300)),
    )
    .await;
    assert_eq!(e, GrpcSchemaError::ReflectionTimeout);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn slow_answers_within_the_timeout_still_end_at_the_deadline() {
    let script = Arc::new(|m: &MessageRequest| {
        let answer = match m {
            MessageRequest::ListServices(_) => {
                Answer::Services((0..50).map(|i| format!("s.S{i}")).collect())
            }
            MessageRequest::FileContainingSymbol(s) => {
                Answer::Files(vec![file(&format!("{s}.proto"), &[])])
            }
            _ => Answer::Error("not found".into()),
        };
        Answer::Late(Duration::from_millis(100), Box::new(answer))
    });
    let source = SchemaSource::reflection()
        .timeout(Duration::from_secs(1))
        .deadline(Duration::from_millis(800));
    let started = Instant::now();
    let e = refused(script, source).await;
    assert_eq!(e, GrpcSchemaError::ReflectionTimeout);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_long_error_full_of_control_characters_comes_back_short_and_printable() {
    let script = Arc::new(|m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => Answer::Services(vec!["echo.Echo".into()]),
        _ => Answer::Error("\u{1b}[31mbad\r\n\u{7}\u{202e}é".repeat(100_000)),
    });
    let e = refused(script, SchemaSource::reflection()).await;
    let GrpcSchemaError::Reflection { message, .. } = &e else {
        panic!("{e:?}");
    };
    assert!(
        message.chars().count() <= 301,
        "{} chars",
        message.chars().count()
    );
    assert!(
        !message.chars().any(apinata_core::is_hidden_char),
        "{message:?}"
    );
    assert!(message.contains("bad"), "{message:?}");
}

#[tokio::test]
async fn a_huge_import_name_full_of_hidden_characters_comes_back_short_and_printable() {
    let dep = "\u{1b}]0;x\u{7}\u{202e}d".repeat(150_000);
    let script = Arc::new(move |m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => Answer::Services(vec!["echo.Echo".into()]),
        MessageRequest::FileByFilename(_) => Answer::Error("not found".into()),
        _ => Answer::Files(vec![echo_file(&[dep.as_str()])]),
    });
    let e = refused(script, SchemaSource::reflection()).await;
    let GrpcSchemaError::MissingFile { file } = &e else {
        panic!("{e:?}");
    };
    assert!(
        file.chars().count() <= 301,
        "{} chars",
        file.chars().count()
    );
    assert!(!file.chars().any(apinata_core::is_hidden_char), "{file:?}");
}
