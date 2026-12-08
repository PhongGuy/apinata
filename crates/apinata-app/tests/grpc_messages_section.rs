//! A gRPC tab's message cards: one per saved message, every change sent as one whole list.

use crate::support;

use apinata_app::command::Edit;
use apinata_app::grpc_messages_section::GrpcMessagesSection;
use apinata_core::{GrpcMessage, GrpcMethodType};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use support::*;

type Host = Entity<SectionHost<GrpcMessagesSection>>;

fn two() -> Vec<GrpcMessage> {
    vec![
        GrpcMessage::new("first", "{\"a\": 1}"),
        GrpcMessage::new("second", "{}"),
    ]
}

fn section(
    cx: &mut TestAppContext,
    messages: Vec<GrpcMessage>,
    kind: Option<GrpcMethodType>,
    example: Option<&str>,
) -> (AnyWindowHandle, Host) {
    let (win, host) = host_section(cx, GrpcMessagesSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let example = example.map(str::to_owned);
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| {
            s.load(&messages, w, cx);
            s.set_method(kind, example, cx);
        })
    })
    .unwrap();
    frame(cx, win);
    (win, host)
}

fn last(cx: &mut TestAppContext, host: &Host) -> Option<Vec<GrpcMessage>> {
    host.read_with(cx, |h, _| {
        h.edits.iter().rev().find_map(|e| match e {
            Edit::GrpcMessages(m) => Some(m.clone()),
            _ => None,
        })
    })
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn loading_shows_one_card_per_message_without_sending(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two(), None, None);
    for i in 0..2usize {
        assert!(present(cx, win, ("grpc-message-title", i)), "{i}");
        assert!(present(cx, win, ("grpc-message-body", i)), "{i}");
    }
    assert!(!present(cx, win, ("grpc-message-title", 2usize)));
    assert!(!present(cx, win, ("grpc-message-example", 0usize)));
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 0);
}

#[gpui_kit::test]
fn add_and_remove_send_the_whole_list(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two(), None, None);
    click(cx, win, "grpc-message-add");
    let mut want = two();
    want.push(GrpcMessage::new("message 3", "{}"));
    assert_eq!(last(cx, &host), Some(want));
    click(cx, win, ("grpc-message-remove", 0usize));
    assert_eq!(
        last(cx, &host),
        Some(vec![
            GrpcMessage::new("second", "{}"),
            GrpcMessage::new("message 3", "{}")
        ])
    );
}

#[gpui_kit::test]
fn typing_a_body_sends_a_typed_edit(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two(), None, None);
    type_at_end(cx, win, None, ("grpc-message-body", 0usize), " ");
    cx.run_until_parked();
    assert_eq!(last(cx, &host).unwrap()[0].message, "{\"a\": 1} ");
    let typed = host.read_with(cx, |h, _| h.typed.last().copied().flatten());
    assert_eq!(typed.map(|(row, _)| row), Some(0));
}

#[gpui_kit::test]
fn a_title_commits_on_enter_not_per_keystroke(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two(), None, None);
    type_at_end(cx, win, None, ("grpc-message-title", 1usize), " one");
    cx.run_until_parked();
    assert_eq!(last(cx, &host), None, "nothing is sent while typing");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(last(cx, &host).unwrap()[1].title, "second one");
}

#[gpui_kit::test]
fn removing_a_card_keeps_typing_on_the_card_now_there(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two(), None, None);
    click(cx, win, ("grpc-message-remove", 0usize));
    type_at_end(cx, win, None, ("grpc-message-body", 0usize), "x");
    cx.run_until_parked();
    assert_eq!(
        last(cx, &host),
        Some(vec![GrpcMessage::new("second", "{}x")])
    );
}

#[gpui_kit::test]
fn a_load_with_fewer_messages_drops_the_extra_cards(cx: &mut TestAppContext) {
    let (win, host) = section(cx, two(), None, None);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let one = vec![GrpcMessage::new("only", "{\"b\": 2}")];
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&one, w, cx)))
        .unwrap();
    frame(cx, win);
    assert!(!present(cx, win, ("grpc-message-title", 1usize)));
    type_at_end(cx, win, None, ("grpc-message-body", 0usize), " ");
    cx.run_until_parked();
    assert_eq!(
        last(cx, &host),
        Some(vec![GrpcMessage::new("only", "{\"b\": 2} ")])
    );
}

#[gpui_kit::test]
fn use_example_fills_that_card_and_unsent_cards_are_marked(cx: &mut TestAppContext) {
    let example = "{\n  \"id\": \"\"\n}";
    let (win, host) = section(cx, two(), Some(GrpcMethodType::Unary), Some(example));
    assert!(!present(cx, win, ("grpc-message-unsent", 0usize)));
    assert!(present(cx, win, ("grpc-message-unsent", 1usize)));
    click(cx, win, ("grpc-message-example", 1usize));
    assert_eq!(last(cx, &host).unwrap()[1].message, example);

    let (win, _host) = section(
        cx,
        two(),
        Some(GrpcMethodType::BidiStreaming),
        Some(example),
    );
    assert!(!present(cx, win, ("grpc-message-unsent", 1usize)));
}
