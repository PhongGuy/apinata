//! The WebSocket message read model, its edits and its refusals.

use crate::websocket_corpus::{normalized, source, staged};

use apinata_core::{EditError, RequestFile, WsMessage};

fn shape(text: &str) -> Vec<(String, bool, String, String)> {
    let (_d, path) = staged(text);
    RequestFile::load(&path)
        .expect("loads")
        .ws_messages()
        .into_iter()
        .map(|m: WsMessage| (m.title, m.selected, m.message_type, m.data))
        .collect()
}

fn row(t: &str, s: bool, k: &str, d: &str) -> (String, bool, String, String) {
    (t.into(), s, k.into(), d.into())
}

#[test]
fn a_flat_message_is_one_untitled_message() {
    assert_eq!(
        shape(&normalized("synthetic/ws-flat.yml")),
        [row("", false, "json", "{\n  \"op\": \"{{op}}\"\n}")]
    );
    assert_eq!(
        shape(&normalized("synthetic/ws-unknown-type.yml")),
        [row("", false, "protobuf", "CgVoZWxsbw==")]
    );
    let typeless = "info:\n  name: t\n  type: websocket\nwebsocket:\n  url: ws://x\n  message:\n    data: hi\n";
    assert_eq!(shape(typeless), [row("", false, "text", "hi")]);
}

#[test]
fn a_flat_message_of_blank_data_is_no_message() {
    assert!(shape(&source("synthetic/ws-empty-flat.yml")).is_empty());
    assert!(shape(&normalized("synthetic/ws-empty-flat.yml")).is_empty());
    let (_d, path) = staged(&source("synthetic/ws-empty-flat.yml"));
    let mut r = RequestFile::load(&path).expect("loads");
    let e = r
        .set_ws_message_data(0, "now")
        .expect_err("no message to edit");
    assert!(matches!(e, EditError::NoMessage { index: 0 }), "{e:?}");
    assert!(!r.is_dirty());
}

#[test]
fn a_list_entry_without_a_title_is_message_n() {
    let want = [
        row("hello", false, "text", "hello"),
        row("message 2", true, "xml", "<ping/>"),
        row("blank", false, "json", ""),
    ];
    assert_eq!(shape(&source("synthetic/ws-list.yml")), want);
    assert_eq!(shape(&normalized("synthetic/ws-list.yml")), want);
}

#[test]
fn edits_follow_the_reference_handlers() {
    let (_d, path) = staged(&normalized("synthetic/ws-list.yml"));
    let mut r = RequestFile::load(&path).expect("loads");
    assert_eq!(r.add_ws_message().expect("adds"), 3);
    r.rename_ws_message(0, "  greet  ").expect("renames");
    r.rename_ws_message(2, "   ").expect("renames");
    r.move_ws_message(3, 1).expect("moves");
    r.set_ws_message_type(0, "binaryish").expect("types");
    r.set_ws_message_data(0, "x").expect("sets");
    assert_eq!(
        r.ws_messages()
            .into_iter()
            .map(|m| (m.title, m.selected, m.message_type, m.data))
            .collect::<Vec<_>>(),
        [
            row("greet", false, "binaryish", "x"),
            row("message 4", true, "json", ""),
            row("message 2", false, "xml", "<ping/>"),
            row("message 3", false, "json", ""),
        ]
    );
}

#[test]
fn message_setters_refuse_other_kinds_and_missing_indexes() {
    let (_d, path) =
        staged("info:\n  name: a\n  type: http\nhttp:\n  method: GET\n  url: http://x\n");
    let mut http = RequestFile::load(&path).expect("loads");
    let e = http.add_ws_message().expect_err("refused");
    assert_eq!(e.to_string(), "`message` cannot be set on HTTP requests");
    assert!(http.ws_messages().is_empty());

    let (_d2, path) = staged(&normalized("synthetic/ws-list.yml"));
    let mut ws = RequestFile::load(&path).expect("loads");
    let e = ws.remove_ws_message(9).expect_err("no such message");
    assert!(matches!(e, EditError::NoMessage { index: 9 }), "{e:?}");
    assert_eq!(e.to_string(), "there is no message at index 9");
    assert!(ws.move_ws_message(0, 3).is_err());
    assert!(!ws.is_dirty());
}

#[test]
fn selecting_dirties_a_list_but_not_the_flat_message() {
    let (_d, path) = staged(&normalized("synthetic/ws-list.yml"));
    let mut list = RequestFile::load(&path).expect("loads");
    list.select_ws_message(2).expect("selects");
    assert!(list.is_dirty());
    let (_d2, path) = staged(&normalized("synthetic/ws-flat.yml"));
    let mut flat = RequestFile::load(&path).expect("loads");
    flat.select_ws_message(0).expect("selects");
    assert!(!flat.is_dirty());
}

#[test]
fn set_ws_messages_writes_the_whole_list_and_skips_an_equal_one() {
    let (_d, path) = staged(&source("synthetic/ws-list.yml"));
    let mut r = RequestFile::load(&path).expect("loads");
    let same = r.ws_messages();
    r.set_ws_messages(&same).expect("same list");
    assert!(!r.is_dirty(), "an equal list changes nothing");
    let mut next = same.clone();
    next.swap(0, 1);
    r.set_ws_messages(&next).expect("reordered");
    assert!(r.is_dirty());
    assert_eq!(r.ws_messages(), next);
    r.set_ws_messages(&[]).expect("emptied");
    assert!(r.ws_messages().is_empty());
}

#[test]
fn set_ws_messages_refuses_other_kinds() {
    let (_d, path) =
        staged("info:\n  name: h\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: http://x\n");
    let mut r = RequestFile::load(&path).expect("loads");
    let e = r
        .set_ws_messages(&[WsMessage::new("a", "text", "b")])
        .expect_err("not WebSocket");
    assert!(matches!(e, EditError::WrongKind { .. }), "{e:?}");
    assert!(!r.is_dirty());
}

/// Add a second message, then hand back the list as it was loaded, the way undo does.
fn add_then_undo(text: &str) {
    let (_d, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    let loaded = r.ws_messages();
    let mut added = loaded.clone();
    added.push(WsMessage::new("message 2", "json", "{}"));
    r.set_ws_messages(&added).expect("adds");
    assert!(r.is_dirty());
    r.set_ws_messages(&loaded).expect("undoes");
    assert!(
        !r.is_dirty(),
        "undo back to the loaded list leaves the file clean"
    );
    r.save().expect("saves");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn undoing_an_added_message_keeps_a_flat_message() {
    add_then_undo(&normalized("synthetic/ws-flat.yml"));
}

#[test]
fn undoing_an_added_message_keeps_a_flat_message_without_a_type() {
    add_then_undo(
        "info:\n  name: t\n  type: websocket\nwebsocket:\n  url: ws://x\n  message:\n    data: hi\n",
    );
}

#[test]
fn undoing_an_added_message_keeps_a_flat_message_of_blank_data() {
    add_then_undo(&source("synthetic/ws-empty-flat.yml"));
}
