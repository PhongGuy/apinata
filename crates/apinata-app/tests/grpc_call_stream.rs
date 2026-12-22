//! Client and bidi calls: cards sent one at a time from the draft, End stream, send errors.

use crate::grpc_call::{Call, call_tab, data_of, phase, settled, start, wait_phase};
use crate::support::*;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::grpc_call_model::{GrpcCallPhase, START_FIRST, STREAM_CLOSED};
use apinata_core::GrpcMessage;
use gpui_kit::TestAppContext;

fn send_card(cx: &mut TestAppContext, t: &Call, rel: &str, index: usize) {
    let root = t.root.clone();
    t.model
        .update(cx, |m, cx| m.send_message(&root, ip(rel), index, cx));
}

fn error(cx: &mut TestAppContext, t: &Call) -> Option<String> {
    t.model
        .read_with(cx, |m, _| m.send_error().map(str::to_owned))
}

fn open_stream(cx: &mut TestAppContext, t: &Call, rel: &str) {
    assert!(start(cx, t, rel));
    wait_phase(cx, t, |p| *p == GrpcCallPhase::Open);
}

fn set_messages(cx: &mut TestAppContext, t: &Call, rel: &str, messages: Vec<GrpcMessage>) {
    let root = t.root.clone();
    let command = Command::Edit {
        target: Target::Request(ip(rel)),
        edit: Edit::GrpcMessages(messages),
    };
    t.ws.update(cx, |w, cx| w.send(&root, command, cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_stream_starts_without_sending(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "client.yml");
    assert!(t.model.read_with(cx, |m, _| m.streams_input()));
    assert!(data_of(cx, &t, false).is_empty());
}

#[gpui_kit::test]
fn cards_then_end_stream_get_the_joined_reply(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "client.yml");
    send_card(cx, &t, "client.yml", 1);
    send_card(cx, &t, "client.yml", 0);
    t.model.update(cx, |m, cx| m.half_close(cx));
    assert!(matches!(
        settled(cx, &t),
        GrpcCallPhase::Ended { status: 0, .. }
    ));
    let got = data_of(cx, &t, true);
    assert_eq!(got.len(), 1);
    assert!(got[0].contains("b,a"), "click order kept: {got:?}");
}

#[gpui_kit::test]
fn a_card_sends_its_unsaved_draft(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "bidi.yml");
    set_messages(
        cx,
        &t,
        "bidi.yml",
        vec![GrpcMessage::new("message 1", "{\"text\":\"edited\"}")],
    );
    send_card(cx, &t, "bidi.yml", 0);
    wait_real(cx, |cx| {
        data_of(cx, &t, true).iter().any(|d| d.contains("edited"))
    });
    assert_eq!(phase(cx, &t), GrpcCallPhase::Open, "the stream stays open");
}

#[gpui_kit::test]
fn a_card_that_does_not_fit_shows_why_and_the_stream_stays_open(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "bidi.yml");
    set_messages(
        cx,
        &t,
        "bidi.yml",
        vec![GrpcMessage::new("bad", "{\"nope\":1}")],
    );
    send_card(cx, &t, "bidi.yml", 0);
    wait_real(cx, |cx| error(cx, &t).is_some());
    assert!(
        error(cx, &t).unwrap().contains("nope"),
        "{:?}",
        error(cx, &t)
    );
    assert!(data_of(cx, &t, false).is_empty(), "nothing was sent");
    assert_eq!(phase(cx, &t), GrpcCallPhase::Open);
}

#[gpui_kit::test]
fn sends_outside_an_open_stream_say_why(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    send_card(cx, &t, "bidi.yml", 0);
    assert_eq!(error(cx, &t).as_deref(), Some(START_FIRST));
    open_stream(cx, &t, "bidi.yml");
    t.model.update(cx, |m, cx| m.half_close(cx));
    wait_phase(cx, &t, |p| *p != GrpcCallPhase::Open);
    if phase(cx, &t) == GrpcCallPhase::HalfClosed {
        send_card(cx, &t, "bidi.yml", 0);
        assert_eq!(error(cx, &t).as_deref(), Some(STREAM_CLOSED));
    }
    assert!(matches!(
        settled(cx, &t),
        GrpcCallPhase::Ended { status: 0, .. }
    ));
}

#[gpui_kit::test]
fn a_server_that_ends_the_stream_ends_the_call(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "client.yml");
    set_messages(
        cx,
        &t,
        "client.yml",
        vec![GrpcMessage::new("deny", "{\"text\":\"deny\"}")],
    );
    send_card(cx, &t, "client.yml", 0);
    assert!(matches!(
        settled(cx, &t),
        GrpcCallPhase::Ended { status: 7, .. }
    ));
}

#[gpui_kit::test]
fn a_card_sent_right_after_end_stream_says_the_stream_is_closed(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "client.yml");
    t.model.update(cx, |m, cx| m.half_close(cx));
    // The stream has not reported the half-close yet, and the card is refused all the same.
    send_card(cx, &t, "client.yml", 0);
    assert_eq!(error(cx, &t).as_deref(), Some(STREAM_CLOSED));
    assert!(matches!(
        settled(cx, &t),
        GrpcCallPhase::Ended { status: 0, .. }
    ));
    assert!(data_of(cx, &t, false).is_empty(), "the card never went out");
}

#[gpui_kit::test]
fn a_new_stream_after_end_stream_takes_cards_again(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "client.yml");
    t.model.update(cx, |m, cx| m.half_close(cx));
    settled(cx, &t);
    open_stream(cx, &t, "client.yml");
    send_card(cx, &t, "client.yml", 0);
    wait_real(cx, |cx| !data_of(cx, &t, false).is_empty());
    assert_eq!(error(cx, &t), None);
}

const HIDDEN_HINT: &str = "na\u{fffd}me holds hidden character U+200B; retype the placeholder";

fn hidden_placeholder() -> Vec<GrpcMessage> {
    vec![GrpcMessage::new("gap", "{\"text\":\"{{na\u{200b}me}}\"}")]
}

#[gpui_kit::test]
fn a_card_whose_placeholder_holds_a_hidden_character_says_so(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "bidi.yml");
    set_messages(cx, &t, "bidi.yml", hidden_placeholder());
    send_card(cx, &t, "bidi.yml", 0);
    wait_real(cx, |cx| error(cx, &t).is_some());
    let said = error(cx, &t).unwrap();
    assert!(said.contains(HIDDEN_HINT), "{said}");
    assert!(data_of(cx, &t, false).is_empty(), "nothing was sent");
}

#[gpui_kit::test]
fn a_unary_message_whose_placeholder_holds_a_hidden_character_says_so(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    set_messages(cx, &t, "unary.yml", hidden_placeholder());
    assert!(start(cx, &t, "unary.yml"));
    let GrpcCallPhase::Failed(reason) = settled(cx, &t) else {
        panic!("{:?}", phase(cx, &t))
    };
    assert!(reason.contains(HIDDEN_HINT), "{reason}");
    assert!(server.seen.all().is_empty(), "nothing reached the server");
}

const STOPPED_AT: &str =
    "message `gap` is not valid JSON: hidden character U+200B at line 1 column 9";

fn hidden_between_tokens() -> Vec<GrpcMessage> {
    vec![GrpcMessage::new("gap", "{\"text\":\u{200b}\"a\"}")]
}

#[gpui_kit::test]
fn a_card_that_is_not_json_names_the_hidden_character_that_broke_it(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    open_stream(cx, &t, "bidi.yml");
    set_messages(cx, &t, "bidi.yml", hidden_between_tokens());
    send_card(cx, &t, "bidi.yml", 0);
    wait_real(cx, |cx| error(cx, &t).is_some());
    let said = error(cx, &t).unwrap();
    assert!(said.contains(STOPPED_AT), "{said}");
    assert!(data_of(cx, &t, false).is_empty(), "nothing was sent");
}

#[gpui_kit::test]
fn a_unary_message_that_is_not_json_names_the_hidden_character(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let t = call_tab(cx, &server.url(false));
    set_messages(cx, &t, "unary.yml", hidden_between_tokens());
    assert!(start(cx, &t, "unary.yml"));
    let GrpcCallPhase::Failed(reason) = settled(cx, &t) else {
        panic!("{:?}", phase(cx, &t))
    };
    assert!(reason.contains(STOPPED_AT), "{reason}");
    assert!(server.seen.all().is_empty(), "nothing reached the server");
}
