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

fn bounds_of(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| w.find(id).bounds())
        .unwrap()
}

fn label_of(cx: &mut TestAppContext, win: AnyWindowHandle, id: &str) -> Option<String> {
    frame(cx, win);
    let id = ElementId::from(gpui_kit::SharedString::from(id.to_owned()));
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// Types an override into `editor` and deletes it again: the note `note` comes and goes, and
// the editor's bounds are the same before, with and after it.
fn the_editor_stays_put(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    editor: impl Into<ElementId>,
    note: &str,
) {
    let editor = editor.into();
    let before = bounds_of(cx, win, editor.clone());
    assert_eq!(label_of(cx, win, note), None);
    type_override(cx, win, editor.clone());
    assert_eq!(
        label_of(cx, win, note).as_deref(),
        Some("1 hidden character. First: U+202E on line 1")
    );
    assert_eq!(bounds_of(cx, win, editor.clone()), before, "with the note");
    cx.update_window(win, |_, w, cx| w.press("backspace", cx))
        .unwrap();
    hinted(cx, win);
    assert_eq!(label_of(cx, win, note), None);
    assert_eq!(bounds_of(cx, win, editor), before, "after the note");
}

#[gpui_kit::test]
fn the_note_in_the_body_toolbar_moves_no_editor(cx: &mut TestAppContext) {
    use apinata_app::body_section::BodySection;
    let (win, host) = host_section(cx, |w, cx| BodySection::new(PathBuf::from("/c"), w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    // XML has no row under the editor that an odd character could bring up.
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&BodySpec::Xml("<a/>".into()), w, cx))
    })
    .unwrap();
    hinted(cx, win);
    let bar = ["body-mode", "body-wrap-toggle"].map(|id| bounds_of(cx, win, id));
    the_editor_stays_put(cx, win, "body-code", "body-hidden");
    // With the note back in the toolbar, its own controls are where they were.
    type_override(cx, win, "body-code");
    let with = ["body-mode", "body-wrap-toggle"].map(|id| bounds_of(cx, win, id));
    assert_eq!(with, bar);
    let (chip, code) = (
        bounds_of(cx, win, "body-hidden"),
        bounds_of(cx, win, "body-code"),
    );
    assert!(
        chip.bottom() <= code.top(),
        "above the editor: {chip:?} {code:?}"
    );
    assert!(
        chip.left() >= bar[1].right(),
        "after Wrap: {chip:?} {bar:?}"
    );
}

#[gpui_kit::test]
fn the_note_in_a_script_toolbar_moves_no_editor(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    let code = apinata_app::snapshot::ScriptCode {
        pre_request: "let a = 1;".into(),
        ..Default::default()
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    hinted(cx, win);
    let editor = gpui_kit::SharedString::from(format!("script-{}-code", PreRequest.as_str()));
    let note = format!("{editor}-hidden");
    let wrap = bounds_of(cx, win, "script-wrap-toggle");
    the_editor_stays_put(cx, win, editor.clone(), &note);
    type_override(cx, win, editor);
    assert_eq!(bounds_of(cx, win, "script-wrap-toggle"), wrap);
}

#[gpui_kit::test]
fn the_reserved_row_under_the_socket_io_auth_editor_moves_nothing(cx: &mut TestAppContext) {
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
    hinted(cx, win);
    the_editor_stays_put(cx, win, "sio-connect-auth", "sio-connect-auth-hidden");
}

#[gpui_kit::test]
fn show_next_in_the_body_toolbar_works_from_the_keyboard(cx: &mut TestAppContext) {
    use apinata_app::body_section::BodySection;
    let (win, host) = host_section(cx, |w, cx| BodySection::new(PathBuf::from("/c"), w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&BodySpec::Json(RLO.into()), w, cx))
    })
    .unwrap();
    hinted(cx, win);
    tab_to(cx, win, "body-hidden-next");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, win);
    let picked = s.read_with(cx, |s, cx| s.code().read(cx).selected_range());
    assert_eq!(picked, 1..4);
}

#[gpui_kit::test]
fn the_response_bodys_note_and_its_value_button_do_not_overlap(cx: &mut TestAppContext) {
    use apinata_app::body_view::{BodyView, VALUE_ACTIONS};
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
    // Every row of the short body in turn: the first ones lie beside the corner controls.
    let editor = view.read_with(cx, |v, _| v.editor().clone());
    let text = editor.read_with(cx, |e, _| e.value().to_string());
    let mut seen = 0;
    for (at, _) in text.match_indices('"') {
        editor.update(cx, |e, cx| e.set_selected_range(at..at, cx));
        hinted(cx, win);
        let chip = bounds_of(cx, win, "body-editor-hidden");
        let actions = bounds_of(cx, win, "body-actions");
        assert!(actions.contains(&chip.origin), "{chip:?} in {actions:?}");
        let button = cx
            .update_window(win, |_, w, _| w.try_find(VALUE_ACTIONS).map(|b| b.bounds()))
            .unwrap();
        if let Some(button) = button {
            seen += 1;
            assert!(!button.intersects(&chip), "{button:?} over {chip:?}");
            assert!(!button.intersects(&actions), "{button:?} over {actions:?}");
        }
    }
    assert!(seen > 0, "the value button showed on some row of {text:?}");
}

// A pane this narrow has no room left in its toolbars.
fn narrow(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.simulate_window_resize(win, gpui_kit::size(gpui_kit::px(320.), gpui_kit::px(600.)));
    hinted(cx, win);
}

#[gpui_kit::test]
fn a_narrow_body_toolbar_cuts_the_note_and_keeps_its_controls(cx: &mut TestAppContext) {
    use apinata_app::body_section::BodySection;
    let (win, host) = host_section(cx, |w, cx| BodySection::new(PathBuf::from("/c"), w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&BodySpec::Xml("<a/>".into()), w, cx))
    })
    .unwrap();
    narrow(cx, win);
    let ids = ["body-mode", "body-wrap-toggle", "body-code"];
    let before = ids.map(|id| bounds_of(cx, win, id));
    type_override(cx, win, "body-code");
    assert!(shown(cx, win, "body-hidden"));
    assert_eq!(ids.map(|id| bounds_of(cx, win, id)), before);
}

#[gpui_kit::test]
fn a_narrow_script_toolbar_gives_the_note_a_row_and_takes_it_from_the_editor(
    cx: &mut TestAppContext,
) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    let code = apinata_app::snapshot::ScriptCode {
        pre_request: "let a = 1;".into(),
        ..Default::default()
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    narrow(cx, win);
    let editor = gpui_kit::SharedString::from(format!("script-{}-code", PreRequest.as_str()));
    let (wrap, code) = (
        bounds_of(cx, win, "script-wrap-toggle"),
        bounds_of(cx, win, editor.clone()),
    );
    type_override(cx, win, editor.clone());
    let (wrap_with, code_with) = (
        bounds_of(cx, win, "script-wrap-toggle"),
        bounds_of(cx, win, editor),
    );
    assert_eq!(
        (wrap_with.left(), wrap_with.size),
        (wrap.left(), wrap.size),
        "Wrap keeps its place in the row"
    );
    // With no room beside the buttons the note wraps to a row of its own, as one more
    // button would: the editor gives up that one row and no more.
    let lost = code.size.height - code_with.size.height;
    assert!(
        lost > gpui_kit::px(0.) && lost <= gpui_kit::px(32.),
        "{code:?} to {code_with:?}"
    );
}

// An MCP script pane offers no snippet button, so the note is alone in its toolbar row.
#[gpui_kit::test]
fn the_note_in_a_script_toolbar_with_no_snippets_moves_no_editor(cx: &mut TestAppContext) {
    use apinata_app::script_section::ScriptFlavor;
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::with_flavor(
            &[PostResponse, apinata_core::ScriptPhase::Tests],
            ScriptFlavor::Mcp,
            w,
            cx,
        )
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    let code = apinata_app::snapshot::ScriptCode {
        post_response: "let a = 1;".into(),
        ..Default::default()
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    hinted(cx, win);
    let editor = gpui_kit::SharedString::from(format!("script-{}-code", PostResponse.as_str()));
    let note = format!("{editor}-hidden");
    the_editor_stays_put(cx, win, editor, &note);
}

const NOTE: &str = "1 hidden character. First: U+202E on line 1";

// In a window `width` wide the note `id` has no room for its words: they keep their start,
// right of `after`, and lose their end before a whole "Show next"; hovering them says it all.
fn the_note_keeps_its_start(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: &str,
    width: f32,
    after: Option<gpui_kit::Bounds<gpui_kit::Pixels>>,
) {
    let part = |part: &str| gpui_kit::SharedString::from(format!("{id}-{part}"));
    let (text, next) = (
        bounds_of(cx, win, part("text")),
        bounds_of(cx, win, part("next")),
    );
    let left = after.map_or(gpui_kit::px(0.), |a| a.right());
    assert!(
        text.left() >= left,
        "start in view: {text:?} after {left:?}"
    );
    assert!(text.size.width > gpui_kit::px(20.), "{text:?}");
    assert!(text.right() <= next.left(), "{text:?} before {next:?}");
    assert!(
        next.right() <= gpui_kit::px(width),
        "Show next in view: {next:?}"
    );
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.hover(part("text"), cx)
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(800));
    frame(cx, win);
    assert_eq!(label_of(cx, win, &part("tip")).as_deref(), Some(NOTE));
}

fn sized(cx: &mut TestAppContext, win: AnyWindowHandle, width: f32) {
    cx.simulate_window_resize(win, gpui_kit::size(gpui_kit::px(width), gpui_kit::px(600.)));
    hinted(cx, win);
}

#[gpui_kit::test]
fn a_narrow_body_toolbar_cuts_the_notes_end_not_its_start(cx: &mut TestAppContext) {
    use apinata_app::body_section::BodySection;
    let (win, host) = host_section(cx, |w, cx| BodySection::new(PathBuf::from("/c"), w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&BodySpec::Xml(RLO.into()), w, cx))
    })
    .unwrap();
    hinted(cx, win);
    // With room, the words are whole and end at the button.
    let whole = bounds_of(cx, win, "body-hidden-text");
    // Mode, Beautify, Minify and Wrap leave about a hundred pixels here: less than the note,
    // more than its button.
    sized(cx, win, 520.);
    let wrap = bounds_of(cx, win, "body-wrap-toggle");
    assert!(bounds_of(cx, win, "body-hidden-text").size.width < whole.size.width);
    the_note_keeps_its_start(cx, win, "body-hidden", 520., Some(wrap));
    sized(cx, win, 1536.);
    assert_eq!(bounds_of(cx, win, "body-hidden-text"), whole);
}

#[gpui_kit::test]
fn a_narrow_script_toolbar_cuts_the_notes_end_not_its_start(cx: &mut TestAppContext) {
    let (win, host) = host_section(cx, |w, cx| {
        ScriptSection::new(&[PreRequest, PostResponse], w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    let code = apinata_app::snapshot::ScriptCode {
        pre_request: RLO.into(),
        ..Default::default()
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&code, w, cx)))
        .unwrap();
    let id = format!("script-{}-code-hidden", PreRequest.as_str());
    hinted(cx, win);
    let whole = bounds_of(cx, win, gpui_kit::SharedString::from(format!("{id}-text")));
    sized(cx, win, 220.);
    let cut = bounds_of(cx, win, gpui_kit::SharedString::from(format!("{id}-text")));
    assert!(cut.size.width < whole.size.width, "{cut:?} of {whole:?}");
    the_note_keeps_its_start(cx, win, &id, 220., None);
}

#[gpui_kit::test]
fn a_narrow_reserved_row_cuts_the_notes_end_not_its_start(cx: &mut TestAppContext) {
    use apinata_app::sio_settings_section::SioSettingsSection;
    let (win, host) = host_section(cx, SioSettingsSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let view = apinata_app::snapshot::SioView {
        namespace: "/chat".into(),
        path: "/socket.io/".into(),
        connect_auth: Some(RLO.into()),
        settings: apinata_core::SioSettings::new(0, 10000),
        messages: Vec::new(),
    };
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&view, w, cx)))
        .unwrap();
    hinted(cx, win);
    let whole = bounds_of(cx, win, "sio-connect-auth-hidden-text");
    sized(cx, win, 150.);
    let cut = bounds_of(cx, win, "sio-connect-auth-hidden-text");
    assert!(cut.size.width < whole.size.width, "{cut:?} of {whole:?}");
    the_note_keeps_its_start(cx, win, "sio-connect-auth-hidden", 150., None);
}

#[gpui_kit::test]
fn a_narrow_response_body_cuts_the_notes_end_not_its_start(cx: &mut TestAppContext) {
    use apinata_app::body_view::BodyView;
    let sent = send_once(
        cx,
        wiremock::ResponseTemplate::new(200).set_body_raw("a\u{202e}bc", "text/plain"),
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
    let whole = bounds_of(cx, win, "body-editor-hidden-text");
    // A window that leaves the corner controls 60 px less than they take with room, the
    // scrollbar's 16 px counted.
    let width = f32::from(bounds_of(cx, win, "body-actions").size.width) - 44.;
    sized(cx, win, width);
    let actions = bounds_of(cx, win, "body-actions");
    assert!(actions.left() >= gpui_kit::px(0.), "{actions:?}");
    assert!(bounds_of(cx, win, "body-editor-hidden-text").size.width < whole.size.width);
    the_note_keeps_its_start(cx, win, "body-editor-hidden", width, None);
    // Narrower than the buttons alone, they run off to the left and none over the scrollbar.
    sized(cx, win, 120.);
    let (actions, next) = (
        bounds_of(cx, win, "body-actions"),
        bounds_of(cx, win, "body-editor-hidden-next"),
    );
    assert!(next.right() <= actions.right(), "{next:?} in {actions:?}");
    assert!(actions.right() <= gpui_kit::px(120.), "{actions:?}");
}
