//! The Messages section of a gRPC tab: edits reach the file, undo restores the list, a legacy
//! string message keeps its bytes until edited, and the proto schema feeds the example.

use crate::support;

use apinata_app::command::{Command, Target};
use apinata_app::request_editor::Section;
use apinata_core::GrpcMessage;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, ScrollDelta, ScrollEvent, TestAppContext};
use gpui_kit::{InputEvent as _, point, px, size};
use support::*;

const PLAIN: &str = "info:\n  name: Plain\n  type: grpc\n  seq: 2\n\ngrpc:\n  url: localhost:50051\n  method: /pkg.Service/Call\n  methodType: unary\n  message: '{\"a\": 1}'\n";
const PROTO: &str = "syntax = \"proto3\";\npackage echo;\nservice Echo {\n  rpc Unary(Req) returns (Req);\n  rpc Watch(Req) returns (stream Req);\n}\nmessage Req { string id = 1; }\n";
const WATCH: &str = "info:\n  name: Watch\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: grpc://127.0.0.1:9\n  method: /echo.Echo/Watch\n  protoFilePath: protos/echo.proto\n  message:\n    - title: one\n      message: \"{}\"\n    - title: two\n      message: \"{}\"\n  auth: inherit\n";

fn messages(
    cx: &mut TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
    rel: &str,
) -> Vec<GrpcMessage> {
    view_of(cx, ws, root, rel)
        .grpc
        .clone()
        .expect("a gRPC view")
        .messages
}

fn save(
    cx: &mut TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
    rel: &str,
) {
    ws.update(cx, |w, cx| {
        w.send(root, Command::Save(Target::Request(ip(rel))), cx)
    });
    cx.run_until_parked();
}

// A gRPC tab opens on Method; pick the Messages tab before touching a card.
fn show_messages(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Messages as usize), cx)
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, win);
}

#[gpui_kit::test]
fn a_plain_string_message_keeps_its_bytes_until_edited(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", PLAIN)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "g.yml", false);
    assert!(shown(cx, win, ("section", Section::Messages as usize)));
    show_messages(cx, win);
    assert_eq!(editor.read_with(cx, |e, _| e.section()), Section::Messages);
    save(cx, &ws, &root, "g.yml");
    assert_eq!(
        std::fs::read_to_string(col.path().join("g.yml")).unwrap(),
        PLAIN
    );

    type_at_end(
        cx,
        win,
        Some("grpc-messages"),
        ("grpc-message-body", 0usize),
        " ",
    );
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root, "g.yml")[0].message, "{\"a\": 1} ");
    assert_eq!(
        editor.read_with(cx, |e, _| e.section()),
        Section::Messages,
        "the echo's refresh keeps the section"
    );
    save(cx, &ws, &root, "g.yml");
    let text = std::fs::read_to_string(col.path().join("g.yml")).unwrap();
    assert!(
        text.contains("  message:\n    - title: message 1\n      message: '{\"a\": 1} '\n"),
        "{text}"
    );
}

#[gpui_kit::test]
fn undo_restores_the_message_list(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", PLAIN)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "g.yml", false);
    let before = messages(cx, &ws, &root, "g.yml");
    show_messages(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("grpc-messages").click("grpc-message-add", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root, "g.yml").len(), 2);
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.undo_edit(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root, "g.yml"), before);
}

#[gpui_kit::test]
fn the_proto_schema_feeds_the_example_and_the_unsent_mark(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("protos/echo.proto", PROTO),
        ("w.yml", WATCH),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "w.yml", false);
    let section = editor.read_with(cx, |e, _| e.grpc_messages().clone());
    wait_real(cx, |cx| section.read_with(cx, |s, _| s.example().is_some()));
    let example = section.read_with(cx, |s, _| s.example().unwrap().to_owned());
    show_messages(cx, win);
    // No methodType in the file: the schema says Watch is server-streaming.
    assert!(!shown(cx, win, ("grpc-message-unsent", 0usize)));
    assert!(shown(cx, win, ("grpc-message-unsent", 1usize)));
    cx.update_window(win, |_, w, cx| {
        w.within("grpc-messages")
            .click(("grpc-message-example", 1usize), cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root, "w.yml")[1].message, example);
}

// Each card's body editor has a fixed height, so a long list outgrows a short pane and the
// pane must scroll down to the last card and the Add button.
#[gpui_kit::test]
fn many_cards_scroll_to_the_add_button(cx: &mut TestAppContext) {
    let mut yaml = String::from(
        "info:\n  name: Many\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: grpc://127.0.0.1:9\n  method: /pkg.Service/Call\n  message:\n",
    );
    for n in 1..=8 {
        yaml.push_str(&format!("    - title: m{n}\n      message: \"{{}}\"\n"));
    }
    let col = write_tree(&[("opencollection.yml", ROOT), ("m.yml", &yaml)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "m.yml", false);
    gpui_kit::VisualTestContext::from_window(win, cx).simulate_resize(size(px(1200.), px(600.)));
    show_messages(cx, win);
    let centre = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let pane = w.find("section-body").bounds();
            let add = w.find("grpc-message-add").bounds();
            assert!(add.top() > pane.bottom(), "add {add:?} already in {pane:?}");
            pane.center()
        })
        .unwrap();
    cx.update_window(win, |_, w, cx| {
        w.dispatch_event(
            ScrollEvent {
                position: centre,
                delta: ScrollDelta::Lines(point(0., -1000.)),
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let pane = w.find("section-body").bounds();
        let add = w.find("grpc-message-add").bounds();
        assert!(
            add.bottom() <= pane.bottom() && add.top() >= pane.top(),
            "add {add:?} outside the pane {pane:?}"
        );
    })
    .unwrap();
}

const TWO: &str = "info:\n  name: Two\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: localhost:50051\n  method: /pkg.Service/Call\n  methodType: unary\n  message:\n    - title: one\n      message: \"{}\"\n    - title: two\n      message: \"{}\"\n  auth: inherit\n";

#[gpui_kit::test]
fn a_cleared_title_shows_the_saved_default_and_reloads_as_it(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("t.yml", TWO)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "t.yml", false);
    show_messages(cx, win);
    replace_input(
        cx,
        win,
        Some("grpc-messages"),
        ("grpc-message-title", 0usize),
        "",
    );
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(messages(cx, &ws, &root, "t.yml")[0].title, "message 1");
    assert_eq!(
        drawn_text(cx, win, ("grpc-message-title", 0usize)),
        "message 1",
        "the field shows the title the list holds"
    );
    save(cx, &ws, &root, "t.yml");
    let text = std::fs::read_to_string(col.path().join("t.yml")).unwrap();
    assert!(text.contains("    - title: message 1\n"), "{text}");

    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "t.yml", false);
    show_messages(cx, win);
    assert_eq!(messages(cx, &ws, &root, "t.yml")[0].title, "message 1");
    assert_eq!(
        drawn_text(cx, win, ("grpc-message-title", 0usize)),
        "message 1"
    );
}
