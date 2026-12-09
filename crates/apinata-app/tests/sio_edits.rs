//! Socket.IO edits through the actor, and the draft it hands a Socket.IO tab.

use crate::support::*;

use apinata_app::command::{Command, Edit, Target, WsPrepared};
use apinata_core::{SioMessage, SioSettings};
use gpui_kit::{Entity, TestAppContext};

const BARE: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: http://localhost:3000\n  auth: inherit\n";

fn edit(rel: &str, edit: Edit) -> Command {
    Command::Edit {
        target: Target::Request(ip(rel)),
        edit,
    }
}

fn prepare(
    cx: &mut TestAppContext,
    model: &Entity<apinata_app::model::CollectionModel>,
    rel: &str,
) -> Result<WsPrepared, String> {
    let (reply, answer) = async_channel::bounded(1);
    send(
        cx,
        model,
        Command::SioPrepare {
            item: ip(rel),
            reply,
        },
    );
    cx.run_until_parked();
    answer.try_recv().expect("answered")
}

#[gpui_kit::test]
fn every_socketio_edit_reaches_the_draft(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let model = open(cx, &col);
    let mut ping = SioMessage::new("ping", "ping", "[]");
    ping.ack = true;
    for e in [
        Edit::SioNamespace("/news".into()),
        Edit::SioPath("/io/".into()),
        Edit::SioConnectAuth(None),
        Edit::SioSettings(SioSettings::new(5000, 2000)),
        Edit::SioMessages(vec![ping.clone()]),
    ] {
        send(cx, &model, edit("chat.yml", e));
    }
    cx.run_until_parked();
    let file = prepare(cx, &model, "chat.yml").expect("prepared").file;
    assert_eq!(file.sio_namespace(), "/news");
    assert_eq!(file.sio_path(), "/io/");
    assert_eq!(file.sio_connect_auth(), None);
    assert_eq!(file.sio_settings(), SioSettings::new(5000, 2000));
    assert_eq!(file.sio_messages(), [ping]);
    assert!(file.is_dirty());
}

#[gpui_kit::test]
fn a_saved_edit_writes_the_fixed_key_order(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("c.yml", BARE)]);
    let model = open(cx, &col);
    let mut hello = SioMessage::new("hello", "chat message", "[\"hi\", {\"room\": 1}]");
    hello.selected = true;
    hello.ack = true;
    let ping = SioMessage::new("ping", "ping", "[]");
    send(
        cx,
        &model,
        edit("c.yml", Edit::SioNamespace("/chat".into())),
    );
    send(cx, &model, edit("c.yml", Edit::SioPath("/io/".into())));
    send(
        cx,
        &model,
        edit("c.yml", Edit::SioMessages(vec![hello, ping])),
    );
    send(cx, &model, Command::Save(Target::Request(ip("c.yml"))));
    cx.run_until_parked();
    let want = BARE.replace(
        "  auth: inherit\n",
        "  path: /io/\n  namespace: /chat\n  auth: inherit\n",
    ) + "  message:\n    - title: hello\n      selected: true\n      event: chat message\n      args: '[\"hi\", {\"room\": 1}]'\n      ack: true\n    - title: ping\n      selected: false\n      event: ping\n      args: \"[]\"\n      ack: false\n";
    assert_eq!(
        std::fs::read_to_string(col.path().join("c.yml")).unwrap(),
        want
    );
}

#[gpui_kit::test]
fn each_prepare_refuses_the_other_kind(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let model = open(cx, &col);
    let e = prepare(cx, &model, "a.yml").err().expect("refused");
    assert!(e.contains("is not a Socket.IO request"), "{e}");
    let e = prepare(cx, &model, "gone.yml").err().expect("refused");
    assert!(e.contains("gone.yml"), "{e}");
    let (reply, answer) = async_channel::bounded(1);
    send(
        cx,
        &model,
        Command::WsPrepare {
            item: ip("chat.yml"),
            reply,
        },
    );
    cx.run_until_parked();
    let e = answer.try_recv().expect("answered").err().expect("refused");
    assert!(e.contains("is not a WebSocket request"), "{e}");
}
