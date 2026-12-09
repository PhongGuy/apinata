//! gRPC files load as `RequestKind::Grpc` requests, save the reference bytes, keep their
//! metadata as the request's headers, route as requests and are never prepared as HTTP.

use crate::grpc_corpus::{cases, expected, normalized, source};
use crate::tree_support;
use crate::websocket_corpus::staged;

use apinata_core::{
    ChangeKind, ContextOptions, ItemKind, ItemPath, RequestFile, RequestKind, ResolveError,
    VarContext, prepare,
};
use std::fs;
use tree_support::{ROOT, ip, open, reload};

const BARE: &str = "info:\n  name: Bare\n  type: grpc\n  seq: 2\n";

#[test]
fn the_kind_has_its_name_and_counts_as_a_session_not_a_socket() {
    assert_eq!(RequestKind::Grpc.label(), "gRPC");
    assert!(RequestKind::Grpc.is_session());
    assert!(!RequestKind::Grpc.is_socket());
}

#[test]
fn every_source_loads_as_grpc_and_a_clean_save_keeps_its_bytes() {
    for case in cases() {
        let Some(rel) = case.fixture else { continue };
        for text in [source(&rel), normalized(&rel)] {
            let (_dir, path) = staged(&text);
            let mut r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{rel}: {e:?}"));
            assert_eq!((r.kind(), r.method()), (RequestKind::Grpc, "gRPC"), "{rel}");
            assert!(!r.is_dirty(), "{rel}");
            r.save().expect("saves");
            assert_eq!(fs::read_to_string(&path).unwrap(), text, "{rel}");
        }
    }
}

#[test]
fn a_rename_writes_the_reference_bytes_for_every_source() {
    let mut ran = 0;
    for case in cases()
        .into_iter()
        .filter(|c| c.id.starts_with("grpc-name-"))
    {
        let rel = case.fixture.expect("a fixture");
        let (_dir, path) = staged(&normalized(&rel));
        let mut r = RequestFile::load(&path).expect("loads");
        r.set_name("renamed");
        r.save().expect("saves");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            expected(&case.id),
            "{}",
            case.id
        );
        ran += 1;
    }
    assert_eq!(ran, 6);
}

#[test]
fn metadata_rows_are_the_requests_headers() {
    let (_dir, path) = staged(&normalized("reference/metadata.yml"));
    let r = RequestFile::load(&path).expect("loads");
    let rows: Vec<(String, String, bool)> = r
        .headers()
        .into_iter()
        .map(|h| (h.name, h.value, h.enabled))
        .collect();
    let row = |n: &str, v: &str, on: bool| (n.to_owned(), v.to_owned(), on);
    assert_eq!(
        rows,
        [
            row("caller", "me", true),
            row("disabled", "x", false),
            row("extra", "y", true)
        ]
    );
    assert_eq!(r.headers()[0].description.as_deref(), Some("who calls"));
}

#[test]
fn a_file_without_a_grpc_key_is_an_empty_request() {
    let (_dir, path) = staged(BARE);
    let r = RequestFile::load(&path).expect("loads");
    assert_eq!(
        (r.kind(), r.url(), r.method()),
        (RequestKind::Grpc, "", "gRPC")
    );
    assert!(r.headers().is_empty());
}

#[test]
fn a_grpc_value_that_is_not_a_mapping_is_refused() {
    let (_dir, path) = staged(&format!("{BARE}grpc: 3\n"));
    let e = RequestFile::load(&path).expect_err("refused");
    assert!(e.message().contains("no `grpc` mapping"), "{}", e.message());
}

#[test]
fn an_unknown_type_names_grpc_among_the_supported() {
    let (_dir, path) = staged("info:\n  name: s\n  type: soap\n");
    let e = RequestFile::load(&path).expect_err("refused");
    assert_eq!(
        e.message(),
        "unsupported request type `soap`, only `http`, `graphql`, `websocket`, `socketio`, `mcp` and `grpc` are supported"
    );
}

#[test]
fn a_new_grpc_request_has_the_reference_template_bytes() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT)]);
    let made = c
        .create_request_of_kind(&ItemPath::root(), "Greeter", RequestKind::Grpc)
        .expect("creates");
    assert_eq!(made, ip("Greeter.yml"));
    assert_eq!(
        fs::read_to_string(dir.path().join("Greeter.yml")).unwrap(),
        expected("grpc-new").replace("name: New gRPC\n", "name: Greeter\n")
    );
    assert_eq!(
        c.request(&made).map(RequestFile::kind),
        Some(RequestKind::Grpc)
    );
}

#[test]
fn the_walk_paste_reload_and_adopt_make_requests_not_opaque_items() {
    let reference = normalized("reference/grpc.yml");
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("rpc.yml", BARE)]);
    assert_eq!(
        c.request(&ip("rpc.yml")).map(RequestFile::kind),
        Some(RequestKind::Grpc)
    );
    assert!(c.opaque_item(&ip("rpc.yml")).is_none());
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());

    let source = c.paste_source(&ip("rpc.yml")).expect("source");
    let pasted = c.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(
        c.request(&pasted).map(RequestFile::kind),
        Some(RequestKind::Grpc)
    );
    assert!(c.opaque_item(&pasted).is_none());

    fs::write(dir.path().join("late.yml"), &reference).unwrap();
    assert_eq!(
        reload(&dir, &mut c, "late.yml"),
        [("late.yml".to_owned(), ChangeKind::Added, ItemKind::Request)]
    );

    let copy = reference.replace("localhost:50051", "localhost:50052");
    c.adopt_conflict_copy(&ip("late.yml"), copy.as_bytes())
        .expect("adopts");
    let r = c.request(&ip("late.yml")).expect("request");
    assert!(r.is_dirty());
    assert_eq!(r.url(), "grpc://localhost:50052");
}

#[test]
fn a_grpc_request_is_never_prepared_as_http() {
    let (_cdir, c) = open(&[("opencollection.yml", ROOT)]);
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let (_dir, path) = staged(&normalized("synthetic/grpc-full.yml"));
    let r = RequestFile::load(&path).expect("loads");
    let e = prepare(&r, &ctx).expect_err("refused");
    assert!(
        matches!(
            e,
            ResolveError::UnsupportedKind {
                kind: RequestKind::Grpc,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "gRPC requests cannot be sent as HTTP requests"
    );
}

#[test]
fn a_message_that_is_neither_text_nor_a_list_is_refused() {
    for value in ["\n    name: keep me", " 42", " true"] {
        let text = format!("{BARE}grpc:\n  url: localhost:50051\n  message:{value}\n");
        let (_dir, path) = staged(&text);
        let e = RequestFile::load(&path).expect_err(value);
        assert!(
            e.message()
                .contains("`grpc.message` must be text or a list of messages"),
            "{value}: {}",
            e.message()
        );
    }
}

#[test]
fn a_null_or_blank_message_still_loads_as_no_messages() {
    for value in ["", " null", " ''"] {
        let text = format!("{BARE}grpc:\n  url: localhost:50051\n  message:{value}\n");
        let (_dir, path) = staged(&text);
        let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{value}: {e:?}"));
        assert!(r.grpc_messages().is_empty(), "{value}");
    }
}

#[test]
fn a_message_entry_that_is_not_a_mapping_is_refused() {
    for entry in ["hello", "3", "[a, b]"] {
        let text = format!(
            "{BARE}grpc:\n  url: localhost:50051\n  message:\n    - title: a\n      message: '{{}}'\n    - {entry}\n"
        );
        let (_dir, path) = staged(&text);
        let e = RequestFile::load(&path).expect_err(entry);
        assert!(
            e.message()
                .contains("every `grpc.message` entry must be a message mapping"),
            "{entry}: {}",
            e.message()
        );
    }
}

/// Load `text` and assert it is refused with an error naming `needle`.
fn assert_refused(text: &str, needle: &str) {
    let (_dir, path) = staged(text);
    let e = RequestFile::load(&path).expect_err(needle);
    assert!(e.message().contains(needle), "{needle}: {}", e.message());
}

#[test]
fn an_entry_whose_message_is_a_list_or_mapping_is_refused() {
    for inner in ["{x: 1}", "[1, 2]"] {
        let text = format!(
            "{BARE}grpc:\n  url: localhost:50051\n  message:\n    - title: a\n      message: {inner}\n"
        );
        assert_refused(
            &text,
            "`grpc.message` entry 1: `message` must be text, not a list or mapping",
        );
    }
}

#[test]
fn an_entry_title_that_is_a_list_or_mapping_is_refused() {
    for title in ["[a]", "{x: 1}"] {
        let text = format!(
            "{BARE}grpc:\n  url: localhost:50051\n  message:\n    - title: {title}\n      message: '{{}}'\n"
        );
        assert_refused(
            &text,
            "`grpc.message` entry 1: `title` must be text, not a list or mapping",
        );
    }
}

#[test]
fn scalar_titles_and_messages_read_as_their_javascript_text() {
    let text = format!(
        "{BARE}grpc:\n  url: localhost:50051\n  message:\n    - title: 2024\n      message: 1.0\n    - title: b\n      message: '{{}}'\n"
    );
    let (_dir, path) = staged(&text);
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(
        r.grpc_messages()[0],
        apinata_core::GrpcMessage::new("2024", "1")
    );
    let mut messages = r.grpc_messages();
    messages[1] = apinata_core::GrpcMessage::new("b", "{\"y\": 2}");
    r.set_grpc_messages(&messages).unwrap();
    r.save().unwrap();
    let saved = RequestFile::load(&path).expect("reloads");
    assert_eq!(
        saved.grpc_messages()[0],
        apinata_core::GrpcMessage::new("2024", "1")
    );
}
