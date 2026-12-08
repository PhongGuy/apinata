//! Methods whose input is a well-known type written in JSON as something other than an object:
//! each body goes out in its protobuf JSON form and comes back through a server that echoes the
//! request bytes, an invalid value is refused before anything is sent, and an ordinary message
//! is still held to a JSON object.

use crate::common::grpc_server::grpc_server;
use crate::common::{ROOT, request};
use crate::grpc_call::{finish, kinds, plain};
use crate::grpc_target::open;
use apinata_core::{
    ContextOptions, GrpcError, GrpcEventKind, GrpcOptions, GrpcSchema, GrpcSession, ResolveError,
    VarContext, prepare_grpc,
};
use prost::Message as _;
use tempfile::TempDir;

/// Every method takes and returns the same type, so the raw echo answers in kind.
const RAW: &str = r#"syntax = "proto3";
package raw;
import "google/protobuf/timestamp.proto";
import "google/protobuf/duration.proto";
import "google/protobuf/wrappers.proto";
import "google/protobuf/struct.proto";
import "google/protobuf/field_mask.proto";
service Raw {
  rpc At(google.protobuf.Timestamp) returns (google.protobuf.Timestamp);
  rpc Wait(google.protobuf.Duration) returns (google.protobuf.Duration);
  rpc Double(google.protobuf.DoubleValue) returns (google.protobuf.DoubleValue);
  rpc Float(google.protobuf.FloatValue) returns (google.protobuf.FloatValue);
  rpc Int64(google.protobuf.Int64Value) returns (google.protobuf.Int64Value);
  rpc UInt64(google.protobuf.UInt64Value) returns (google.protobuf.UInt64Value);
  rpc Int32(google.protobuf.Int32Value) returns (google.protobuf.Int32Value);
  rpc UInt32(google.protobuf.UInt32Value) returns (google.protobuf.UInt32Value);
  rpc Bool(google.protobuf.BoolValue) returns (google.protobuf.BoolValue);
  rpc String(google.protobuf.StringValue) returns (google.protobuf.StringValue);
  rpc Bytes(google.protobuf.BytesValue) returns (google.protobuf.BytesValue);
  rpc Any(google.protobuf.Value) returns (google.protobuf.Value);
  rpc List(google.protobuf.ListValue) returns (google.protobuf.ListValue);
  rpc Mask(google.protobuf.FieldMask) returns (google.protobuf.FieldMask);
  rpc Bag(google.protobuf.Struct) returns (google.protobuf.Struct);
}
"#;

fn raw_schema() -> GrpcSchema {
    let dir = TempDir::new().expect("tempdir");
    std::fs::write(dir.path().join("raw.proto"), RAW).expect("write");
    let set = protox::compile(["raw.proto"], [dir.path()]).expect("compiles");
    GrpcSchema::from_descriptor_set(&set.encode_to_vec()).expect("schema")
}

/// Opens a unary call to `/raw.Raw/<method>` on a fresh echo server.
async fn open_raw(method: &str) -> (TempDir, VarContext, GrpcSession) {
    let server = grpc_server().await;
    let (dir, c, ctx) = open(
        ROOT,
        &server.url(false),
        &format!("/raw.Raw/{method}"),
        "",
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let session = plain()
        .call_grpc(&target, GrpcOptions::new(raw_schema()))
        .await
        .expect("opens");
    (dir, ctx, session)
}

/// Sends `body` to `method` and checks the echoed reply reads back as `back`.
async fn round_trip(method: &str, body: &str, back: &str) {
    let (_d, ctx, s) = open_raw(method).await;
    s.send_text(body.to_owned(), &ctx).await.expect("sent");
    let events = finish(&s).await;
    assert_eq!(
        kinds(&events),
        ["Connecting", "Sent", "Headers", "Received", "Trailers"],
        "{events:?}"
    );
    assert_eq!(events[1].data, body);
    assert_eq!(events[3].data, back);
}

/// Sends `body` to `method` and checks it is refused as not fitting, with nothing sent.
async fn refused(method: &str, body: &str) -> String {
    let (_d, ctx, s) = open_raw(method).await;
    let e = s.send_text(body.to_owned(), &ctx).await.expect_err(body);
    let GrpcError::Message { message } = &e else {
        panic!("{e:?}");
    };
    let events = s.events_since(0).events;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, GrpcEventKind::Sent { .. })),
        "{events:?}"
    );
    s.half_close().await;
    finish(&s).await;
    message.clone()
}

#[tokio::test]
async fn a_timestamp_input_is_a_string() {
    round_trip("At", "\"2026-01-01T00:00:00Z\"", "\"2026-01-01T00:00:00Z\"").await;
}

#[tokio::test]
async fn a_duration_input_is_a_string_of_seconds() {
    round_trip("Wait", "\"1.5s\"", "\"1.500s\"").await;
}

#[tokio::test]
async fn a_double_value_input_is_a_bare_number() {
    round_trip("Double", "1.5", "1.5").await;
}

#[tokio::test]
async fn a_float_value_input_is_a_bare_number() {
    round_trip("Float", "0.25", "0.25").await;
}

#[tokio::test]
async fn an_int64_value_input_is_a_string_of_digits() {
    round_trip("Int64", "\"-9007199254740993\"", "\"-9007199254740993\"").await;
}

#[tokio::test]
async fn a_uint64_value_input_is_a_string_of_digits() {
    round_trip(
        "UInt64",
        "\"18446744073709551615\"",
        "\"18446744073709551615\"",
    )
    .await;
}

#[tokio::test]
async fn an_int32_value_input_is_a_bare_number() {
    round_trip("Int32", "-7", "-7").await;
}

#[tokio::test]
async fn a_uint32_value_input_is_a_bare_number() {
    round_trip("UInt32", "7", "7").await;
}

#[tokio::test]
async fn a_bool_value_input_is_a_bare_boolean() {
    round_trip("Bool", "true", "true").await;
}

#[tokio::test]
async fn a_string_value_input_is_a_bare_string() {
    round_trip("String", "\"hi\"", "\"hi\"").await;
}

#[tokio::test]
async fn a_bytes_value_input_is_base64() {
    round_trip("Bytes", "\"aGk=\"", "\"aGk=\"").await;
}

#[tokio::test]
async fn a_value_input_is_any_json() {
    round_trip("Any", "[1.5, \"x\", null, true]", "[1.5,\"x\",null,true]").await;
}

#[tokio::test]
async fn a_list_value_input_is_an_array() {
    round_trip("List", "[{\"a\": \"b\"}, 2.5]", "[{\"a\":\"b\"},2.5]").await;
}

#[tokio::test]
async fn a_field_mask_input_is_a_string_of_paths() {
    round_trip(
        "Mask",
        "\"userId,profile.displayName\"",
        "\"userId,profile.displayName\"",
    )
    .await;
}

#[tokio::test]
async fn a_struct_input_is_an_object() {
    round_trip("Bag", "{\"a\": [\"b\"]}", "{\"a\":[\"b\"]}").await;
}

#[tokio::test]
async fn a_timestamp_or_duration_that_does_not_parse_is_refused() {
    refused("At", "\"yesterday\"").await;
    refused("At", "5").await;
    refused("Wait", "\"soon\"").await;
}

#[tokio::test]
async fn a_wrapper_given_the_wrong_kind_of_value_is_refused() {
    refused("Int32", "\"x\"").await;
    refused("Bool", "1").await;
    refused("String", "{}").await;
}

#[tokio::test]
async fn a_list_value_given_an_object_is_refused() {
    refused("List", "{\"a\": 1}").await;
}

#[tokio::test]
async fn a_field_mask_given_a_number_is_refused() {
    refused("Mask", "5").await;
}

#[tokio::test]
async fn a_struct_given_an_array_is_refused_as_not_an_object() {
    let (_d, ctx, s) = open_raw("Bag").await;
    let e = s
        .send_text("[1]".to_owned(), &ctx)
        .await
        .expect_err("array");
    assert!(
        matches!(
            &e,
            GrpcError::Resolve(ResolveError::GrpcMessageNotObject { index: 0, title })
                if title == "typed"
        ),
        "{e:?}"
    );
    s.half_close().await;
    finish(&s).await;
}

#[tokio::test]
async fn a_saved_scalar_for_an_ordinary_message_is_refused_by_title_only() {
    let server = grpc_server().await;
    let under = "  message:\n    - title: hi\n      message: '{\"text\":\"hi\"}'\n    - title: five\n      message: '5'\n";
    let (_d, c, ctx) = open(
        ROOT,
        &server.url(false),
        "/echo.Echo/Unary",
        under,
        "",
        ContextOptions::new(),
    );
    let target = prepare_grpc(request(&c, "g.yml"), &ctx).expect("target");
    let s = plain()
        .call_grpc(&target, crate::grpc_call::echo())
        .await
        .expect("opens");
    let e = s.send_saved(1, &ctx).await.expect_err("scalar");
    assert_eq!(
        e.to_string(),
        GrpcError::Resolve(ResolveError::GrpcMessageNotObject {
            index: 1,
            title: "five".to_owned()
        })
        .to_string()
    );
    assert!(
        matches!(
            &e,
            GrpcError::Resolve(ResolveError::GrpcMessageNotObject { index: 1, .. })
        ),
        "{e:?}"
    );
    s.half_close().await;
    let events = finish(&s).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.kind, GrpcEventKind::Sent { .. })),
        "{events:?}"
    );
}
