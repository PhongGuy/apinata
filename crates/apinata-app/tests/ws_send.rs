//! Sending from a connected tab: the selected message, all of them, typed text, in order.

use crate::support::ws_script::Then;
use crate::support::*;
use crate::ws_connect::{Live, connect, live, received, seen, wait_phase};

use apinata_app::command::{Command, Edit, Target};
use apinata_app::ws_model::WsPhase;
use gpui_kit::TestAppContext;

fn open_live(cx: &mut TestAppContext) -> Live {
    let l = live(cx, Then::Echo, "/ws");
    connect(cx, &l);
    wait_phase(cx, &l, |p| *p == WsPhase::Open);
    l
}

fn set_messages(
    cx: &mut TestAppContext,
    l: &Live,
    f: impl FnOnce(Vec<apinata_core::WsMessage>) -> Vec<apinata_core::WsMessage>,
) {
    let list = view_of(cx, &l.ws, &l.root, "echo.yml")
        .ws
        .clone()
        .unwrap()
        .messages;
    let edit = Command::Edit {
        target: Target::Request(ip("echo.yml")),
        edit: Edit::WsMessages(f(list)),
    };
    l.ws.update(cx, |w, cx| w.send(&l.root, edit, cx));
    cx.run_until_parked();
}

fn error(cx: &mut TestAppContext, l: &Live) -> Option<String> {
    l.model
        .read_with(cx, |m, _| m.send_error().map(str::to_owned))
}

#[gpui_kit::test]
fn the_selected_message_goes_out_and_its_echo_is_logged(cx: &mut TestAppContext) {
    let l = open_live(cx);
    l.model
        .update(cx, |m, cx| m.send_selected(&l.root, ip("echo.yml"), cx));
    assert_eq!(seen(cx, &l, "recv: ", 1), ["hi"]);
    wait_real(cx, |cx| received(cx, &l) == ["hi"]);
}

#[gpui_kit::test]
fn send_all_skips_a_blank_message_in_the_middle(cx: &mut TestAppContext) {
    let l = open_live(cx);
    l.model
        .update(cx, |m, cx| m.send_all(&l.root, ip("echo.yml"), cx));
    assert_eq!(seen(cx, &l, "recv: ", 2), ["hi", "{\"op\":1}"]);
}

#[gpui_kit::test]
fn sends_leave_in_the_order_asked(cx: &mut TestAppContext) {
    let l = open_live(cx);
    l.model.update(cx, |m, cx| {
        m.send_selected(&l.root, ip("echo.yml"), cx);
        m.send_text("two".into(), cx);
        m.send_all(&l.root, ip("echo.yml"), cx);
        m.send_text("five".into(), cx);
    });
    assert_eq!(
        seen(cx, &l, "recv: ", 5),
        ["hi", "two", "hi", "{\"op\":1}", "five"]
    );
}

#[gpui_kit::test]
fn edits_made_while_connected_are_sent(cx: &mut TestAppContext) {
    let l = open_live(cx);
    set_messages(cx, &l, |list| {
        apinata_app::ws_messages::set_data(&list, 0, "changed")
    });
    l.model
        .update(cx, |m, cx| m.send_selected(&l.root, ip("echo.yml"), cx));
    assert_eq!(seen(cx, &l, "recv: ", 1), ["changed"]);
}

#[gpui_kit::test]
fn an_undefined_variable_in_a_message_sends_nothing_and_says_why(cx: &mut TestAppContext) {
    let l = open_live(cx);
    set_messages(cx, &l, |list| {
        apinata_app::ws_messages::set_data(&list, 0, "{{missing}}")
    });
    l.model
        .update(cx, |m, cx| m.send_selected(&l.root, ip("echo.yml"), cx));
    wait_real(cx, |cx| error(cx, &l).is_some());
    assert!(error(cx, &l).unwrap().contains("missing"));
    l.model.update(cx, |m, cx| m.send_text("after".into(), cx));
    assert_eq!(
        seen(cx, &l, "recv: ", 1),
        ["after"],
        "the bad message never went out"
    );
    wait_real(cx, |cx| error(cx, &l).is_none());
}

#[gpui_kit::test]
fn a_placeholder_holding_a_hidden_character_says_so_under_the_composer(cx: &mut TestAppContext) {
    let l = open_live(cx);
    set_messages(cx, &l, |list| {
        apinata_app::ws_messages::set_data(&list, 0, "{{na\u{200b}me}}")
    });
    l.model
        .update(cx, |m, cx| m.send_selected(&l.root, ip("echo.yml"), cx));
    wait_real(cx, |cx| error(cx, &l).is_some());
    let said = error(cx, &l).unwrap();
    assert!(
        said.contains("na\u{fffd}me holds hidden character U+200B; retype the placeholder"),
        "{said}"
    );
    assert!(l.peer.seen.with_prefix("recv: ").is_empty());
}

#[gpui_kit::test]
fn a_send_with_no_selected_message_says_so(cx: &mut TestAppContext) {
    let l = open_live(cx);
    set_messages(cx, &l, |mut list| {
        list.iter_mut().for_each(|m| m.selected = false);
        list
    });
    l.model
        .update(cx, |m, cx| m.send_selected(&l.root, ip("echo.yml"), cx));
    wait_real(cx, |cx| error(cx, &l).is_some());
    assert_eq!(error(cx, &l).as_deref(), Some("Select a message first"));
    assert!(l.peer.seen.with_prefix("recv: ").is_empty());
}

#[gpui_kit::test]
fn send_all_with_only_blank_messages_says_so(cx: &mut TestAppContext) {
    let l = open_live(cx);
    set_messages(cx, &l, |mut list| {
        list.iter_mut().for_each(|m| m.data = " ".into());
        list
    });
    l.model
        .update(cx, |m, cx| m.send_all(&l.root, ip("echo.yml"), cx));
    wait_real(cx, |cx| error(cx, &l).is_some());
    assert_eq!(error(cx, &l).as_deref(), Some("No message has data"));
    assert!(l.peer.seen.with_prefix("recv: ").is_empty());
}

#[gpui_kit::test]
fn sending_while_closed_says_so(cx: &mut TestAppContext) {
    let l = live(cx, Then::Echo, "/ws");
    l.model
        .update(cx, |m, cx| m.send_selected(&l.root, ip("echo.yml"), cx));
    cx.run_until_parked();
    assert_eq!(error(cx, &l).as_deref(), Some("Connect first"));
}
