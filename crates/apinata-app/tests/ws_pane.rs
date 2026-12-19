//! A WebSocket item opens in a tab: its view, its sections, its message list and settings.

use crate::support;

use apinata_app::request_editor::{Section, SendRequest};
use apinata_app::send_model::SendState;
use apinata_app::ws_model::WsPhase;
use apinata_core::RequestKind;
use gpui_kit::AppContext as _;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use support::*;

pub const ECHO: &str = "info:\n  name: Echo\n  type: websocket\n  seq: 5\n\nwebsocket:\n  url: ws://127.0.0.1:9/ws\n  message:\n    - title: hello\n      selected: true\n      message:\n        type: text\n        data: hi\n    - title: ping\n      selected: false\n      message:\n        type: json\n        data: \"{\\\"op\\\":1}\"\n  auth: inherit\n";

pub fn echo_tree(extra: &str) -> tempfile::TempDir {
    let echo = format!("{ECHO}{extra}");
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("echo.yml", &echo),
        ("a.yml", &request("a", "http://x/0")),
    ])
}

#[gpui_kit::test]
fn a_websocket_item_has_a_view_and_opens_in_a_tab(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let view = view_of(cx, &ws, &root, "echo.yml");
    assert_eq!(view.kind, RequestKind::Websocket);
    assert_eq!(view.url, "ws://127.0.0.1:9/ws");
    let w = view.ws.as_ref().expect("a WebSocket view");
    let titles: Vec<_> = (w.messages.iter())
        .map(|m| (m.title.as_str(), m.selected, m.message_type.as_str()))
        .collect();
    assert_eq!(titles, [("hello", true, "text"), ("ping", false, "json")]);
    assert_eq!((w.settings.timeout, w.settings.keep_alive_interval), (0, 0));
    assert!(view_of(cx, &ws, &root, "a.yml").ws.is_none());
    open_tab(cx, &ws, &root, "echo.yml");
    assert_eq!(tab_names(cx, &ws), ["echo.yml"]);
    let before = std::fs::read(col.path().join("echo.yml")).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(col.path().join("echo.yml")).unwrap(), before);
}

fn has(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    shown(cx, win, id)
}

fn click(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_websocket_tab_shows_its_own_sections_and_no_method_or_send(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    for s in [
        Section::Messages,
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Docs,
        Section::Settings,
    ] {
        assert!(has(cx, win, ("section", s as usize)), "{s:?} is offered");
    }
    for s in [
        Section::Params,
        Section::Body,
        Section::Script,
        Section::Assertions,
    ] {
        assert!(
            !has(cx, win, ("section", s as usize)),
            "{s:?} is not offered"
        );
    }
    assert!(has(cx, win, "ws-messages"), "the tab opens on its messages");
    assert!(has(cx, win, "ws-tag"));
    assert!(!has(cx, win, "method"));
    assert!(!has(cx, win, "send-button"));
    assert!(has(cx, win, "ws-connect"));
    assert!(has(cx, win, "ws-log"));
    assert_eq!(Section::for_kind(RequestKind::Http), &Section::ALL[..]);
}

#[gpui_kit::test]
fn an_http_tab_keeps_every_section_and_no_messages(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "a.yml", false);
    assert!(!has(cx, win, ("section", Section::Messages as usize)));
    assert!(has(cx, win, ("section", Section::Params as usize)));
    assert!(has(cx, win, "send-button"));
}

#[gpui_kit::test]
fn url_header_and_var_edits_of_a_websocket_tab_reach_the_view(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    type_at_end(cx, win, None, "url", "?room=1");
    click(cx, win, ("section", Section::Headers as usize));
    type_at_end(cx, win, Some("headers"), ("kv-name", 0usize), "X-A");
    assert!(
        !has(cx, win, "default-headers"),
        "no HTTP default-header switches"
    );
    click(cx, win, ("section", Section::Vars as usize));
    type_at_end(cx, win, Some("vars"), ("kv-name", 0usize), "token");
    assert!(
        !has(cx, win, "post-response-vars"),
        "no post-response table"
    );
    cx.run_until_parked();
    let view = view_of(cx, &ws, &root, "echo.yml");
    assert_eq!(view.url, "ws://127.0.0.1:9/ws?room=1");
    assert!(view.params.is_empty(), "a WebSocket URL never syncs params");
    assert_eq!(view.headers[0].name, "X-A");
    assert_eq!(view.vars[0].name, "token");
    assert!(view.dirty);
}

#[gpui_kit::test]
fn the_send_action_connects_instead_of_planning_an_http_send(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.send(&SendRequest, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let idle = editor.read_with(cx, |e, cx| {
        matches!(e.send_model().read(cx).state(), SendState::Idle)
    });
    assert!(idle, "nothing was planned or sent");
    // Nothing listens on port 9, so the connect attempt ends refused.
    let model = editor.read_with(cx, |e, _| e.ws_model().clone());
    assert_eq!(
        model.read_with(cx, |m, _| m.attempt()),
        1,
        "a connect was tried"
    );
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.phase(), WsPhase::Failed(_)))
    });
}

#[gpui_kit::test]
fn the_scripts_strip_shows_for_any_phase_in_every_section(cx: &mut TestAppContext) {
    for phase in ["before-request", "after-response", "tests"] {
        let col = echo_tree(&format!(
            "runtime:\n  scripts:\n    - type: {phase}\n      code: x()\n"
        ));
        let (_state, ws, root) = open_dir(cx, &col);
        let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
        assert!(has(cx, win, "ws-scripts-note"), "{phase}");
        click(cx, win, ("section", Section::Headers as usize));
        assert!(
            has(cx, win, "ws-scripts-note"),
            "{phase}, under the URL bar in every section"
        );
        assert!(
            !has(cx, win, ("section", Section::Script as usize)),
            "the Scripts tab stays hidden"
        );
    }
    let col = echo_tree("runtime:\n  scripts:\n    - type: tests\n      code: \"  \"\n");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    assert!(!has(cx, win, "ws-scripts-note"), "blank code is no script");
}

#[gpui_kit::test]
fn a_reload_that_changes_the_kind_moves_to_a_section_of_the_new_kind(cx: &mut TestAppContext) {
    use apinata_app::command::Command;
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    let path = col.path().join("echo.yml");
    let reload = |cx: &mut TestAppContext, text: &str| {
        std::fs::write(&path, text).unwrap();
        ws.update(cx, |w, cx| {
            w.send(&root, Command::Reload(vec![path.clone()]), cx)
        });
        cx.run_until_parked();
    };
    reload(cx, &request("echo", "http://x/1"));
    assert_eq!(editor.read_with(cx, |e, _| e.section()), Section::Params);
    assert!(has(cx, win, "params"), "the HTTP tab draws its params");
    assert!(!has(cx, win, "ws-messages"));
    reload(cx, ECHO);
    assert_eq!(editor.read_with(cx, |e, _| e.section()), Section::Messages);
    assert!(
        has(cx, win, "ws-messages"),
        "the WebSocket tab draws its messages"
    );
    assert!(!has(cx, win, "params"));
}

#[gpui_kit::test]
fn a_websocket_tab_offers_no_generate_code(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    assert!(!has(cx, win, "generate-code-button"));
    let (win, _editor) = editor_for(cx, &ws, &root, "a.yml", false);
    assert!(has(cx, win, "generate-code-button"));
}

#[gpui_kit::test]
fn snippets_and_schema_tests_leave_a_websocket_tab_alone(cx: &mut TestAppContext) {
    use apinata_app::body_view::SchemaTest;
    use apinata_core::{ScriptPhase, script_snippets};
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    let snip = &script_snippets()[0];
    let added = cx
        .update_window(win, |_, w, cx| {
            editor.update(cx, |e, cx| {
                e.insert_snippet(ScriptPhase::Tests, snip, w, cx)
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!added, "no snippet goes into a hidden script editor");
    let body = editor.read_with(cx, |e, cx| e.response().read(cx).body().clone());
    body.update(cx, |_, cx| cx.emit(SchemaTest("{\"a\":1}".into())));
    cx.run_until_parked();
    assert_eq!(editor.read_with(cx, |e, _| e.section()), Section::Messages);
    let tests = editor.read_with(cx, |e, cx| {
        let script = e.script().read(cx);
        script
            .code(ScriptPhase::Tests)
            .map(|c| c.read(cx).value().to_string())
            .unwrap_or_default()
    });
    assert!(tests.is_empty(), "the tests script is untouched: {tests:?}");
    assert!(view_of(cx, &ws, &root, "echo.yml").scripts.tests.is_empty());
}

fn messages(
    cx: &mut TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) -> Vec<(String, bool, String, String)> {
    let view = view_of(cx, ws, root, "echo.yml");
    (view.ws.clone().unwrap().messages.into_iter())
        .map(|m| (m.title, m.selected, m.message_type, m.data))
        .collect()
}

#[gpui_kit::test]
fn add_select_reorder_and_remove_edit_the_list(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    click(cx, win, "ws-message-add");
    let m = messages(cx, &ws, &root);
    assert_eq!(m.len(), 3);
    assert_eq!(
        m[2],
        (
            String::from("message 3"),
            true,
            String::from("json"),
            String::new()
        )
    );
    click(cx, win, ("ws-message", 0usize));
    click(cx, win, "ws-message-down");
    let titles: Vec<(String, bool)> = messages(cx, &ws, &root)
        .into_iter()
        .map(|m| (m.0, m.1))
        .collect();
    let want =
        [("ping", false), ("hello", true), ("message 3", false)].map(|(t, s)| (t.to_owned(), s));
    assert_eq!(titles, want);
    click(cx, win, "ws-message-remove");
    let titles: Vec<_> = messages(cx, &ws, &root).into_iter().map(|m| m.0).collect();
    assert_eq!(titles, ["ping", "message 3"]);
    assert!(view_of(cx, &ws, &root, "echo.yml").dirty);
}

#[gpui_kit::test]
fn undo_restores_the_message_list_and_selection(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    let before = messages(cx, &ws, &root);
    click(cx, win, ("ws-message", 1usize));
    assert!(messages(cx, &ws, &root)[1].1, "ping is selected");
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.undo_edit(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root), before);
}

#[gpui_kit::test]
fn a_title_commits_on_enter_with_its_inner_space(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    type_at_end(cx, win, Some("ws-messages"), "ws-message-title", " ");
    cx.run_until_parked();
    assert_eq!(
        messages(cx, &ws, &root)[0].0,
        "hello",
        "nothing is sent while typing"
    );
    cx.update_window(win, |_, w, cx| {
        w.input("world", cx);
        w.press("enter", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].0, "hello world");
}

#[gpui_kit::test]
fn the_type_picker_sets_and_lists_an_unknown_type(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    let section = editor.read_with(cx, |e, _| e.ws_messages().clone());
    cx.update_window(win, |_, w, cx| {
        section.update(cx, |s, cx| s.set_type("protobuf", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].2, "protobuf");
    assert!(has(cx, win, "ws-message-type"));
}

#[gpui_kit::test]
fn typing_on_after_enter_survives_the_echo(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    type_at_end(cx, win, Some("ws-messages"), "ws-message-title", " there");
    // The commit goes out when the Enter's update ends; the echo arrives only once parked.
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.update_window(win, |_, w, cx| w.input(" now", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].0, "hello there");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        messages(cx, &ws, &root)[0].0,
        "hello there now",
        "the echo of the first commit kept the text typed after it"
    );
}

#[gpui_kit::test]
fn a_title_commits_when_the_field_loses_focus(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    // Focus events carry no paths while the window is inactive, and a blur is seen by
    // comparing drawn frames, so the window is activated and each focus change drawn.
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    type_at_end(cx, win, Some("ws-messages"), "ws-message-title", " world");
    frame(cx, win);
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].0, "hello");
    type_at_end(cx, win, None, "url", "");
    frame(cx, win);
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].0, "hello world");
}

#[gpui_kit::test]
fn the_type_picker_lists_an_unknown_type_beside_the_known_ones(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    let section = editor.read_with(cx, |e, _| e.ws_messages().clone());
    cx.update_window(win, |_, w, cx| {
        section.update(cx, |s, cx| s.set_type("protobuf", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    click(cx, win, "ws-message-type");
    frame(cx, win);
    for t in ["text", "json", "xml", "protobuf"] {
        assert!(has(cx, win, format!("ws-message-type-option-{t}")), "{t}");
    }
}

fn save(
    cx: &mut TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) {
    use apinata_app::command::{Command, Target};
    ws.update(cx, |w, cx| {
        w.send(root, Command::Save(Target::Request(ip("echo.yml"))), cx)
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn typing_data_edits_the_selected_message_and_saves(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    type_at_end(cx, win, Some("ws-messages"), "ws-message-data", " there");
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].3, "hi there");
    save(cx, &ws, &root);
    let text = std::fs::read_to_string(col.path().join("echo.yml")).unwrap();
    assert!(text.contains("data: hi there\n"), "{text}");
}

#[gpui_kit::test]
fn an_unknown_type_survives_a_data_edit_and_a_save(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    let section = editor.read_with(cx, |e, _| e.ws_messages().clone());
    cx.update_window(win, |_, w, cx| {
        section.update(cx, |s, cx| s.set_type("protobuf", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    type_at_end(cx, win, Some("ws-messages"), "ws-message-data", "!");
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].2, "protobuf");
    assert_eq!(messages(cx, &ws, &root)[0].3, "hi!");
    assert!(
        !has(cx, win, "ws-message-beautify"),
        "no layout for an unknown type"
    );
    save(cx, &ws, &root);
    let text = std::fs::read_to_string(col.path().join("echo.yml")).unwrap();
    assert!(
        text.contains("type: protobuf\n        data: hi!\n"),
        "{text}"
    );
}

#[gpui_kit::test]
fn beautify_lays_out_json_data(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    click(cx, win, ("ws-message", 1usize));
    click(cx, win, "ws-message-beautify");
    let want = apinata_app::body_text::beautify_json("{\"op\":1}").unwrap();
    assert_eq!(messages(cx, &ws, &root)[1].3, want);
}

#[gpui_kit::test]
fn beautify_keeps_data_that_does_not_parse_and_says_why(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    click(cx, win, ("ws-message", 1usize));
    type_at_end(cx, win, Some("ws-messages"), "ws-message-data", "x");
    cx.run_until_parked();
    click(cx, win, "ws-message-beautify");
    assert_eq!(messages(cx, &ws, &root)[1].3, "{\"op\":1}x");
    assert!(has(cx, win, "ws-message-beautify-error"));
}

fn replace(cx: &mut TestAppContext, win: gpui_kit::AnyWindowHandle, id: &'static str, text: &str) {
    cx.update_window(win, |_, w, cx| {
        w.within("settings").click(id, cx);
        w.press(&secondary("a"), cx);
        w.input(text, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn settings_edit_timeout_and_keep_alive(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    click(cx, win, ("section", Section::Settings as usize));
    replace(cx, win, "ws-timeout", "1500");
    replace(cx, win, "ws-keep-alive", "20");
    let s = view_of(cx, &ws, &root, "echo.yml")
        .ws
        .clone()
        .unwrap()
        .settings;
    assert_eq!((s.timeout, s.keep_alive_interval), (1500, 20));
    replace(cx, win, "ws-timeout", "x");
    assert!(has(cx, win, "ws-settings-error"));
    let s = view_of(cx, &ws, &root, "echo.yml")
        .ws
        .clone()
        .unwrap()
        .settings;
    assert_eq!(s.timeout, 1500, "invalid text sends nothing");
}

#[gpui_kit::test]
fn changing_the_wrap_default_reaches_the_message_editor(cx: &mut TestAppContext) {
    use apinata_app::app::AppState;
    let col = echo_tree("");
    let st = started(cx, &col);
    let (win, editor) = editor_for(cx, &st.ws, &st.root, "echo.yml", false);
    frame(cx, win);
    let section = editor.read_with(cx, |e, _| e.ws_messages().clone());
    assert!(section.read_with(cx, |s, _| s.wrap()));
    let settings = cx.update(|cx| cx.global::<AppState>().settings.clone());
    settings.update(cx, |p, cx| p.update(cx, |s| s.wrap_editors = false));
    frame(cx, win);
    assert!(!section.read_with(cx, |s, _| s.wrap()));
}

#[gpui_kit::test]
fn an_unrelated_edit_keeps_the_beautify_error_until_the_message_changes(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    click(cx, win, ("ws-message", 1usize));
    type_at_end(cx, win, Some("ws-messages"), "ws-message-data", "x");
    cx.run_until_parked();
    click(cx, win, "ws-message-beautify");
    assert!(has(cx, win, "ws-message-beautify-error"));
    type_at_end(cx, win, None, "url", "1");
    cx.run_until_parked();
    assert!(view_of(cx, &ws, &root, "echo.yml").url.ends_with("/ws1"));
    assert!(
        has(cx, win, "ws-message-beautify-error"),
        "a URL edit's snapshot leaves the error"
    );
    click(cx, win, ("ws-message", 0usize));
    assert!(!has(cx, win, "ws-message-beautify-error"));
}

#[gpui_kit::test]
fn the_data_editor_undoes_a_beautify(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    click(cx, win, ("ws-message", 1usize));
    click(cx, win, "ws-message-beautify");
    assert_ne!(messages(cx, &ws, &root)[1].3, "{\"op\":1}");
    cx.update_window(win, |_, w, cx| {
        w.within("ws-messages")
            .click_at("ws-message-data", code_at(), cx);
        w.press(&key("z"), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[1].3, "{\"op\":1}");
}

#[gpui_kit::test]
fn consecutive_data_keystrokes_undo_as_one_step(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    type_at_end(cx, win, Some("ws-messages"), "ws-message-data", " ");
    cx.run_until_parked();
    for k in ["t", "h", "e", "r", "e"] {
        cx.update_window(win, |_, w, cx| w.input(k, cx)).unwrap();
        cx.run_until_parked();
    }
    assert_eq!(messages(cx, &ws, &root)[0].3, "hi there");
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.undo_edit(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(messages(cx, &ws, &root)[0].3, "hi");
}

#[gpui_kit::test]
fn a_cleared_title_shows_the_saved_default_and_reloads_as_it(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    replace_input(cx, win, Some("ws-messages"), "ws-message-title", "");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(messages(cx, &ws, &root)[0].0, "message 1");
    assert_eq!(
        drawn_text(cx, win, "ws-message-title"),
        "message 1",
        "the field shows the title the list holds"
    );
    save(cx, &ws, &root);
    let text = std::fs::read_to_string(col.path().join("echo.yml")).unwrap();
    assert!(text.contains("    - title: message 1\n"), "{text}");

    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    assert_eq!(messages(cx, &ws, &root)[0].0, "message 1");
    assert_eq!(drawn_text(cx, win, "ws-message-title"), "message 1");
}

#[gpui_kit::test]
fn a_trimmed_title_shows_as_saved(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    replace_input(cx, win, Some("ws-messages"), "ws-message-title", "  hey  ");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(messages(cx, &ws, &root)[0].0, "hey");
    assert_eq!(drawn_text(cx, win, "ws-message-title"), "hey");
}

#[gpui_kit::test]
fn the_message_title_marks_hidden_characters(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = editor_for(cx, &ws, &root, "echo.yml", false);
    assert_marks_hidden(cx, win, "ws-message-title");
}
