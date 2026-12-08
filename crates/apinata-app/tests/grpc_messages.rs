//! The app's gRPC message list operations write the reference's bytes, and the whole-list and
//! protobuf edits reach their files through the actor.

use crate::support;

use apinata_app::command::{Command, Edit, Field, Target};
use apinata_app::grpc_messages as ops;
use apinata_core::{GrpcMessage, ImportPath, ProtobufConfig, RequestFile};
use gpui_kit::TestAppContext;
use std::path::{Path, PathBuf};
use support::*;

const PLAIN: &str = "info:\n  name: Plain\n  type: grpc\n  seq: 2\n\ngrpc:\n  url: localhost:50051\n  method: /pkg.Service/Call\n  methodType: unary\n  message: '{\"a\": 1}'\n";

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../apinata-core/tests/fixtures/reference/2026-12-07-grpc-parity")
}

// The bytes saved after `app` rewrites the messages of the normalised `fixture`.
fn written(fixture: &str, app: impl FnOnce(&[GrpcMessage]) -> Vec<GrpcMessage>) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("g.yml");
    std::fs::copy(corpus().join("normalized").join(fixture), &path).unwrap();
    let mut r = RequestFile::load(&path).unwrap();
    let next = app(&r.grpc_messages());
    r.set_grpc_messages(&next).unwrap();
    r.save().unwrap();
    std::fs::read_to_string(&path).unwrap()
}

fn expected(id: &str) -> String {
    std::fs::read_to_string(corpus().join("expected").join(format!("{id}.yml"))).unwrap()
}

#[test]
fn list_operations_write_the_reference_bytes() {
    let added = written("reference/grpc.yml", |l| {
        let next = ops::add(l);
        ops::set_text(&next, next.len() - 1, "{\"a\": 1}")
    });
    assert_eq!(added, expected("grpc-message-add"));
    let edited = written("reference/body-grpc.yml", |l| {
        ops::set_text(l, 0, "{\n  \"id\": 2\n}")
    });
    assert_eq!(edited, expected("grpc-message-edit"));
    let untitled = written("synthetic/grpc-full.yml", |l| ops::rename(l, 0, " \t"));
    assert_eq!(untitled, expected("grpc-message-untitled"));
    let emptied = written("reference/metadata.yml", |l| ops::remove(l, 0));
    assert_eq!(emptied, expected("grpc-message-remove-all"));
}

#[test]
fn list_operations_keep_titles_and_ignore_a_bad_index() {
    let two = vec![
        GrpcMessage::new("first", "{}"),
        GrpcMessage::new("second", ""),
    ];
    assert_eq!(ops::add(&two)[2], GrpcMessage::new("message 3", "{}"));
    assert_eq!(ops::rename(&two, 1, " spaced ")[1].title, " spaced ");
    assert_eq!(ops::rename(&two, 1, "")[1].title, "message 2");
    assert_eq!(ops::remove(&two, 5), two);
    assert_eq!(ops::set_text(&two, 5, "x"), two);
    assert_eq!(ops::remove(&two, 0), vec![GrpcMessage::new("second", "")]);
}

#[test]
fn the_edits_name_their_fields() {
    assert_eq!(Edit::GrpcMessages(Vec::new()).field(), Field::GrpcMessages);
    assert_eq!(
        Edit::Protobuf(ProtobufConfig::default()).field(),
        Field::Protobuf
    );
}

#[gpui_kit::test]
fn a_messages_edit_reaches_the_view_and_saves_as_a_list(cx: &mut TestAppContext) {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("g.yml", PLAIN)]);
    let model = open(cx, &dir);
    let messages = |cx: &mut TestAppContext| {
        let view = snap(cx, &model).content.requests[&ip("g.yml")].clone();
        view.grpc.clone().expect("a gRPC view").messages
    };
    assert_eq!(messages(cx), [GrpcMessage::new("message 1", "{\"a\": 1}")]);
    let next = ops::rename(&messages(cx), 0, "hello");
    send(
        cx,
        &model,
        Command::Edit {
            target: Target::Request(ip("g.yml")),
            edit: Edit::GrpcMessages(next.clone()),
        },
    );
    cx.run_until_parked();
    assert_eq!(messages(cx), next);
    send(cx, &model, Command::Save(Target::Request(ip("g.yml"))));
    cx.run_until_parked();
    let text = std::fs::read_to_string(dir.path().join("g.yml")).unwrap();
    assert!(
        text.contains("  message:\n    - title: hello\n      message: '{\"a\": 1}'\n"),
        "{text}"
    );
}

#[gpui_kit::test]
fn a_protobuf_edit_is_dirty_until_saved(cx: &mut TestAppContext) {
    let dir = write_tree(&[("opencollection.yml", ROOT)]);
    let model = open(cx, &dir);
    let shown = |cx: &mut TestAppContext| snap(cx, &model).content.collection.protobuf.clone();
    assert_eq!(shown(cx), Some(ProtobufConfig::default()));
    let config = ProtobufConfig::new(
        vec!["protos/a.proto".to_owned()],
        vec![ImportPath::new("vendor", false)],
    );
    send(
        cx,
        &model,
        Command::Edit {
            target: Target::Collection,
            edit: Edit::Protobuf(config.clone()),
        },
    );
    cx.run_until_parked();
    assert!(snap(cx, &model).content.collection.dirty);
    assert_eq!(shown(cx), Some(config));
    send(cx, &model, Command::Save(Target::Collection));
    cx.run_until_parked();
    let text = std::fs::read_to_string(dir.path().join("opencollection.yml")).unwrap();
    assert!(
        text.contains("config:\n  protobuf:\n    protoFiles:\n      - type: file\n        path: protos/a.proto\n    importPaths:\n      - path: vendor\n        disabled: true\n"),
        "{text}"
    );
}
