//! A gRPC schema read from an encoded descriptor set: each method's shape, and refusals.

use crate::common::grpc_server::echo_descriptor_set;
use apinata_core::{GrpcMethodType, GrpcSchema, GrpcSchemaError};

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
