//! Schemas by server reflection: v1, the v1alpha fallback, a server without reflection, and
//! failures that are not about reflection.

use crate::common::reflection_server::{Offer, V1, V1ALPHA, reflection_server};
use crate::common::{ROOT, bounded, executor, request};
use crate::grpc_call::{echo, plain};
use crate::grpc_target::open;
use crate::network_support::closed_port;
use apinata_core::{
    ContextOptions, GrpcError, GrpcMethodType, GrpcSchema, GrpcSchemaError, ResolveError,
    SchemaSource, prepare_grpc, prepare_grpc_connection,
};

/// The schema `source` gives for `g.yml` at `url`, `under` written beneath its method.
pub async fn reflect(
    url: &str,
    under: &str,
    source: SchemaSource,
) -> Result<GrpcSchema, GrpcSchemaError> {
    let (_dir, c, ctx) = open(
        ROOT,
        url,
        "/echo.Echo/Unary",
        under,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    bounded(executor().grpc_schema(&target, source)).await
}

pub fn names(schema: &GrpcSchema) -> Vec<String> {
    schema.services().into_iter().map(|s| s.name).collect()
}

#[tokio::test]
async fn v1_reflection_lists_the_services_over_one_stream() {
    let server = reflection_server(Offer::V1).await;
    let schema = reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect("schema");
    assert_eq!(names(&schema), ["echo.Echo"]);
    assert_eq!(
        schema.method_type("/echo.Echo/Bidi"),
        Some(GrpcMethodType::BidiStreaming)
    );
    assert_eq!(server.seen.paths(), [V1]);
}

#[tokio::test]
async fn a_server_with_only_v1alpha_is_reflected_after_v1_is_refused() {
    let server = reflection_server(Offer::V1AlphaOnly).await;
    let schema = reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect("schema");
    assert_eq!(names(&schema), ["echo.Echo"]);
    assert_eq!(server.seen.paths(), [V1, V1ALPHA]);
}

#[tokio::test]
async fn a_server_without_reflection_says_to_add_proto_files() {
    let server = reflection_server(Offer::Neither).await;
    let e = reflect(&server.url, "", SchemaSource::reflection())
        .await
        .expect_err("none");
    assert_eq!(e, GrpcSchemaError::NoReflection);
    assert_eq!(
        e.to_string(),
        "the server doesn't offer reflection; add the .proto files in collection settings"
    );
}

#[tokio::test]
async fn a_connect_failure_is_not_reported_as_missing_reflection() {
    let url = format!("grpc://127.0.0.1:{}", closed_port());
    let e = reflect(&url, "", SchemaSource::reflection())
        .await
        .expect_err("refused");
    assert!(matches!(e, GrpcSchemaError::Reflection { .. }), "{e:?}");
}

// The short line names the gRPC server's host and port and the cause, not the transport's URL.
#[tokio::test]
async fn a_refused_reflection_has_a_short_line_naming_the_server() {
    let port = closed_port();
    let e = reflect(
        &format!("grpc://127.0.0.1:{port}"),
        "",
        SchemaSource::reflection(),
    )
    .await
    .expect_err("refused");
    assert_eq!(
        e.reach_failure().map(|r| r.to_string()),
        Some(format!(
            "Couldn't reach 127.0.0.1:{port}: connection refused"
        ))
    );
}

#[tokio::test]
async fn reflection_sends_the_items_metadata() {
    let server = reflection_server(Offer::V1).await;
    let under = "  metadata:\n    - name: x-key\n      value: k\n";
    reflect(&server.url, under, SchemaSource::reflection())
        .await
        .expect("schema");
    assert_eq!(server.seen.headers()[0]["x-key"], "k");
}

#[test]
fn the_reflection_source_says_so() {
    assert!(SchemaSource::reflection().is_reflection());
}

#[tokio::test]
async fn a_target_without_a_method_is_reflected_but_cannot_be_called() {
    let server = reflection_server(Offer::V1).await;
    let (_dir, c, ctx) = open(ROOT, &server.url, "", "", "", ContextOptions::new());
    let target = prepare_grpc_connection(request(&c, "g.yml"), &ctx).expect("connection");
    let schema = bounded(executor().grpc_schema(&target, SchemaSource::reflection()))
        .await
        .expect("schema");
    assert_eq!(names(&schema), ["echo.Echo"]);
    let refused = plain().call_grpc(&target, echo()).await;
    assert!(
        matches!(refused, Err(GrpcError::Resolve(ResolveError::GrpcNoMethod))),
        "{:?}",
        refused.err()
    );
    assert_eq!(server.seen.paths(), [V1]);
}
