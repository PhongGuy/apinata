//! Emits on a tab's Socket.IO session: from the current draft, in order, with acks, and the
//! refusals that send nothing.

use crate::sio_connect::{SioLive, connect_open, events, sio_live};
use crate::support::ws_script::Then;
use crate::support::*;
use crate::ws_connect;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::ws_model::{EMIT_NEEDS_SIO, NO_EVENT, SIO_EVENTS_ONLY, WsPhase};
use apinata_core::{SioMessage, WsEvent, WsEventKind};
use gpui_kit::TestAppContext;

fn set_messages(cx: &mut TestAppContext, l: &SioLive, list: Vec<SioMessage>) {
    let command = Command::Edit {
        target: Target::Request(ip("chat.yml")),
        edit: Edit::SioMessages(list),
    };
    l.ws.update(cx, |w, cx| w.send(&l.root, command, cx));
    cx.run_until_parked();
}

fn emit(cx: &mut TestAppContext, l: &SioLive, index: usize) {
    l.model
        .update(cx, |m, cx| m.emit(&l.root, ip("chat.yml"), index, cx));
}

fn send_error(cx: &mut TestAppContext, l: &SioLive) -> Option<String> {
    l.model
        .read_with(cx, |m, _| m.send_error().map(str::to_owned))
}

fn named<'a>(all: &'a [WsEvent], name: &str) -> Option<&'a WsEvent> {
    all.iter()
        .find(|e| matches!(&e.kind, WsEventKind::Event { event, .. } if event == name))
}

fn emitted(all: &[WsEvent]) -> Vec<(Option<String>, String, Option<u64>)> {
    all.iter()
        .filter_map(|e| match &e.kind {
            WsEventKind::Emitted {
                title,
                event,
                ack_id,
                ..
            } => Some((title.clone(), event.clone(), *ack_id)),
            _ => None,
        })
        .collect()
}

#[gpui_kit::test]
fn an_edit_after_connect_is_what_is_emitted(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    connect_open(cx, &l);
    set_messages(
        cx,
        &l,
        vec![SioMessage::new("hello", "echo", "[\"fresh\"]")],
    );
    emit(cx, &l, 0);
    wait_real(cx, |cx| named(&events(cx, &l.model), "echoed").is_some());
    let all = events(cx, &l.model);
    assert_eq!(named(&all, "echoed").unwrap().data, "[\"fresh\"]");
    assert_eq!(
        emitted(&all),
        [(Some("hello".to_owned()), "echo".to_owned(), None)]
    );
    assert_eq!(send_error(cx, &l), None);
}

#[gpui_kit::test]
fn emit_all_skips_blank_events_and_gets_its_ack(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    connect_open(cx, &l);
    l.model
        .update(cx, |m, cx| m.emit_all(&l.root, ip("chat.yml"), cx));
    wait_real(cx, |cx| {
        events(cx, &l.model)
            .iter()
            .any(|e| matches!(e.kind, WsEventKind::Ack { .. }))
    });
    let all = events(cx, &l.model);
    assert_eq!(
        emitted(&all),
        [
            (Some("hello".to_owned()), "echo".to_owned(), None),
            (Some("acked".to_owned()), "ack me".to_owned(), Some(0)),
        ],
        "file order, the blank event left out"
    );
    let acked = all
        .iter()
        .find(|e| {
            matches!(
                &e.kind,
                WsEventKind::Emitted {
                    ack_id: Some(0),
                    ..
                }
            )
        })
        .unwrap()
        .seq;
    let ack = all
        .iter()
        .find(|e| matches!(e.kind, WsEventKind::Ack { .. }))
        .unwrap();
    assert_eq!(
        ack.kind,
        WsEventKind::Ack {
            id: 0,
            of_seq: acked
        }
    );
    assert_eq!(ack.data, "[{\"n\":1}]");
}

#[gpui_kit::test]
fn refusals_send_nothing_and_say_why(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    emit(cx, &l, 0);
    assert_eq!(send_error(cx, &l).as_deref(), Some("Connect first"));
    connect_open(cx, &l);
    l.model.update(cx, |m, cx| m.send_text("raw".into(), cx));
    assert_eq!(send_error(cx, &l).as_deref(), Some(SIO_EVENTS_ONLY));
    set_messages(cx, &l, vec![SioMessage::new("bad", "echo", "{\"a\": 1}")]);
    emit(cx, &l, 0);
    wait_real(cx, |cx| {
        events(cx, &l.model)
            .iter()
            .any(|e| e.kind == WsEventKind::Error)
    });
    // Core logs the row before `emit_from` returns; the model learns the refusal after.
    wait_real(cx, |cx| {
        send_error(cx, &l).is_some_and(|e| e != SIO_EVENTS_ONLY)
    });
    let refused = send_error(cx, &l).unwrap();
    assert!(refused.starts_with("cannot emit \"echo\""), "{refused}");
    set_messages(cx, &l, vec![SioMessage::new("none", "  ", "[]")]);
    l.model
        .update(cx, |m, cx| m.emit_all(&l.root, ip("chat.yml"), cx));
    wait_real(cx, |cx| send_error(cx, &l).as_deref() == Some(NO_EVENT));
    assert!(
        emitted(&events(cx, &l.model)).is_empty(),
        "nothing went out"
    );
}

#[gpui_kit::test]
fn a_refused_event_stops_the_rest_of_emit_all(cx: &mut TestAppContext) {
    let l = sio_live(cx);
    connect_open(cx, &l);
    set_messages(
        cx,
        &l,
        vec![
            SioMessage::new("bad", "echo", "{\"a\": 1}"),
            SioMessage::new("good", "echo", "[\"x\"]"),
        ],
    );
    l.model
        .update(cx, |m, cx| m.emit_all(&l.root, ip("chat.yml"), cx));
    wait_real(cx, |cx| {
        send_error(cx, &l).is_some_and(|e| e.starts_with("cannot emit"))
    });
    // Jobs run in order, so had Emit all gone on, its "good" would be logged before "later".
    set_messages(
        cx,
        &l,
        vec![
            SioMessage::new("bad", "echo", "{\"a\": 1}"),
            SioMessage::new("later", "echo", "[\"x\"]"),
        ],
    );
    emit(cx, &l, 1);
    wait_real(cx, |cx| {
        emitted(&events(cx, &l.model))
            .iter()
            .any(|(title, ..)| title.as_deref() == Some("later"))
    });
    assert_eq!(
        emitted(&events(cx, &l.model)),
        [(Some("later".to_owned()), "echo".to_owned(), None)]
    );
}

#[gpui_kit::test]
fn a_websocket_session_refuses_an_emit(cx: &mut TestAppContext) {
    let l = ws_connect::live(cx, Then::Echo, "/ws");
    ws_connect::connect(cx, &l);
    ws_connect::wait_phase(cx, &l, |p| *p == WsPhase::Open);
    l.model
        .update(cx, |m, cx| m.emit(&l.root, ip("echo.yml"), 0, cx));
    let error = l
        .model
        .read_with(cx, |m, _| m.send_error().map(str::to_owned));
    assert_eq!(error.as_deref(), Some(EMIT_NEEDS_SIO));
}
