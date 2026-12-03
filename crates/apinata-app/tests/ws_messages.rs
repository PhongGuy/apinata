//! The app's message list operations match core's setters byte for byte, and the
//! whole-value edits reach the file through the actor.

use crate::support;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::ws_messages as ops;
use apinata_core::{RequestFile, VarValue, Variable, WsMessage, WsSettings};
use gpui_kit::TestAppContext;
use support::*;

const LIST: &str = "info:\n  name: Echo\n  type: websocket\n  seq: 5\n\nwebsocket:\n  url: ws://127.0.0.1:9/ws\n  message:\n    - title: hello\n      selected: true\n      message:\n        type: text\n        data: hi\n    - title: ping\n      selected: false\n      message:\n        type: protobuf\n        data: CgVo\n  auth: inherit\n";
const FLAT: &str = "info:\n  name: Flat\n  type: websocket\n  seq: 1\n\nwebsocket:\n  url: ws://x/ws\n  message:\n    type: text\n    data: hi\n  auth: inherit\n";

fn saved(text: &str, edit: impl FnOnce(&mut RequestFile)) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.yml");
    std::fs::write(&path, text).unwrap();
    let mut r = RequestFile::load(&path).unwrap();
    edit(&mut r);
    r.save().unwrap();
    std::fs::read_to_string(&path).unwrap()
}

// Applies `core` through core's per-operation setter and `app` through the whole list.
fn same(
    text: &str,
    core: impl FnOnce(&mut RequestFile),
    app: impl Fn(&[WsMessage]) -> Vec<WsMessage>,
) {
    let by_core = saved(text, core);
    let by_app = saved(text, |r| {
        let next = app(&r.ws_messages());
        r.set_ws_messages(&next).unwrap();
    });
    assert_eq!(by_app, by_core);
}

#[test]
fn list_operations_write_what_core_setters_write() {
    for text in [LIST, FLAT] {
        same(
            text,
            |r| {
                r.add_ws_message().unwrap();
            },
            |l| ops::add(l).0,
        );
        same(
            text,
            |r| r.remove_ws_message(0).unwrap(),
            |l| ops::remove(l, 0),
        );
        same(
            text,
            |r| r.rename_ws_message(0, "  two words ").unwrap(),
            |l| ops::rename(l, 0, "  two words "),
        );
        same(
            text,
            |r| r.rename_ws_message(0, "   ").unwrap(),
            |l| ops::rename(l, 0, "   "),
        );
        same(
            text,
            |r| r.select_ws_message(0).unwrap(),
            |l| ops::select(l, 0),
        );
        same(
            text,
            |r| r.set_ws_message_type(0, "xml").unwrap(),
            |l| ops::set_type(l, 0, "xml"),
        );
        same(
            text,
            |r| r.set_ws_message_data(0, "").unwrap(),
            |l| ops::set_data(l, 0, ""),
        );
        same(
            text,
            |r| r.set_ws_message_data(0, "bye").unwrap(),
            |l| ops::set_data(l, 0, "bye"),
        );
    }
    same(
        LIST,
        |r| r.move_ws_message(0, 1).unwrap(),
        |l| ops::move_to(l, 0, 1),
    );
    same(
        LIST,
        |r| r.select_ws_message(1).unwrap(),
        |l| ops::select(l, 1),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.yml");
    std::fs::write(&path, LIST).unwrap();
    let mut r = RequestFile::load(&path).unwrap();
    let (list, index) = ops::add(&r.ws_messages());
    assert_eq!(index, r.add_ws_message().unwrap());
    assert_eq!(list, r.ws_messages());
    assert_eq!(ops::selected(&list), Some(2));
}

#[test]
fn out_of_range_indexes_change_nothing_and_types_list_the_unknown_one() {
    let list = vec![WsMessage::new("a", "text", "x")];
    assert_eq!(ops::remove(&list, 3), list);
    assert_eq!(ops::move_to(&list, 0, 3), list);
    assert_eq!(ops::type_items("json"), ["text", "json", "xml"]);
    assert_eq!(
        ops::type_items("protobuf"),
        ["text", "json", "xml", "protobuf"]
    );
}

fn edit(rel: &str, edit: Edit) -> Command {
    Command::Edit {
        target: Target::Request(ip(rel)),
        edit,
    }
}

#[gpui_kit::test]
fn list_settings_and_vars_edits_reach_the_view_and_the_file(cx: &mut TestAppContext) {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("echo.yml", LIST)]);
    let model = open(cx, &dir);
    let list = snap(cx, &model).content.requests[&ip("echo.yml")]
        .ws
        .clone()
        .unwrap()
        .messages;
    send(
        cx,
        &model,
        edit("echo.yml", Edit::WsMessages(ops::select(&list, 1))),
    );
    send(
        cx,
        &model,
        edit("echo.yml", Edit::WsSettings(WsSettings::new(1500, 10000))),
    );
    send(
        cx,
        &model,
        edit(
            "echo.yml",
            Edit::Vars(vec![Variable::new("token", VarValue::Text("t1".into()))]),
        ),
    );
    cx.run_until_parked();
    let view = snap(cx, &model).content.requests[&ip("echo.yml")].clone();
    let w = view.ws.as_ref().unwrap();
    assert_eq!(ops::selected(&w.messages), Some(1));
    assert_eq!(
        (w.settings.timeout, w.settings.keep_alive_interval),
        (1500, 10000)
    );
    assert_eq!(view.vars[0].name, "token");
    assert!(
        view.dirty,
        "selecting dirties the file, as the reference persists it"
    );
    send(cx, &model, Command::Save(Target::Request(ip("echo.yml"))));
    cx.run_until_parked();
    let text = std::fs::read_to_string(dir.path().join("echo.yml")).unwrap();
    assert!(text.contains("type: protobuf"), "{text}");
    assert!(
        text.contains("settings:\n  timeout: 1500\n  keepAliveInterval: 10000\n"),
        "{text}"
    );
    assert!(text.contains("runtime:\n  variables:\n"), "{text}");
    assert!(text.contains("name: token"), "{text}");
}

#[gpui_kit::test]
fn an_empty_flat_message_is_not_rewritten_by_opening(cx: &mut TestAppContext) {
    let empty = "info:\n  name: E\n  type: websocket\n  seq: 1\n\nwebsocket:\n  url: ws://x/ws\n  message:\n    type: text\n    data: \"\"\n  auth: inherit\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("e.yml", empty)]);
    let model = open(cx, &dir);
    let view = snap(cx, &model).content.requests[&ip("e.yml")].clone();
    assert!(view.ws.as_ref().unwrap().messages.is_empty());
    send(cx, &model, edit("e.yml", Edit::WsMessages(Vec::new())));
    cx.run_until_parked();
    assert!(!snap(cx, &model).content.requests[&ip("e.yml")].dirty);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("e.yml")).unwrap(),
        empty
    );
}
