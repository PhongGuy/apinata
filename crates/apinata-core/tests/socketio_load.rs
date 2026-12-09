//! Socket.IO files load as `RequestKind::SocketIo` requests in a fixed key order, keep keys
//! Apinata does not model, route as requests, and are never prepared as HTTP.

use crate::tree_support;
use crate::websocket_corpus::staged;

use apinata_core::{
    AuthSpec, ChangeKind, ContextOptions, ItemKind, ItemPath, KeyValue, RequestFile, RequestKind,
    ResolveError, VarContext, prepare,
};
use std::fs;
use tree_support::{ROOT, ip, open, reload};

/// Every modelled key in the writer's order, an unknown `extra` under `socketio` and an
/// unknown top-level `future`.
const FULL: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: http://localhost:3000\n  path: /socket.io/\n  namespace: /chat\n  headers:\n    - name: x-client\n      value: apinata\n  auth:\n    type: bearer\n    token: \"{{token}}\"\n  connectAuth: '{\"token\": \"{{token}}\"}'\n  message:\n    - title: hello\n      selected: true\n      event: chat message\n      args: '[\"hi\", {\"room\": 1}]'\n      ack: true\n  extra: kept\n\nsettings:\n  timeout: 10000\n  ackTimeout: 5000\nfuture:\n  key: kept too\n";
const BARE: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 2\n";
const SPARSE: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: http://localhost:3000\n  namespace: /chat\n  message:\n    - title: hello\n      selected: true\n      event: hi\n      args: \"[]\"\n      ack: false\n";

#[test]
fn the_kind_has_its_name_and_counts_as_a_socket() {
    assert_eq!(RequestKind::SocketIo.label(), "Socket.IO");
    assert!(RequestKind::SocketIo.is_socket());
    assert!(RequestKind::Websocket.is_socket());
    assert!(!RequestKind::Http.is_socket());
    assert!(!RequestKind::Graphql.is_socket());
}

#[test]
fn a_full_file_loads_and_a_rename_rewrites_only_the_name() {
    let (_dir, path) = staged(FULL);
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.kind(), RequestKind::SocketIo);
    assert_eq!(
        (r.name(), r.url(), r.method()),
        ("Chat", "http://localhost:3000", "SIO")
    );
    assert!(!r.is_dirty());
    r.set_name("Chat 2");
    r.save().expect("saves");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        FULL.replace("name: Chat\n", "name: Chat 2\n")
    );
}

#[test]
fn a_file_without_a_socketio_key_is_an_empty_request() {
    let (_dir, path) = staged(BARE);
    let r = RequestFile::load(&path).expect("loads");
    assert_eq!((r.kind(), r.url()), (RequestKind::SocketIo, ""));
}

#[test]
fn a_socketio_value_that_is_not_a_mapping_is_refused() {
    let (_dir, path) = staged(&format!("{BARE}socketio: 3\n"));
    let e = RequestFile::load(&path).expect_err("refused");
    assert!(
        e.message().contains("no `socketio` mapping"),
        "{}",
        e.message()
    );
}

#[test]
fn a_message_that_is_a_scalar_is_refused() {
    for value in ["hello", "3", "true"] {
        let text = format!("{BARE}socketio:\n  url: http://localhost:3000\n  message: {value}\n");
        let (_dir, path) = staged(&text);
        let e = RequestFile::load(&path).expect_err(value);
        assert!(
            e.message()
                .contains("`socketio.message` must be a list of events"),
            "{value}: {}",
            e.message()
        );
    }
}

#[test]
fn an_event_entry_that_is_not_a_mapping_is_refused() {
    for entry in ["hello", "3", "[a, b]"] {
        let text = format!(
            "{BARE}socketio:\n  url: http://localhost:3000\n  message:\n    - title: a\n      event: ping\n    - {entry}\n"
        );
        let (_dir, path) = staged(&text);
        let e = RequestFile::load(&path).expect_err(entry);
        assert!(
            e.message()
                .contains("every `socketio.message` entry must be an event mapping"),
            "{entry}: {}",
            e.message()
        );
    }
}

#[test]
fn an_unknown_type_names_socketio_among_the_supported() {
    let (_dir, path) = staged("info:\n  name: g\n  type: soap\n");
    let e = RequestFile::load(&path).expect_err("refused");
    assert_eq!(
        e.message(),
        "unsupported request type `soap`, only `http`, `graphql`, `websocket`, `socketio`, `mcp` and `grpc` are supported"
    );
}

#[test]
fn shared_edits_land_in_the_socketio_key_order() {
    let (_dir, path) = staged(SPARSE);
    let mut r = RequestFile::load(&path).expect("loads");
    r.set_auth(AuthSpec::Inherit);
    r.set_headers(vec![KeyValue::new("x-client", "apinata")])
        .expect("headers");
    r.save().expect("saves");
    let want = SPARSE.replace(
        "  namespace: /chat\n",
        "  namespace: /chat\n  headers:\n    - name: x-client\n      value: apinata\n  auth: inherit\n",
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), want);
}

#[test]
fn a_new_socketio_request_has_the_template_bytes() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT)]);
    let made = c
        .create_request_of_kind(&ItemPath::root(), "Chat", RequestKind::SocketIo)
        .expect("creates");
    assert_eq!(made, ip("Chat.yml"));
    assert_eq!(
        fs::read_to_string(dir.path().join("Chat.yml")).unwrap(),
        "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: \"\"\n  auth: inherit\n"
    );
    assert_eq!(
        c.request(&made).map(RequestFile::kind),
        Some(RequestKind::SocketIo)
    );
}

#[test]
fn the_walk_paste_reload_and_adopt_make_requests_not_opaque_items() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("sio.yml", BARE)]);
    assert_eq!(
        c.request(&ip("sio.yml")).map(RequestFile::kind),
        Some(RequestKind::SocketIo)
    );
    assert!(c.opaque_item(&ip("sio.yml")).is_none());
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());

    let source = c.paste_source(&ip("sio.yml")).expect("source");
    let pasted = c.paste(&ItemPath::root(), &source).expect("pastes");
    assert_eq!(
        c.request(&pasted).map(RequestFile::kind),
        Some(RequestKind::SocketIo)
    );
    assert!(c.opaque_item(&pasted).is_none());

    fs::write(dir.path().join("late.yml"), SPARSE).unwrap();
    assert_eq!(
        reload(&dir, &mut c, "late.yml"),
        [("late.yml".to_owned(), ChangeKind::Added, ItemKind::Request)]
    );

    let copy = SPARSE.replace("localhost:3000", "localhost:4000");
    c.adopt_conflict_copy(&ip("late.yml"), copy.as_bytes())
        .expect("adopts");
    let r = c.request(&ip("late.yml")).expect("request");
    assert!(r.is_dirty());
    assert_eq!(r.url(), "http://localhost:4000");
}

#[test]
fn a_socketio_request_is_never_prepared_as_http() {
    let (_cdir, c) = open(&[("opencollection.yml", ROOT)]);
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let (_dir, path) = staged(FULL);
    let r = RequestFile::load(&path).expect("loads");
    let e = prepare(&r, &ctx).expect_err("refused");
    assert!(
        matches!(
            e,
            ResolveError::UnsupportedKind {
                kind: RequestKind::SocketIo,
                ..
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "Socket.IO requests cannot be sent as HTTP requests"
    );
}

/// One event whose `field` is written as the YAML `value`, after an ordinary event.
fn with_field(field: &str, value: &str) -> String {
    let mut fields = vec![
        ("title", "a".to_owned()),
        ("event", "ping".to_owned()),
        ("args", "\"[]\"".to_owned()),
    ];
    for (key, v) in &mut fields {
        if *key == field {
            *v = value.to_owned();
        }
    }
    let entry: String = fields
        .iter()
        .enumerate()
        .map(|(i, (k, v))| format!("{}{k}: {v}\n", if i == 0 { "    - " } else { "      " }))
        .collect();
    format!(
        "{BARE}socketio:\n  url: http://localhost:3000\n  message:\n    - title: first\n      event: hi\n      args: \"[]\"\n{entry}"
    )
}

#[test]
fn args_that_are_not_text_read_as_json_text() {
    let cases = [
        ("[1]", "[1]"),
        (
            "\n        - hi\n        - 2\n        - room: 1",
            r#"["hi",2,{"room":1}]"#,
        ),
        ("{room: 1}", r#"{"room":1}"#),
        ("1", "1"),
        ("true", "true"),
    ];
    for (written, read) in cases {
        let (_dir, path) = staged(&with_field("args", written));
        let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{written}: {e:?}"));
        assert_eq!(r.sio_messages()[1].args, read, "{written}");
    }
}

#[test]
fn a_title_or_event_that_is_a_number_or_flag_reads_as_its_text() {
    for field in ["title", "event"] {
        for (written, read) in [("5", "5"), ("true", "true")] {
            let (_dir, path) = staged(&with_field(field, written));
            let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{written}: {e:?}"));
            let m = &r.sio_messages()[1];
            let got = if field == "title" { &m.title } else { &m.event };
            assert_eq!(got, read, "{field}: {written}");
        }
    }
}

#[test]
fn editing_another_event_keeps_values_that_are_not_text() {
    let text = with_field("args", "[1]").replace("event: ping", "event: 5");
    let (_dir, path) = staged(&text);
    let mut r = RequestFile::load(&path).expect("loads");
    let mut messages = r.sio_messages();
    messages[0].title = "renamed".to_owned();
    r.set_sio_messages(&messages).expect("edits");
    r.save().expect("saves");
    let again = RequestFile::load(&path).expect("reloads");
    let kept = &again.sio_messages()[1];
    assert_eq!((kept.event.as_str(), kept.args.as_str()), ("5", "[1]"));
}

#[test]
fn a_clean_save_keeps_values_that_are_not_text_byte_for_byte() {
    let text = with_field("args", "\n        - hi\n        - 2").replace("event: ping", "event: 5");
    let (_dir, path) = staged(&text);
    let mut r = RequestFile::load(&path).expect("loads");
    assert!(!r.is_dirty());
    r.save().expect("saves");
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn a_title_or_event_that_is_a_list_or_mapping_is_refused() {
    for field in ["title", "event"] {
        for value in ["[a, b]", "{a: 1}"] {
            let (_dir, path) = staged(&with_field(field, value));
            let e = RequestFile::load(&path).expect_err(value);
            assert!(
                e.message()
                    .contains(&format!("every Socket.IO event's `{field}` must be text")),
                "{field}: {value}: {}",
                e.message()
            );
        }
    }
}

#[test]
fn args_that_have_no_json_form_are_refused() {
    let (_dir, path) = staged(&with_field("args", "{[a]: 1}"));
    let e = RequestFile::load(&path).expect_err("refused");
    assert!(
        e.message()
            .contains("every Socket.IO event's `args` must be text or a JSON value"),
        "{}",
        e.message()
    );
}

/// Load `text` and assert it is refused with an error naming `needle`.
fn assert_refused(text: &str, needle: &str) {
    let (_dir, path) = staged(text);
    let e = RequestFile::load(&path).expect_err(needle);
    assert!(e.message().contains(needle), "{needle}: {}", e.message());
}

#[test]
fn an_entry_flag_that_is_a_list_or_mapping_is_refused() {
    for field in ["selected", "ack"] {
        for value in ["[true]", "{x: 1}"] {
            let text = format!(
                "{BARE}socketio:\n  url: http://localhost:3000\n  message:\n    - title: a\n      {field}: {value}\n"
            );
            assert_refused(
                &text,
                &format!("`socketio.message` entry 1: `{field}` must be true or false"),
            );
        }
    }
}

#[test]
fn scalar_flags_read_by_javascript_truthiness() {
    for (value, expected) in [("yes", true), ("1", true), ("0", false), ("''", false)] {
        let text = format!(
            "{BARE}socketio:\n  url: http://localhost:3000\n  message:\n    - title: a\n      selected: {value}\n      ack: {value}\n"
        );
        let (_dir, path) = staged(&text);
        let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{value}: {e:?}"));
        let m = &r.sio_messages()[0];
        assert_eq!((m.selected, m.ack), (expected, expected), "{value}");
    }
}

#[test]
fn args_written_as_a_list_or_mapping_read_as_json_text() {
    for (args, expected) in [
        (
            "\n        - hi\n        - 1.0\n        - room: 2",
            r#"["hi",1,{"room":2}]"#,
        ),
        (" {room: 2}", r#"{"room":2}"#),
    ] {
        let text = format!(
            "{BARE}socketio:\n  url: http://localhost:3000\n  message:\n    - title: a\n      args:{args}\n"
        );
        let (_dir, path) = staged(&text);
        let r = RequestFile::load(&path).unwrap_or_else(|e| panic!("{args}: {e:?}"));
        assert_eq!(r.sio_messages()[0].args, expected);
    }
}
