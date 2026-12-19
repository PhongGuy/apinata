//! A Socket.IO tab's event cards: one per saved event, every change sent as one whole list.

use crate::support;

use apinata_app::command::Edit;
use apinata_app::sio_messages as ops;
use apinata_app::sio_messages_section::{SioEmit, SioMessagesSection};
use apinata_core::SioMessage;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use std::cell::RefCell;
use std::rc::Rc;
use support::*;

type Host = Entity<SectionHost<SioMessagesSection>>;

fn two() -> Vec<SioMessage> {
    let mut acked = SioMessage::new("acked", "ack me", "[1]");
    acked.ack = true;
    acked.selected = true;
    vec![SioMessage::new("hello", "echo", "[\"hi\"]"), acked]
}

fn section(cx: &mut TestAppContext, messages: Vec<SioMessage>) -> (AnyWindowHandle, Host) {
    let (win, host) = host_section(cx, SioMessagesSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&messages, w, cx))
    })
    .unwrap();
    frame(cx, win);
    (win, host)
}

fn last(cx: &mut TestAppContext, host: &Host) -> Option<Vec<SioMessage>> {
    host.read_with(cx, |h, _| {
        h.edits.iter().rev().find_map(|e| match e {
            Edit::SioMessages(m) => Some(m.clone()),
            _ => None,
        })
    })
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

fn emits(
    cx: &mut TestAppContext,
    host: &Host,
) -> (Rc<RefCell<Vec<SioEmit>>>, gpui_kit::Subscription) {
    let s = host.read_with(cx, |h, _| h.view.clone());
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&seen);
    let sub = cx.update(|cx| cx.subscribe(&s, move |_, e: &SioEmit, _| sink.borrow_mut().push(*e)));
    (seen, sub)
}

#[test]
fn list_operations_change_one_field_and_keep_the_rest() {
    let list = two();
    let added = ops::add(&list);
    assert_eq!(added[2], SioMessage::new("message 3", "", "[]"));
    assert_eq!(ops::rename(&added, 2, "  ")[2].title, "message 3");
    assert_eq!(ops::rename(&added, 2, " a b ")[2].title, " a b ");
    assert_eq!(ops::set_event(&list, 0, "chat")[0].event, "chat");
    let args = ops::set_args(&list, 1, "[2]");
    assert_eq!(args[1].args, "[2]");
    assert!(args[1].selected && args[1].ack, "other fields stay");
    assert!(!ops::set_ack(&list, 1, false)[1].ack);
    assert_eq!(ops::remove(&list, 0), [list[1].clone()]);
    assert_eq!(
        ops::set_event(&list, 5, "x"),
        list,
        "an index past the end changes nothing"
    );
}

#[gpui_kit::test]
fn loading_shows_one_card_per_event_without_sending(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two());
    for i in 0..2usize {
        for id in [
            "sio-message-title",
            "sio-message-event",
            "sio-message-ack",
            "sio-message-args",
        ] {
            assert!(present(cx, win, (id, i)), "{id} {i}");
        }
    }
    assert!(!present(cx, win, ("sio-message-title", 2usize)));
    assert!(
        !present(cx, win, ("sio-message-emit", 0usize)),
        "no emit while closed"
    );
    assert!(!present(cx, win, "sio-emit-all"));
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 0);
}

#[gpui_kit::test]
fn typing_an_event_and_args_sends_typed_edits(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two());
    type_at_end(cx, win, None, ("sio-message-event", 0usize), "2");
    cx.run_until_parked();
    assert_eq!(last(cx, &host).unwrap()[0].event, "echo2");
    let typed = host.read_with(cx, |h, _| h.typed.last().copied().flatten());
    assert_eq!(typed, Some((0, 1)));
    type_at_end(cx, win, None, ("sio-message-args", 1usize), " ");
    cx.run_until_parked();
    assert_eq!(last(cx, &host).unwrap()[1].args, "[1] ");
    let typed = host.read_with(cx, |h, _| h.typed.last().copied().flatten());
    assert_eq!(typed, Some((1, 2)));
}

#[gpui_kit::test]
fn the_ack_box_add_and_remove_send_the_whole_list(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two());
    click(cx, win, ("sio-message-ack", 0usize));
    assert!(last(cx, &host).unwrap()[0].ack);
    click(cx, win, "sio-message-add");
    let mut want = two();
    want[0].ack = true;
    want.push(SioMessage::new("message 3", "", "[]"));
    assert_eq!(last(cx, &host), Some(want.clone()));
    click(cx, win, ("sio-message-remove", 0usize));
    assert_eq!(last(cx, &host), Some(want[1..].to_vec()));
}

#[gpui_kit::test]
fn a_title_commits_on_enter_with_its_inner_space(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two());
    type_at_end(cx, win, None, ("sio-message-title", 0usize), " there");
    cx.run_until_parked();
    assert_eq!(last(cx, &host), None, "no edit per keystroke");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(last(cx, &host).unwrap()[0].title, "hello there");
}

#[gpui_kit::test]
fn removing_a_card_keeps_typing_on_the_card_now_there(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two());
    click(cx, win, ("sio-message-remove", 0usize));
    type_at_end(cx, win, None, ("sio-message-event", 0usize), "!");
    cx.run_until_parked();
    let list = last(cx, &host).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].event, "ack me!");
}

#[gpui_kit::test]
fn emit_buttons_show_only_while_open(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two());
    let s = host.read_with(cx, |h, _| h.view.clone());
    s.update(cx, |s, cx| s.set_open(true, cx));
    frame(cx, win);
    let (seen, _sub) = emits(cx, &host);
    click(cx, win, ("sio-message-emit", 1usize));
    click(cx, win, "sio-emit-all");
    click(cx, win, ("sio-message-emit", 0usize));
    assert_eq!(
        *seen.borrow(),
        [SioEmit::One(1), SioEmit::All, SioEmit::One(0)]
    );
    assert_eq!(
        host.read_with(cx, |h, _| h.edits.len()),
        0,
        "emitting edits nothing"
    );
    s.update(cx, |s, cx| s.set_open(false, cx));
    frame(cx, win);
    assert!(!present(cx, win, ("sio-message-emit", 0usize)));
    assert!(!present(cx, win, "sio-emit-all"));
}

#[gpui_kit::test]
fn emit_all_hides_while_there_are_no_events(cx: &mut TestAppContext) {
    let (win, host) = section(cx, Vec::new());
    let s = host.read_with(cx, |h, _| h.view.clone());
    s.update(cx, |s, cx| s.set_open(true, cx));
    frame(cx, win);
    assert!(!present(cx, win, "sio-emit-all"), "nothing to emit");
    click(cx, win, "sio-message-add");
    let added = last(cx, &host).expect("added");
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&added, w, cx)))
        .unwrap();
    frame(cx, win);
    assert!(present(cx, win, "sio-emit-all"), "an event to emit");
}

#[gpui_kit::test]
fn a_card_title_and_event_mark_hidden_characters(cx: &mut TestAppContext) {
    let (win, _host) = section(cx, two());
    for id in ["sio-message-title", "sio-message-event"] {
        assert_marks_hidden(cx, win, (id, 0usize));
    }
}
