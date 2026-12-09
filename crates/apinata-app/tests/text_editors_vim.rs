//! The Vim key map in the GraphQL query and variables editors, the Socket.IO connect-auth
//! editor, a key-value table's bulk text and the Import curl dialog: each shows its mode and
//! takes Vim's Normal mode keys.

use crate::support::*;

use apinata_app::app::AppState;
use apinata_app::request_editor::Section;
use apinata_app::settings::EditorKeymap;
use apinata_app::shell::ImportCurl;
use apinata_core::BodySpec;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Focusable as _, TestAppContext};

const GRAPHQL: &str = "info:\n  name: g\n  type: graphql\n  seq: 1\n\ngraphql:\n  method: POST\n  url: http://127.0.0.1:9/graphql\n  body:\n    query: \"{ users }\"\n    variables: \"{}\"\n";

fn vim_on(cx: &mut TestAppContext) {
    let settings = cx.update(|cx| cx.global::<AppState>().settings.clone());
    settings.update(cx, |p, cx| {
        p.update(cx, |s| s.editor_keymap = EditorKeymap::Vim)
    });
    cx.run_until_parked();
}

// Starts the app with Vim on and opens `rel` on `section`, in a window tall enough to show it.
fn open(
    cx: &mut TestAppContext,
    col: &tempfile::TempDir,
    rel: &str,
    section: Section,
) -> (Started, AnyWindowHandle) {
    let st = started(cx, col);
    vim_on(cx);
    let (win, _editor) = editor_for(cx, &st.ws, &st.root, rel, false);
    gpui_kit::VisualTestContext::from_window(win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(2000.)));
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(("section", section as usize), cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    (st, win)
}

// Sends Home and `x` to the focused editor: Normal mode deletes the first character, while a
// plain editor would type an `x` there.
fn x_at_start(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.simulate_keystrokes(win, "home x");
    cx.run_until_parked();
    frame(cx, win);
}

fn click_editor(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click_at(id, code_at(), cx))
        .unwrap();
    cx.run_until_parked();
}

fn graphql_body(cx: &mut TestAppContext, st: &Started) -> (String, String) {
    match view_of(cx, &st.ws, &st.root, "g.yml").body.clone() {
        BodySpec::Graphql { query, variables } => (query, variables),
        other => panic!("a GraphQL body: {other:?}"),
    }
}

#[gpui_kit::test]
fn the_graphql_query_editor_takes_vim_keys(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", GRAPHQL)]);
    let (st, win) = open(cx, &col, "g.yml", Section::Body);
    assert!(shown(cx, win, "graphql-query-vim-mode"));
    click_editor(cx, win, "graphql-query");
    x_at_start(cx, win);
    assert_eq!(graphql_body(cx, &st).0, " users }");
}

#[gpui_kit::test]
fn the_graphql_variables_editor_takes_vim_keys(cx: &mut TestAppContext) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", GRAPHQL)]);
    let (st, win) = open(cx, &col, "g.yml", Section::Body);
    assert!(shown(cx, win, "graphql-variables-vim-mode"));
    click_editor(cx, win, "graphql-variables");
    x_at_start(cx, win);
    assert_eq!(graphql_body(cx, &st).1, "}");
}

#[gpui_kit::test]
fn the_socketio_connect_auth_editor_takes_vim_keys(cx: &mut TestAppContext) {
    let col = sio_collection("http://127.0.0.1:9");
    let (st, win) = open(cx, &col, "chat.yml", Section::Settings);
    assert!(shown(cx, win, "sio-connect-auth-vim-mode"));
    click_editor(cx, win, "sio-connect-auth");
    x_at_start(cx, win);
    let sio = view_of(cx, &st.ws, &st.root, "chat.yml")
        .sio
        .clone()
        .expect("a Socket.IO view");
    let auth = sio.connect_auth.expect("connect auth kept");
    assert!(auth.starts_with("\"token\""), "{auth}");
}

#[gpui_kit::test]
fn the_bulk_text_of_a_key_value_table_takes_vim_keys(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0?ab=1")),
    ]);
    let (st, win) = open(cx, &col, "a.yml", Section::Params);
    cx.update_window(win, |_, w, cx| w.click("kv-bulk-toggle", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    assert!(shown(cx, win, "kv-bulk-vim-mode"));
    x_at_start(cx, win);
    assert_eq!(view_of(cx, &st.ws, &st.root, "a.yml").url, "http://x/0?b=1");
}

#[gpui_kit::test]
fn the_import_curl_editor_takes_vim_keys(cx: &mut TestAppContext) {
    let col = two_requests();
    let st = started(cx, &col);
    vim_on(cx);
    let shell = st.shell.clone();
    cx.update_window(st.win, |_, w, cx| {
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.dispatch_action(Box::new(ImportCurl), cx);
    })
    .unwrap();
    frame(cx, st.win);
    assert!(shown(cx, st.win, "import-curl-vim-mode"));
    // Insert mode types the command with a stray leading `c`, which Normal mode's `x` removes.
    cx.simulate_keystrokes(st.win, "i");
    cx.update_window(st.win, |_, w, cx| w.input("ccurl http://127.0.0.1:9/u", cx))
        .unwrap();
    cx.simulate_keystrokes(st.win, "escape");
    x_at_start(cx, st.win);
    cx.update_window(st.win, |_, w, cx| w.click("import-curl-import", cx))
        .unwrap();
    frame(cx, st.win);
    assert!(!present(cx, st.win, "import-curl-error"));
    assert!(
        !cx.update_window(st.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    );
}
