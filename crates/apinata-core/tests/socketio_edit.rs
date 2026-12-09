//! The Socket.IO edit API writes in the fixed key order and never adds a key whose value equals
//! what the file already reads as.

use crate::websocket_corpus::staged;

use apinata_core::{EditError, RequestFile, RequestKind, SioMessage, SioSettings};
use std::fs;

const BASE: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: http://localhost:3000\n  auth: inherit\n";
const HTTP: &str =
    "info:\n  name: r\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://x.test/\n";

/// The bytes saved after `edit` on a copy of `text`.
fn edited(text: &str, edit: impl FnOnce(&mut RequestFile)) -> String {
    let (_dir, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    edit(&mut r);
    r.save().expect("saves");
    fs::read_to_string(&path).expect("read back")
}

fn loaded(text: &str) -> (tempfile::TempDir, RequestFile) {
    let (dir, path) = staged(text);
    (dir, RequestFile::load(&path).expect("loads"))
}

#[test]
fn an_item_without_the_keys_reads_the_defaults() {
    let (_d, r) = loaded(BASE);
    assert_eq!(r.sio_path(), "/socket.io/");
    assert_eq!(r.sio_namespace(), "/");
    assert_eq!(r.sio_connect_auth(), None);
    assert_eq!(r.sio_settings(), SioSettings::new(0, 10000));
    assert!(r.sio_messages().is_empty());
}

#[test]
fn writing_the_defaults_adds_nothing_and_leaves_the_file_clean() {
    let (_d, mut r) = loaded(BASE);
    r.set_sio_path("/socket.io/").expect("path");
    r.set_sio_namespace("/").expect("namespace");
    r.set_sio_connect_auth(None).expect("connect auth");
    r.set_sio_settings(SioSettings::new(0, 10000))
        .expect("settings");
    r.set_sio_messages(&[]).expect("messages");
    assert!(!r.is_dirty());
}

#[test]
fn path_and_namespace_land_between_the_url_and_the_auth() {
    let out = edited(BASE, |r| {
        r.set_sio_namespace("/chat").expect("namespace");
        r.set_sio_path("/io/").expect("path");
    });
    assert_eq!(
        out,
        BASE.replace(
            "  auth: inherit\n",
            "  path: /io/\n  namespace: /chat\n  auth: inherit\n"
        )
    );
    let (_d, r) = loaded(&out);
    assert_eq!(
        (r.sio_path(), r.sio_namespace()),
        ("/io/".to_owned(), "/chat".to_owned())
    );
}

#[test]
fn connect_auth_follows_the_auth_and_none_removes_it() {
    let text = "{\"token\": \"{{t}}\"}";
    let with = BASE.to_owned() + "  connectAuth: '{\"token\": \"{{t}}\"}'\n";
    assert_eq!(
        edited(BASE, |r| r.set_sio_connect_auth(Some(text)).expect("set")),
        with
    );
    let (_d, r) = loaded(&with);
    assert_eq!(r.sio_connect_auth().as_deref(), Some(text));
    assert_eq!(
        edited(&with, |r| r.set_sio_connect_auth(None).expect("clear")),
        BASE
    );
}

#[test]
fn settings_write_both_keys_and_keep_unknown_ones() {
    let out = edited(BASE, |r| {
        r.set_sio_settings(SioSettings::new(5000, 2000))
            .expect("settings")
    });
    assert_eq!(
        out,
        BASE.to_owned() + "\nsettings:\n  timeout: 5000\n  ackTimeout: 2000\n"
    );
    let with_extra =
        BASE.to_owned() + "\nsettings:\n  timeout: 1\n  ackTimeout: 2\n  future: kept\n";
    let out = edited(&with_extra, |r| {
        r.set_sio_settings(SioSettings::new(3, 4))
            .expect("settings")
    });
    assert_eq!(
        out,
        BASE.to_owned() + "\nsettings:\n  timeout: 3\n  ackTimeout: 4\n  future: kept\n"
    );
    let (_d, r) = loaded(&out);
    assert_eq!(r.sio_settings(), SioSettings::new(3, 4));
}

#[test]
fn changing_the_ack_timeout_alone_leaves_an_absent_timeout_absent() {
    let out = edited(BASE, |r| {
        r.set_sio_settings(SioSettings::new(0, 2500))
            .expect("settings")
    });
    assert_eq!(out, BASE.to_owned() + "\nsettings:\n  ackTimeout: 2500\n");
    let with_ack = BASE.to_owned() + "\nsettings:\n  ackTimeout: 1500\n";
    let out = edited(&with_ack, |r| {
        r.set_sio_settings(SioSettings::new(0, 2500))
            .expect("settings")
    });
    assert_eq!(out, BASE.to_owned() + "\nsettings:\n  ackTimeout: 2500\n");
}

// Undo sends the earlier settings back, so returning a key the file never had to its default
// must leave the file as it was.
#[test]
fn setting_back_to_the_default_drops_a_key_the_file_never_had() {
    let with_ack = BASE.to_owned() + "\nsettings:\n  ackTimeout: 1500\n";
    for (text, there, back) in [
        (
            with_ack.as_str(),
            SioSettings::new(5, 1500),
            SioSettings::new(0, 1500),
        ),
        (BASE, SioSettings::new(0, 2500), SioSettings::new(0, 10000)),
        (BASE, SioSettings::new(5, 2500), SioSettings::new(0, 10000)),
    ] {
        let (_d, mut r) = loaded(text);
        r.set_sio_settings(there).expect("there");
        r.set_sio_settings(back).expect("back");
        assert!(!r.is_dirty(), "{there:?} then {back:?} on {text:?}");
        let out = edited(text, |r| {
            r.set_sio_settings(there).expect("there");
            r.set_sio_settings(back).expect("back");
        });
        assert_eq!(out, text);
    }
}

#[test]
fn a_present_timeout_is_kept_when_only_the_ack_timeout_changes() {
    let with_both = BASE.to_owned() + "\nsettings:\n  timeout: 0\n  ackTimeout: 1500\n";
    let out = edited(&with_both, |r| {
        r.set_sio_settings(SioSettings::new(0, 2500))
            .expect("settings")
    });
    assert_eq!(
        out,
        BASE.to_owned() + "\nsettings:\n  timeout: 0\n  ackTimeout: 2500\n"
    );
}

#[test]
fn messages_are_a_list_in_the_fixed_entry_order_and_none_removes_it() {
    let mut hello = SioMessage::new("hello", "chat message", "[\"hi\", {\"room\": 1}]");
    hello.selected = true;
    hello.ack = true;
    let ping = SioMessage::new("ping", "ping", "[]");
    let both = [hello.clone(), ping.clone()];
    let out = edited(BASE, |r| r.set_sio_messages(&both).expect("messages"));
    let want = BASE.to_owned()
        + "  message:\n    - title: hello\n      selected: true\n      event: chat message\n      args: '[\"hi\", {\"room\": 1}]'\n      ack: true\n    - title: ping\n      selected: false\n      event: ping\n      args: \"[]\"\n      ack: false\n";
    assert_eq!(out, want);
    let (_d, r) = loaded(&out);
    assert_eq!(r.sio_messages(), both);
    assert_eq!(
        edited(&out, |r| r.set_sio_messages(&[]).expect("none")),
        BASE
    );
}

#[test]
fn a_message_edit_keeps_unknown_keys_beside_the_list() {
    let text = BASE.to_owned() + "  extra: kept\n";
    let out = edited(&text, |r| {
        r.set_sio_messages(&[SioMessage::new("a", "e", "[]")])
            .expect("messages")
    });
    assert!(out.contains("  extra: kept\n"), "{out}");
    assert!(out.contains("    - title: a\n"), "{out}");
}

#[test]
fn ill_typed_settings_read_as_the_defaults() {
    let text = BASE.to_owned() + "\nsettings:\n  timeout: inherit\n  ackTimeout: soon\n";
    let (_d, r) = loaded(&text);
    assert_eq!(r.sio_settings(), SioSettings::new(0, 10000));
}

// A message edit rewrites each entry from its five fields, dropping unknown keys.
#[test]
fn a_message_edit_drops_unknown_keys_inside_an_entry() {
    let text = BASE.to_owned()
        + "  message:\n    - title: a\n      selected: false\n      event: e\n      args: \"[]\"\n      ack: false\n      extra: lost\n";
    let (_d, r) = loaded(&text);
    let mut messages = r.sio_messages();
    messages.push(SioMessage::new("b", "f", "[]"));
    let out = edited(&text, |r| r.set_sio_messages(&messages).expect("messages"));
    assert!(!out.contains("extra: lost"), "{out}");
    assert!(out.contains("    - title: b\n"), "{out}");
}

#[test]
fn a_sparse_entry_reads_with_defaults() {
    let (_d, r) = loaded(&(BASE.to_owned() + "  message:\n    - event: ping\n"));
    let m = &r.sio_messages()[0];
    assert_eq!(
        (
            m.title.as_str(),
            m.selected,
            m.event.as_str(),
            m.args.as_str(),
            m.ack
        ),
        ("", false, "ping", "", false)
    );
}

#[test]
fn every_setter_refuses_other_kinds_and_writes_nothing() {
    let (_d, mut r) = loaded(HTTP);
    let results = [
        ("socketio path", r.set_sio_path("/x/")),
        ("namespace", r.set_sio_namespace("/x")),
        ("connectAuth", r.set_sio_connect_auth(Some("{}"))),
        (
            "socketio settings",
            r.set_sio_settings(SioSettings::new(1, 1)),
        ),
        (
            "message",
            r.set_sio_messages(&[SioMessage::new("a", "e", "[]")]),
        ),
    ];
    for (field, result) in results {
        let e = result.expect_err(field);
        assert!(
            matches!(
                e,
                EditError::WrongKind {
                    kind: RequestKind::Http,
                    ..
                }
            ),
            "{e:?}"
        );
        assert_eq!(
            e.to_string(),
            format!("`{field}` cannot be set on HTTP requests")
        );
    }
    assert!(!r.is_dirty());
    assert!(r.sio_messages().is_empty());
}

#[test]
fn the_getters_report_nothing_on_a_websocket_file() {
    let text = "info:\n  name: w\n  type: websocket\n  seq: 1\n\nwebsocket:\n  url: ws://localhost:3000\n  auth: inherit\n\nsettings:\n  timeout: 5000\n  ackTimeout: 7\n";
    let (_d, r) = loaded(text);
    assert_eq!(r.sio_path(), "/socket.io/");
    assert_eq!(r.sio_namespace(), "/");
    assert_eq!(r.sio_connect_auth(), None);
    assert_eq!(r.sio_settings(), SioSettings::new(0, 10000));
    assert!(r.sio_messages().is_empty());
}

/// Add an event, then hand back the list as it was loaded, the way undo does; the file must be
/// clean and save to the same bytes.
fn add_then_undo(text: &str) {
    let (_d, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    let loaded = r.sio_messages();
    let mut added = loaded.clone();
    added.push(SioMessage::new("message 2", "ping", "[]"));
    r.set_sio_messages(&added).expect("adds");
    assert!(r.is_dirty());
    r.set_sio_messages(&loaded).expect("undoes");
    assert!(
        !r.is_dirty(),
        "undo back to the loaded list leaves the file clean"
    );
    r.save().expect("saves");
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn undoing_an_added_event_keeps_a_single_event_not_in_a_list() {
    add_then_undo(
        &(BASE.to_owned() + "  message:\n    title: a\n    event: ping\n    args: \"[]\"\n"),
    );
}

#[test]
fn undoing_an_added_event_keeps_an_entry_with_missing_keys() {
    add_then_undo(&(BASE.to_owned() + "  message:\n    - event: ping\n"));
}

#[test]
fn undoing_an_added_event_keeps_args_written_as_a_sequence() {
    add_then_undo(
        &(BASE.to_owned()
            + "  message:\n    - title: a\n      selected: false\n      event: ping\n      args:\n        - hi\n      ack: false\n"),
    );
}

#[test]
fn undoing_an_added_event_keeps_keys_in_another_order() {
    add_then_undo(
        &(BASE.to_owned()
            + "  message:\n    - event: ping\n      title: a\n      args: \"[]\"\n      ack: false\n      selected: false\n"),
    );
}

#[test]
fn undoing_an_added_event_keeps_unknown_keys_inside_an_entry() {
    add_then_undo(
        &(BASE.to_owned()
            + "  message:\n    - title: a\n      selected: false\n      event: ping\n      args: \"[]\"\n      ack: false\n      extra: kept\n"),
    );
}

#[test]
fn undoing_an_added_event_keeps_ill_typed_values() {
    add_then_undo(
        &(BASE.to_owned()
            + "  message:\n    - title: 5\n      selected: \"yes\"\n      event: ping\n      args: 1\n      ack: 1\n"),
    );
}

#[test]
fn undoing_an_added_event_keeps_an_empty_list() {
    add_then_undo(&(BASE.to_owned() + "  message: []\n"));
}

#[test]
fn undoing_an_added_event_keeps_a_null_message() {
    add_then_undo(&(BASE.to_owned() + "  message:\n"));
}

#[test]
fn undoing_an_added_event_keeps_a_canonical_list() {
    add_then_undo(
        &(BASE.to_owned()
            + "  message:\n    - title: a\n      selected: false\n      event: ping\n      args: \"[]\"\n      ack: false\n"),
    );
}

const SINGLE: &str =
    "  message:\n    title: a\n    event: ping\n    args: \"[1]\"\n    ack: true\n";

#[test]
fn a_single_event_written_as_a_mapping_reads_as_one_event() {
    let (_d, r) = loaded(&(BASE.to_owned() + SINGLE));
    let mut expected = SioMessage::new("a", "ping", "[1]");
    expected.ack = true;
    assert_eq!(r.sio_messages(), vec![expected]);
}

#[test]
fn adding_an_event_to_a_single_mapping_keeps_the_original() {
    let text = BASE.to_owned() + SINGLE;
    let (_d, r) = loaded(&text);
    let mut messages = r.sio_messages();
    messages.push(SioMessage::new("b", "pong", "[]"));
    let out = edited(&text, |r| r.set_sio_messages(&messages).expect("messages"));
    assert!(
        out.ends_with(
            "  message:\n    - title: a\n      selected: false\n      event: ping\n      args: \"[1]\"\n      ack: true\n    - title: b\n      selected: false\n      event: pong\n      args: \"[]\"\n      ack: false\n"
        ),
        "{out}"
    );
}

#[test]
fn a_single_mapping_saves_unchanged_when_untouched() {
    let text = BASE.to_owned() + SINGLE;
    let out = edited(&text, |r| {
        let same = r.sio_messages();
        r.set_sio_messages(&same).expect("messages");
        assert!(!r.is_dirty());
    });
    assert_eq!(out, text);
}

const NUMBER_NAMES: &str = "  message:\n    - title: 2.50\n      event: 1.0\n      args: \"[]\"\n";

#[test]
fn a_number_title_and_event_read_with_the_javascript_spelling() {
    let (_d, r) = loaded(&(BASE.to_owned() + NUMBER_NAMES));
    let messages = r.sio_messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].title, "2.5");
    assert_eq!(messages[0].event, "1");
}

#[test]
fn number_names_save_unchanged_when_untouched() {
    let text = BASE.to_owned() + NUMBER_NAMES;
    let out = edited(&text, |r| {
        let same = r.sio_messages();
        r.set_sio_messages(&same).expect("messages");
    });
    assert_eq!(out, text);
}
