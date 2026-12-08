//! JSON to and from dynamic protobuf messages, and the tonic codec that frames them.

use prost::Message as _;
use prost::bytes::Buf as _;
use prost_reflect::{DynamicMessage, MessageDescriptor};
use tonic::Status;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};

/// Whether `desc`'s protobuf JSON form is an object. Only the well-known types that map to a
/// string, a bare value or an array are not; prost-reflect reads and writes those forms.
pub(crate) fn takes_object(desc: &MessageDescriptor) -> bool {
    !matches!(
        desc.full_name(),
        "google.protobuf.Timestamp"
            | "google.protobuf.Duration"
            | "google.protobuf.DoubleValue"
            | "google.protobuf.FloatValue"
            | "google.protobuf.Int64Value"
            | "google.protobuf.UInt64Value"
            | "google.protobuf.Int32Value"
            | "google.protobuf.UInt32Value"
            | "google.protobuf.BoolValue"
            | "google.protobuf.StringValue"
            | "google.protobuf.BytesValue"
            | "google.protobuf.Value"
            | "google.protobuf.ListValue"
            | "google.protobuf.FieldMask"
    )
}

/// Builds a message of type `desc` from the protobuf JSON form in `json`: an object, except
/// for the well-known types [`takes_object`] excludes.
///
/// The error names the field at fault when there is one; it may quote the offending value,
/// so callers mask it before showing it.
pub(crate) fn message_from_json(
    desc: &MessageDescriptor,
    json: &str,
) -> Result<DynamicMessage, String> {
    if takes_object(desc) && !json.trim_start().starts_with('{') {
        return Err("the message must be a JSON object".to_owned());
    }
    // Track the path serde walked, so a type error points at its field rather than a column.
    let mut de = serde_json::Deserializer::from_str(json);
    let mut track = serde_path_to_error::Track::new();
    let read = DynamicMessage::deserialize(
        desc.clone(),
        serde_path_to_error::Deserializer::new(&mut de, &mut track),
    )
    .and_then(|message| de.end().map(|()| message));
    read.map_err(|e| {
        let path = track.path().to_string();
        if path == "." {
            e.to_string()
        } else {
            format!("field `{path}`: {e}")
        }
    })
}

/// The compact protobuf JSON form of `message`, with default-valued fields left out.
pub(crate) fn message_to_json(message: &DynamicMessage) -> String {
    // Protobuf JSON writes non-finite floats as strings, so serializing cannot fail.
    serde_json::to_string(message).unwrap_or_default()
}

/// tonic's codec for dynamic messages: encodes any message, decodes replies as `output`.
#[derive(Clone)]
pub(crate) struct JsonCodec {
    output: MessageDescriptor,
}

impl JsonCodec {
    pub(crate) fn new(output: MessageDescriptor) -> JsonCodec {
        JsonCodec { output }
    }
}

impl Codec for JsonCodec {
    type Encode = DynamicMessage;
    type Decode = DynamicMessage;
    type Encoder = DynamicEncoder;
    type Decoder = DynamicDecoder;

    fn encoder(&mut self) -> DynamicEncoder {
        DynamicEncoder
    }

    fn decoder(&mut self) -> DynamicDecoder {
        DynamicDecoder(self.output.clone())
    }
}

pub(crate) struct DynamicEncoder;

impl Encoder for DynamicEncoder {
    type Item = DynamicMessage;
    type Error = Status;

    fn encode(&mut self, item: DynamicMessage, dst: &mut EncodeBuf<'_>) -> Result<(), Status> {
        item.encode(dst)
            .map_err(|e| Status::internal(format!("the message could not be encoded: {e}")))
    }
}

pub(crate) struct DynamicDecoder(MessageDescriptor);

impl Decoder for DynamicDecoder {
    type Item = DynamicMessage;
    type Error = Status;

    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<DynamicMessage>, Status> {
        DynamicMessage::decode(self.0.clone(), src.copy_to_bytes(src.remaining()))
            .map(Some)
            .map_err(|e| {
                Status::internal(format!(
                    "the reply is not a valid {}: {e}",
                    self.0.full_name()
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grpc::schema::GrpcSchema;
    use crate::grpc::test_server::echo_descriptor_set;

    fn input() -> MessageDescriptor {
        let schema = GrpcSchema::from_descriptor_set(&echo_descriptor_set()).expect("schema");
        schema.method("/echo.Echo/Unary").expect("method").input()
    }

    #[test]
    fn json_round_trips_through_the_wire_form() {
        let desc = input();
        let message = message_from_json(&desc, r#"{"text": "hi", "count": 2}"#).expect("fits");
        let back =
            DynamicMessage::decode(desc, message.encode_to_vec().as_slice()).expect("decodes");
        assert_eq!(message_to_json(&back), r#"{"text":"hi","count":2}"#);
    }

    #[test]
    fn an_empty_object_is_a_message_of_defaults() {
        let message = message_from_json(&input(), " {} ").expect("fits");
        assert_eq!(message_to_json(&message), "{}");
    }

    #[test]
    fn a_value_of_the_wrong_type_names_its_field() {
        let e = message_from_json(&input(), r#"{"count": "x"}"#).expect_err("not a number");
        assert!(e.starts_with("field `count`: "), "{e}");
        let e = message_from_json(&input(), r#"{"text": 5}"#).expect_err("not a string");
        assert!(e.starts_with("field `text`: "), "{e}");
    }

    #[test]
    fn an_unknown_field_is_named() {
        let e = message_from_json(&input(), r#"{"text": "a", "nope": 1}"#).expect_err("unknown");
        assert!(e.contains("nope"), "{e}");
    }

    #[test]
    fn a_message_must_be_a_json_object() {
        for json in ["5", "\"x\"", "[1]", "null", "true", ""] {
            let e = message_from_json(&input(), json).expect_err(json);
            assert_eq!(e, "the message must be a JSON object", "{json:?}");
        }
    }

    /// The input of a method taking `ty`, from a schema compiled from its import.
    fn well_known(import: &str, ty: &str) -> MessageDescriptor {
        let text = format!(
            "syntax = \"proto3\";\npackage ex;\nimport \"google/protobuf/{import}.proto\";\n\
             service Ex {{ rpc Do(google.protobuf.{ty}) returns (google.protobuf.{ty}); }}\n"
        );
        let dir = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("ex.proto"), text).expect("write");
        let set = protox::compile(["ex.proto"], [dir.path()]).expect("compiles");
        let schema = GrpcSchema::from_descriptor_set(&set.encode_to_vec()).expect("schema");
        schema.method("/ex.Ex/Do").expect("method").input()
    }

    #[test]
    fn a_non_object_well_known_input_round_trips_through_the_wire_form() {
        for (import, ty, json, back) in [
            (
                "timestamp",
                "Timestamp",
                "\"2026-01-01T00:00:00Z\"",
                "\"2026-01-01T00:00:00Z\"",
            ),
            ("duration", "Duration", "\"1.5s\"", "\"1.500s\""),
            ("wrappers", "Int64Value", "\"12\"", "\"12\""),
            ("wrappers", "StringValue", "\"hi\"", "\"hi\""),
            ("struct", "Value", "[true]", "[true]"),
            ("struct", "ListValue", "[\"a\"]", "[\"a\"]"),
            ("field_mask", "FieldMask", "\"a.b,c\"", "\"a.b,c\""),
        ] {
            let desc = well_known(import, ty);
            let message = message_from_json(&desc, json).unwrap_or_else(|e| panic!("{ty}: {e}"));
            let back_message =
                DynamicMessage::decode(desc, message.encode_to_vec().as_slice()).expect("decodes");
            assert_eq!(message_to_json(&back_message), back, "{ty}");
        }
    }

    #[test]
    fn an_invalid_well_known_value_is_refused() {
        for (import, ty, json) in [
            ("timestamp", "Timestamp", "\"later\""),
            ("duration", "Duration", "1"),
            ("wrappers", "BoolValue", "\"yes\""),
            ("struct", "ListValue", "{}"),
            ("field_mask", "FieldMask", "[\"a\"]"),
        ] {
            assert!(
                message_from_json(&well_known(import, ty), json).is_err(),
                "{ty}"
            );
        }
        let e = message_from_json(&well_known("struct", "Struct"), "[1]").expect_err("array");
        assert_eq!(e, "the message must be a JSON object");
    }

    #[test]
    fn text_after_the_object_is_refused() {
        assert!(message_from_json(&input(), "{} x").is_err());
    }
}
