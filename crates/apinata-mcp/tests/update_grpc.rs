//! read_request shows a gRPC request's own section and update_request writes it as the app's
//! editors do, keeping a proto path inside the collection.

use crate::common;
use crate::session_echo::{GRPC_ODD, echo_of, refused, stamp, via_core};

use apinata_core::{GrpcMessage, GrpcMethodType};
use common::{ROOT, TestServer, request};
use serde_json::json;

const GRPC_FULL: &str = "info:\n  name: Greeter\n  type: grpc\n  seq: 3\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /pkg.Greeter/Hello\n  methodType: unary\n  protoFilePath: protos/a.proto\n  message:\n    - title: first\n      message: '{\"id\": 1}'\n  auth: inherit\n";
const GRPC_ABS: &str = "info:\n  name: Abs\n  type: grpc\n  seq: 4\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /pkg.Greeter/Hello\n  protoFilePath: /abs/a.proto\n  auth: inherit\n";

async fn start() -> TestServer {
    TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("rpc.yml", GRPC_FULL),
        ("odd.yml", GRPC_ODD),
        ("abs.yml", GRPC_ABS),
        ("get.yml", &request("Get", 9, "GET", "http://127.0.0.1:9/")),
    ])
    .await
}

#[tokio::test]
async fn a_grpc_read_shows_its_section_and_other_kinds_do_not() {
    let server = start().await;
    let doc = server.ok("read_request", json!({"path": "rpc.yml"})).await;
    assert_eq!(
        doc["grpc"],
        json!({"method": "/pkg.Greeter/Hello", "method_type": "unary",
               "proto_path": "protos/a.proto",
               "messages": [{"title": "first", "message": "{\"id\": 1}"}]})
    );
    let odd = server.ok("read_request", json!({"path": "odd.yml"})).await;
    assert_eq!(odd["grpc"]["method_type"], json!(null), "{odd}");
    assert_eq!(odd["grpc"]["proto_path"], json!(null), "{odd}");
    assert_eq!(odd["headers"][0]["name"], "x-trace");
    let http = server.ok("read_request", json!({"path": "get.yml"})).await;
    assert!(http.get("grpc").is_none(), "{http}");
}

#[tokio::test]
async fn every_part_is_written_as_core_writes_it() {
    let server = start().await;
    let section = json!({
        "method": "/pkg.Greeter/Chat",
        "method_type": "bidi-streaming",
        "proto_path": "protos/b.proto",
        "messages": [{"title": "one", "message": "{\"a\": 1}"},
                     {"title": "two", "message": "{\n  \"b\": 2\n}"}]
    });
    let saved = server
        .ok(
            "update_request",
            json!({"path": "rpc.yml", "grpc": section}),
        )
        .await;
    assert_eq!(saved["grpc"], section);
    let expected = via_core(GRPC_FULL, |r| {
        r.set_grpc_method("/pkg.Greeter/Chat").expect("method");
        r.set_grpc_method_type(Some(GrpcMethodType::BidiStreaming))
            .expect("type");
        r.set_grpc_proto_path(Some("protos/b.proto"))
            .expect("proto");
        let messages = [
            GrpcMessage::new("one", "{\"a\": 1}"),
            GrpcMessage::new("two", "{\n  \"b\": 2\n}"),
        ];
        r.set_grpc_messages(&messages).expect("messages");
    });
    assert_eq!(stamp(&server, "rpc.yml").0, expected);
}

#[tokio::test]
async fn a_method_type_change_leaves_the_messages_alone_and_null_clears_what_is_set() {
    let server = start().await;
    let mut doc = echo_of(&server, "rpc.yml").await;
    doc["grpc"]["method_type"] = json!("client-streaming");
    server.ok("update_request", doc).await;
    let streamed = via_core(GRPC_FULL, |r| {
        r.set_grpc_method_type(Some(GrpcMethodType::ClientStreaming))
            .expect("type");
    });
    assert_eq!(stamp(&server, "rpc.yml").0, streamed);

    let mut doc = echo_of(&server, "rpc.yml").await;
    doc["grpc"]["method_type"] = json!(null);
    doc["grpc"]["proto_path"] = json!(null);
    let saved = server.ok("update_request", doc).await;
    assert_eq!(saved["grpc"]["method_type"], json!(null));
    assert_eq!(saved["grpc"]["proto_path"], json!(null));
    let cleared = via_core(GRPC_FULL, |r| {
        r.set_grpc_method_type(None).expect("type");
        r.set_grpc_proto_path(None).expect("proto");
    });
    assert_eq!(stamp(&server, "rpc.yml").0, cleared);
}

#[tokio::test]
async fn a_section_without_a_nullable_key_is_refused_and_writes_nothing() {
    let server = start().await;
    let before = stamp(&server, "rpc.yml");
    for key in ["method_type", "proto_path"] {
        let mut doc = echo_of(&server, "rpc.yml").await;
        let section = doc["grpc"].as_object_mut().expect("a section");
        section.remove(key);
        assert!(refused(&server, "update_request", doc).await, "{key}");
    }
    assert_eq!(stamp(&server, "rpc.yml"), before);
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "update_request")
        .expect("listed");
    // The schema's required list is written by hand; hold it to every key of the section.
    let doc = &tool.input_schema["$defs"]["GrpcDoc"];
    let mut required: Vec<&str> = (doc["required"].as_array().expect("required").iter())
        .filter_map(|name| name.as_str())
        .collect();
    required.sort_unstable();
    let mut keys: Vec<&str> = (doc["properties"].as_object().expect("properties").keys())
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(required, keys);
    assert!(required.contains(&"method_type") && required.contains(&"proto_path"));
}

#[tokio::test]
async fn an_echoed_grpc_read_writes_nothing() {
    let server = start().await;
    // A plain string is one saved message, as older files write it.
    let text = "info:\n  name: Text\n  type: grpc\n  seq: 5\n\ngrpc:\n  url: 127.0.0.1:9\n  method: /pkg.Greeter/Hello\n  message: '{\"a\": 1}'\n  auth: inherit\n";
    server.write("text.yml", text);
    for rel in ["rpc.yml", "odd.yml", "abs.yml", "text.yml"] {
        let before = stamp(&server, rel);
        let doc = echo_of(&server, rel).await;
        assert!(doc["grpc"].is_object(), "{doc}");
        server.ok("update_request", doc).await;
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn an_escaping_proto_path_is_refused_and_nothing_else_is_written() {
    let server = start().await;
    for rel in ["rpc.yml", "abs.yml"] {
        let before = stamp(&server, rel);
        for outside in [
            "/etc/passwd",
            "../secrets.proto",
            "protos/../../x.proto",
            "./../x.proto",
            "C:\\protos\\a.proto",
            "C:/protos/a.proto",
            "\\\\server\\share\\a.proto",
            "\\protos\\a.proto",
            "..\\secrets.proto",
            "protos\\..\\..\\x.proto",
        ] {
            let mut doc = echo_of(&server, rel).await;
            doc["name"] = json!("Renamed");
            doc["grpc"]["method"] = json!("/pkg.Other/Call");
            doc["grpc"]["proto_path"] = json!(outside);
            let err = server.err("update_request", doc).await;
            assert!(
                err.contains("`proto_path` must be a relative path inside the collection"),
                "{rel} {outside}: {err}"
            );
        }
        assert_eq!(stamp(&server, rel), before, "{rel}");
    }
}

#[tokio::test]
async fn an_unchanged_absolute_proto_path_still_takes_other_edits() {
    let server = start().await;
    let mut doc = echo_of(&server, "abs.yml").await;
    assert_eq!(doc["grpc"]["proto_path"], "/abs/a.proto");
    doc["grpc"]["method"] = json!("/pkg.Other/Call");
    let saved = server.ok("update_request", doc).await;
    assert_eq!(saved["grpc"]["proto_path"], "/abs/a.proto");
    let expected = via_core(GRPC_ABS, |r| {
        r.set_grpc_method("/pkg.Other/Call").expect("method")
    });
    assert_eq!(stamp(&server, "abs.yml").0, expected);
}

#[tokio::test]
async fn a_bad_method_type_or_a_grpc_section_on_another_kind_is_refused() {
    let server = start().await;
    let before = stamp(&server, "rpc.yml");
    let mut doc = echo_of(&server, "rpc.yml").await;
    doc["grpc"]["method_type"] = json!("duplex");
    assert!(refused(&server, "update_request", doc).await);
    assert_eq!(stamp(&server, "rpc.yml"), before);

    let section = echo_of(&server, "rpc.yml").await["grpc"].clone();
    let before = stamp(&server, "get.yml");
    let err = server
        .err(
            "update_request",
            json!({"path": "get.yml", "name": "Renamed", "grpc": section}),
        )
        .await;
    assert!(
        err.contains("`grpc` cannot be set on HTTP requests"),
        "{err}"
    );
    assert_eq!(stamp(&server, "get.yml"), before);
}

#[tokio::test]
async fn an_unknown_key_in_the_section_is_refused_and_writes_nothing() {
    let server = start().await;
    let before = stamp(&server, "rpc.yml");
    let mut in_section = echo_of(&server, "rpc.yml").await;
    in_section["name"] = json!("Renamed");
    in_section["grpc"]["deadline_ms"] = json!(5);
    let mut in_message = echo_of(&server, "rpc.yml").await;
    in_message["name"] = json!("Renamed");
    in_message["grpc"]["messages"][0]["selected"] = json!(true);
    for (what, doc) in [("section", in_section), ("message", in_message)] {
        assert!(refused(&server, "update_request", doc).await, "{what}");
    }
    assert_eq!(stamp(&server, "rpc.yml"), before);
}
