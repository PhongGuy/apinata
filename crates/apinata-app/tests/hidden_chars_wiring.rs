//! Every editable code editor marks hidden characters: typing one into it brings up the note
//! under that editor, the bytes it holds stay as typed, and a save writes them unchanged.

use crate::support;
use crate::support::Opened as _;

use apinata_app::command::{Command, Target};
use apinata_app::request_editor::Section;
use apinata_app::script_section::{ScriptErrorNote, ScriptSection};
use apinata_core::BodySpec;
use apinata_core::ScriptPhase::{PostResponse, PreRequest};
use gpui_kit::component::input::EditorState;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, ElementId, Entity, TestAppContext, WindowOptions,
};
use std::path::PathBuf;
use std::time::Duration;
use support::*;

const RLO: &str = "a\u{202e}bc";

// Lets the kit's wait before it asks for hints pass, then draws what came back.
fn hinted(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.executor().advance_clock(Duration::from_millis(200));
    frame(cx, win);
    frame(cx, win);
}

// Types an override into the editor `id` and waits for its hint.
fn type_override(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<ElementId>) {
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.click_at(id, code_at(), cx);
        w.input("\u{202e}", cx);
    })
    .unwrap();
    hinted(cx, win);
}

// Puts an override into `state` as a load would and waits for its hint.
fn load_override(cx: &mut TestAppContext, win: AnyWindowHandle, state: &Entity<EditorState>) {
    cx.update_window(win, |_, w, cx| {
        state.update(cx, |s, cx| s.set_value(RLO, w, cx))
    })
    .unwrap();
    hinted(cx, win);
}

#[gpui_kit::test]
fn the_body_editor_shows_the_note(cx: &mut TestAppContext) {
    use apinata_app::body_section::BodySection;
    let (win, host) = host_section(cx, |w, cx| BodySection::new(PathBuf::from("/c"), w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&BodySpec::Json("{}".into()), w, cx))
    })
    .unwrap();
    hinted(cx, win);
    assert!(!shown(cx, win, "body-hidden"));
    type_override(cx, win, "body-code");
    assert!(shown(cx, win, "body-hidden"));
    let text = s.read_with(cx, |s, cx| s.code().read(cx).value().to_string());
    assert!(text.contains('\u{202e}') && text.len() == 5, "{text:?}");
}

#[gpui_kit::test]
fn the_graphql_editors_show_their_notes(cx: &mut TestAppContext) {
    use apinata_app::graphql_section::GraphqlSection;
    let (win, host) = host_section(cx, GraphqlSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let (query, variables) = s.read_with(cx, |s, _| (s.query().clone(), s.variables().clone()));
    load_override(cx, win, &query);
    assert!(shown(cx, win, "graphql-query-hidden"));
    assert!(!shown(cx, win, "graphql-variables-hidden"));
    load_override(cx, win, &variables);
    assert!(shown(cx, win, "graphql-variables-hidden"));
}

#[gpui_kit::test]
fn a_script_editor_shows_the_note_beside_its_error_mark(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    let code = apinata_app::snapshot::ScriptCode {
        pre_request: "let a = 1;\nlet b = '\u{202e}';\nthrow new Error('stop');".into(),
        ..Default::default()
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    hinted(cx, win);
    let note = format!("script-{}-code-hidden", PreRequest.as_str());
    assert!(shown(cx, win, note.clone()));
    s.update(cx, |s, cx| {
        let error = ScriptErrorNote {
            phase: PreRequest,
            text: "Pre-request script error, this request's script, line 3: Error: stop".into(),
            line: Some(3),
        };
        s.set_errors(&[error], cx)
    });
    hinted(cx, win);
    let underlined = s.read_with(cx, |s, cx| {
        let code = s.code(PreRequest).unwrap().read(cx);
        code.diagnostics().map_or(0, |d| d.len())
    });
    assert_eq!(underlined, 1, "the error underline stays");
    assert!(shown(cx, win, "script-error"));
    assert!(shown(cx, win, note));
}

#[gpui_kit::test]
fn the_docs_editor_shows_the_note_only_while_editing(cx: &mut TestAppContext) {
    use apinata_app::settings_section::{DocsMode, DocsSection};
    let (win, host) = host_section(cx, DocsSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let state = s.read_with(cx, |s, _| s.code().clone());
    load_override(cx, win, &state);
    assert!(shown(cx, win, "docs-hidden"));
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.set_mode(DocsMode::Preview, w, cx))
    })
    .unwrap();
    assert!(!shown(cx, win, "docs-hidden"));
}

#[gpui_kit::test]
fn the_websocket_message_editor_shows_the_note(cx: &mut TestAppContext) {
    use apinata_app::ws_messages_section::WsMessagesSection;
    let (win, host) = host_section(cx, WsMessagesSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let mut hello = apinata_core::WsMessage::new("hello", "text", "hi");
    hello.selected = true;
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&[hello], w, cx))
    })
    .unwrap();
    frame(cx, win);
    type_override(cx, win, "ws-message-data");
    assert!(shown(cx, win, "ws-message-hidden"));
}

#[gpui_kit::test]
fn a_socket_io_event_editor_shows_the_note(cx: &mut TestAppContext) {
    use apinata_app::sio_messages_section::SioMessagesSection;
    let (win, host) = host_section(cx, SioMessagesSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let messages = vec![apinata_core::SioMessage::new("hello", "echo", "[\"hi\"]")];
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&messages, w, cx))
    })
    .unwrap();
    frame(cx, win);
    type_override(cx, win, ("sio-message-args", 0usize));
    assert!(shown(cx, win, "sio-message-hidden-0"));
}

#[gpui_kit::test]
fn the_socket_io_auth_editor_shows_the_note(cx: &mut TestAppContext) {
    use apinata_app::sio_settings_section::SioSettingsSection;
    let (win, host) = host_section(cx, SioSettingsSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let view = apinata_app::snapshot::SioView {
        namespace: "/chat".into(),
        path: "/socket.io/".into(),
        connect_auth: Some("{\"t\": 1}".into()),
        settings: apinata_core::SioSettings::new(0, 10000),
        messages: Vec::new(),
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&view, w, cx)))
        .unwrap();
    frame(cx, win);
    type_override(cx, win, "sio-connect-auth");
    assert!(shown(cx, win, "sio-connect-auth-hidden"));
}

#[gpui_kit::test]
fn a_grpc_message_editor_shows_the_note(cx: &mut TestAppContext) {
    use apinata_app::grpc_messages_section::GrpcMessagesSection;
    let (win, host) = host_section(cx, GrpcMessagesSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let messages = vec![apinata_core::GrpcMessage::new("first", "{\"a\": 1}")];
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&messages, w, cx))
    })
    .unwrap();
    frame(cx, win);
    type_override(cx, win, ("grpc-message-body", 0usize));
    assert!(shown(cx, win, "grpc-message-hidden-0"));
}

#[gpui_kit::test]
fn a_tables_bulk_editor_shows_the_note(cx: &mut TestAppContext) {
    use apinata_app::kv_table::{KvRow, KvTable};
    support::init(cx);
    let (win, table) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| {
                    let mut table = KvTable::new(w, cx);
                    let row = KvRow {
                        name: "a".into(),
                        value: RLO.into(),
                        enabled: true,
                        ..KvRow::default()
                    };
                    table.load(vec![row], w, cx);
                    table
                })
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("kv-bulk-toggle", cx))
        .unwrap();
    hinted(cx, win);
    assert!(shown(cx, win, "kv-bulk-hidden"));
    assert_eq!(table.read_with(cx, |t, cx| t.rows(cx))[0].value, RLO);
}

fn request_with_body(text: &str) -> String {
    format!(
        "info:\n  name: j\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"http://127.0.0.1:9/j\"\n  body:\n    type: text\n    data: '{text}'\n"
    )
}

#[gpui_kit::test]
fn opening_a_body_with_an_override_changes_nothing_and_a_save_keeps_its_bytes(
    cx: &mut TestAppContext,
) {
    let file = request_with_body(RLO);
    let col = write_tree(&[("opencollection.yml", ROOT), ("j.yml", &file)]);
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "j.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click(("section", Section::Body as usize), cx);
    })
    .unwrap();
    hinted(cx, s.win);
    assert!(shown(cx, s.win, "body-hidden"));
    let dirty = |cx: &mut TestAppContext| {
        let snap = ws_snap(cx, &s.ws, &s.root);
        let row = snap.content.rows.iter().find(|r| r.path == ip("j.yml"));
        row.expect("a row").dirty
    };
    assert!(!dirty(cx), "a hint is no edit");
    assert_eq!(
        view_of(cx, &s.ws, &s.root, "j.yml").body,
        BodySpec::Text(RLO.into())
    );
    assert_eq!(
        std::fs::read_to_string(col.path().join("j.yml")).unwrap(),
        file
    );

    // An edit elsewhere in the body and a save: the override goes back to disk as it came.
    cx.update_window(s.win, |_, w, cx| {
        w.within("body").click_at("body-code", code_at(), cx);
        w.press("end", cx);
        w.input("d", cx);
    })
    .unwrap();
    hinted(cx, s.win);
    assert!(dirty(cx));
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, Command::Save(Target::Request(ip("j.yml"))), cx)
    });
    let path = col.path().join("j.yml");
    wait_for(cx, "the save", |_| {
        std::fs::read_to_string(&path).is_ok_and(|disk| disk != file)
    });
    let disk = std::fs::read_to_string(&path).unwrap();
    // The writer lays the file out its own way; the override itself goes back as its bytes.
    assert!(disk.contains("    data: a\u{202e}bcd\n"), "{disk:?}");
    assert_eq!(disk.matches('\u{202e}').count(), 1);
}

#[gpui_kit::test]
fn the_import_curl_editor_shows_the_note(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://127.0.0.1:9/a")),
    ]);
    let s = started(cx, &col);
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(Box::new(apinata_app::shell::ImportCurl), cx);
    })
    .unwrap();
    frame(cx, s.win);
    replace_code(
        cx,
        s.win,
        None,
        "import-curl-input",
        "curl http://127.0.0.1:9/\u{202e}a",
    );
    hinted(cx, s.win);
    assert!(shown(cx, s.win, "import-curl-hidden"));
}

#[gpui_kit::test]
fn the_response_body_editor_shows_the_note(cx: &mut TestAppContext) {
    use apinata_app::body_view::BodyView;
    let sent = send_once(
        cx,
        wiremock::ResponseTemplate::new(200)
            .set_body_raw("{\"a\":\"x\u{202e}y\"}", "application/json"),
        "",
    );
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let result = sent.result.clone();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(result), w, cx))
    })
    .unwrap();
    hinted(cx, win);
    assert!(shown(cx, win, "body-editor-hidden"));
}
