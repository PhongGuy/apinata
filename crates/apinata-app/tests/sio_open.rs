//! Socket.IO items as the snapshot shows them: request rows with a Socket.IO view.

use crate::common::sio_server::CHAT_TOKEN;
use crate::support::*;

use apinata_app::snapshot::RowKind;
use apinata_core::SioSettings;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn a_socketio_item_is_a_request_row_with_its_view(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let model = open(cx, &col);
    let s = snap(cx, &model);
    let row = s
        .content
        .rows
        .iter()
        .find(|r| r.path == ip("chat.yml"))
        .expect("a row");
    assert_eq!(row.kind, RowKind::Request);
    assert_eq!(row.unsupported, None);
    let view = &s.content.requests[&ip("chat.yml")];
    assert_eq!(view.method, "SIO");
    assert!(view.ws.is_none() && view.grpc.is_none());
    let sio = view.sio.clone().expect("a Socket.IO view");
    assert_eq!(sio.namespace, "/chat");
    assert_eq!(sio.path, "/socket.io/");
    let auth = format!("{{\"token\": \"{CHAT_TOKEN}\"}}");
    assert_eq!(sio.connect_auth.as_deref(), Some(auth.as_str()));
    assert_eq!(sio.settings, SioSettings::new(0, 10000));
    let events: Vec<&str> = sio.messages.iter().map(|m| m.event.as_str()).collect();
    assert_eq!(events, ["echo", "ack me", ""]);
    assert!(sio.messages[1].ack);
}

#[gpui_kit::test]
fn other_kinds_have_no_socketio_view(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let model = open(cx, &col);
    assert!(
        snap(cx, &model).content.requests[&ip("a.yml")]
            .sio
            .is_none()
    );
}
