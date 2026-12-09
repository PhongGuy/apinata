//! WebSocket files load as `RequestKind::Websocket` requests, and nothing sends or converts
//! them as HTTP.

use crate::tree_support;
use crate::websocket_corpus::{expected, normalized, staged};

use apinata_core::{
    ContextOptions, ConvertError, ItemPath, RequestFile, RequestKind, ResolveError, VarContext,
    prepare,
};
use std::fs;
use tree_support::{ROOT, ip, open, request};

const FLAT: &str = "synthetic/ws-flat.yml";
const BARE: &str = "info:\n  name: Socket\n  type: websocket\n  seq: 2\n";

#[test]
fn kinds_have_their_display_names() {
    assert_eq!(RequestKind::Http.label(), "HTTP");
    assert_eq!(RequestKind::Graphql.label(), "GraphQL");
    assert_eq!(RequestKind::Websocket.label(), "WebSocket");
}

#[test]
fn a_websocket_file_loads_as_a_websocket_request_and_saves_nothing() {
    let (_dir, path) = staged(&normalized(FLAT));
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.kind(), RequestKind::Websocket);
    assert_eq!(
        (r.name(), r.url(), r.method()),
        ("echo flat", "{{wsHost}}/echo", "WS")
    );
    assert!(!r.is_dirty());
    r.save().expect("saves");
    assert_eq!(fs::read_to_string(&path).unwrap(), normalized(FLAT));
}

#[test]
fn a_file_without_a_websocket_key_is_an_empty_websocket_request() {
    let (_dir, path) = staged(BARE);
    let r = RequestFile::load(&path).expect("loads like the reference parse");
    assert_eq!((r.kind(), r.url()), (RequestKind::Websocket, ""));
}

#[test]
fn a_websocket_value_that_is_not_a_mapping_is_refused() {
    let (_dir, path) = staged(&format!("{BARE}websocket: 3\n"));
    let e = RequestFile::load(&path).expect_err("refused");
    assert!(
        e.message().contains("no `websocket` mapping"),
        "{}",
        e.message()
    );
}

#[test]
fn an_unknown_type_names_websocket_among_the_supported() {
    let (_dir, path) = staged("info:\n  name: g\n  type: soap\n");
    let e = RequestFile::load(&path).expect_err("refused");
    assert_eq!(
        e.message(),
        "unsupported request type `soap`, only `http`, `graphql`, `websocket`, `socketio`, `mcp` and `grpc` are supported"
    );
}

#[test]
fn a_new_websocket_request_has_the_reference_bytes() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT)]);
    let made = c
        .create_request_of_kind(&ItemPath::root(), "New WebSocket", RequestKind::Websocket)
        .expect("creates");
    assert_eq!(made, ip("New WebSocket.yml"));
    assert_eq!(
        fs::read_to_string(dir.path().join("New WebSocket.yml")).unwrap(),
        expected("ws-new")
    );
    assert_eq!(
        c.request(&made).map(RequestFile::kind),
        Some(RequestKind::Websocket)
    );
}

#[test]
fn a_websocket_request_is_never_prepared_as_http() {
    let (_cdir, c) = open(&[("opencollection.yml", ROOT)]);
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let (_dir, path) = staged(&normalized(FLAT));
    let r = RequestFile::load(&path).expect("loads");
    let e = prepare(&r, &ctx).expect_err("refused");
    assert!(matches!(e, ResolveError::UnsupportedKind { .. }), "{e:?}");
    assert_eq!(
        e.to_string(),
        "WebSocket requests cannot be sent as HTTP requests"
    );
}

#[test]
fn converting_to_or_from_websocket_is_refused() {
    let (_dir, mut c) = open(&[("opencollection.yml", ROOT), ("a.yml", &request("a", 1))]);
    let ws = c
        .create_request_of_kind(&ItemPath::root(), "New WebSocket", RequestKind::Websocket)
        .expect("creates");
    for (item, to) in [
        (ws.clone(), RequestKind::Http),
        (ws.clone(), RequestKind::Graphql),
        (ip("a.yml"), RequestKind::Websocket),
    ] {
        let e = c.conversion_preview(&item, to).expect_err("refused");
        assert!(
            matches!(e, ConvertError::Unsupported { .. }),
            "{item}: {e:?}"
        );
    }
    let e = c.conversion_preview(&ws, RequestKind::Http).unwrap_err();
    assert_eq!(
        e.to_string(),
        "New WebSocket.yml: WebSocket and HTTP requests cannot be converted into each other"
    );
}

#[test]
fn a_message_entry_that_is_not_a_mapping_is_refused() {
    for entry in ["hello", "3", "[a, b]"] {
        let text = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: a\n      message:\n        type: text\n        data: hi\n    - {entry}\n"
        );
        let (_dir, path) = staged(&text);
        let e = RequestFile::load(&path).expect_err(entry);
        assert!(
            e.message()
                .contains("every `websocket.message` entry must be a message mapping"),
            "{entry}: {}",
            e.message()
        );
    }
}

#[test]
fn a_message_that_is_a_scalar_is_refused() {
    for value in ["hello", "42", "true"] {
        let text = format!("{BARE}websocket:\n  url: ws://localhost:1\n  message: {value}\n");
        let (_dir, path) = staged(&text);
        let e = RequestFile::load(&path).expect_err(value);
        assert!(
            e.message()
                .contains("`websocket.message` must be a message mapping or a list of them"),
            "{value}: {}",
            e.message()
        );
    }
}

#[test]
fn a_null_or_blank_message_still_loads_as_no_messages() {
    for value in ["", " null", " ''"] {
        let text = format!("{BARE}websocket:\n  url: ws://localhost:1\n  message:{value}\n");
        let (_dir, path) = staged(&text);
        let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{value}: {e:?}"));
        assert!(r.ws_messages().is_empty(), "{value}");
    }
}

/// Load `text` and assert it is refused with an error naming `needle`.
fn assert_refused(text: &str, needle: &str) {
    let (_dir, path) = staged(text);
    let e = RequestFile::load(&path).expect_err(needle);
    assert!(e.message().contains(needle), "{needle}: {}", e.message());
}

#[test]
fn an_entry_whose_message_is_not_a_body_mapping_is_refused() {
    for inner in ["hello", "3", "[a, b]"] {
        let text = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: a\n      message: {inner}\n"
        );
        assert_refused(
            &text,
            "`websocket.message` entry 1: `message` must be a mapping with `type` and `data`",
        );
    }
}

#[test]
fn an_entry_whose_message_is_null_or_blank_still_loads_as_an_empty_message() {
    for inner in ["", " null", " ''"] {
        let text = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: a\n      message:{inner}\n"
        );
        let (_dir, path) = staged(&text);
        let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{inner}: {e:?}"));
        assert_eq!(r.ws_messages()[0].data, "", "{inner}");
    }
}

#[test]
fn a_body_type_or_data_that_is_a_list_or_mapping_is_refused() {
    for (field, value) in [("type", "[a]"), ("data", "{x: 1}"), ("data", "[1, 2]")] {
        let other = if field == "type" {
            "data: hi"
        } else {
            "type: json"
        };
        let flat = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    {other}\n    {field}: {value}\n"
        );
        assert_refused(
            &flat,
            &format!("`websocket.message`: `{field}` must be text, not a list or mapping"),
        );
        let listed = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: a\n      message:\n        {other}\n        {field}: {value}\n"
        );
        assert_refused(
            &listed,
            &format!(
                "`websocket.message` entry 1: `message.{field}` must be text, not a list or mapping"
            ),
        );
    }
}

#[test]
fn an_entry_title_that_is_a_list_or_mapping_is_refused() {
    for title in ["[a]", "{x: 1}"] {
        let text = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: {title}\n      message:\n        type: text\n        data: hi\n"
        );
        assert_refused(
            &text,
            "`websocket.message` entry 1: `title` must be text, not a list or mapping",
        );
    }
}

#[test]
fn an_entry_selected_that_is_a_list_or_mapping_is_refused() {
    for selected in ["[true]", "{x: 1}"] {
        let text = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: a\n      selected: {selected}\n      message:\n        type: text\n        data: hi\n"
        );
        assert_refused(
            &text,
            "`websocket.message` entry 1: `selected` must be true or false",
        );
    }
}

#[test]
fn a_scalar_selected_reads_by_javascript_truthiness() {
    for (selected, expected) in [("yes", true), ("1", true), ("0", false), ("''", false)] {
        let text = format!(
            "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: a\n      selected: {selected}\n      message:\n        type: text\n        data: hi\n"
        );
        let (_dir, path) = staged(&text);
        let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{selected}: {e:?}"));
        assert_eq!(r.ws_messages()[0].selected, expected, "{selected}");
    }
}

#[test]
fn a_scalar_title_reads_as_its_text_and_survives_an_edit_of_another_message() {
    let text = format!(
        "{BARE}websocket:\n  url: ws://localhost:1\n  message:\n    - title: 2024\n      message:\n        type: text\n        data: hi\n    - title: b\n      message:\n        type: text\n        data: there\n"
    );
    let (_dir, path) = staged(&text);
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.ws_messages()[0].title, "2024");
    r.set_ws_message_data(1, "edited").unwrap();
    r.save().unwrap();
    let saved = RequestFile::load(&path).expect("reloads");
    assert_eq!(saved.ws_messages()[0].title, "2024");
    assert_eq!(saved.ws_messages()[0].data, "hi");
}
