//! The Tools section: the list after connecting, the schema, the args draft and Call.

use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpModel, McpSubject};
use apinata_app::mcp_tools_section::McpToolsSection;
use apinata_app::request_editor::Section;
use apinata_app::tabs::TabId;
use gpui_kit::AppContext as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext};
use tempfile::TempDir;

fn setup(cx: &mut TestAppContext) -> (mcp_fixture::McpServer, TempDir, Started, TabId) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (server, col, s, tab)
}

fn model(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<McpModel> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .read(app)
            .mcp_model()
            .clone()
    })
}

fn section(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<McpToolsSection> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .read(app)
            .mcp_tools()
            .clone()
    })
}

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

fn open_session(cx: &mut TestAppContext, s: &Started, m: &Entity<McpModel>) {
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
}

#[gpui_kit::test]
fn the_section_opens_first_and_asks_to_connect(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let first = cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .read(app)
            .section()
    });
    assert_eq!(first, Section::Tools);
    assert_eq!(
        label(cx, s.win, "mcp-tools-empty").as_deref(),
        Some("Connect to list the server's tools")
    );
}

#[gpui_kit::test]
fn tools_list_once_connected_and_a_click_selects_one(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    assert!(!shown(cx, s.win, "mcp-tools-empty"));
    assert_eq!(
        label(cx, s.win, ("mcp-tool", 0usize)).as_deref(),
        Some("add")
    );
    assert_eq!(
        label(cx, s.win, ("mcp-tool", 5usize)).as_deref(),
        Some("big")
    );
    assert!(shown(cx, s.win, "mcp-schema"));
    click(cx, s.win, ("mcp-tool", 4usize));
    assert_eq!(
        m.read_with(cx, |m, _| m.selected_tool().map(str::to_owned))
            .as_deref(),
        Some("whoami")
    );
}

#[gpui_kit::test]
fn the_args_editor_follows_the_draft_and_typing_updates_it(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    m.update(cx, |m, cx| {
        m.set_args("add", "{\"a\": 2, \"b\": 5}".into(), cx)
    });
    frame(cx, s.win);
    let tools = section(cx, &s, tab);
    let text = cx.read(|app| tools.read(app).args_text(app));
    assert_eq!(text, "{\"a\": 2, \"b\": 5}");
    type_at_end(cx, s.win, None, "mcp-args", " ");
    cx.run_until_parked();
    assert_eq!(
        m.read_with(cx, |m, _| m.args_for("add")),
        "{\"a\": 2, \"b\": 5} "
    );
}

#[gpui_kit::test]
fn call_runs_the_selected_tool_with_its_draft(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    m.update(cx, |m, cx| {
        m.set_args("add", "{\"a\": 2, \"b\": 5}".into(), cx)
    });
    click(cx, s.win, "mcp-call");
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    let outcome = m.read_with(cx, |m, _| m.last_call().cloned());
    let Some(McpCallOutcome::Done { blocks, .. }) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(blocks[0].body, "7");
}

#[gpui_kit::test]
fn call_reads_cancel_while_a_call_runs_and_cancels_it(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    m.update(cx, |m, cx| m.select_tool("slow", cx));
    assert_eq!(label(cx, s.win, "mcp-call").as_deref(), Some("Call"));
    click(cx, s.win, "mcp-call");
    assert_eq!(label(cx, s.win, "mcp-call").as_deref(), Some("Cancel"));
    click(cx, s.win, "mcp-call");
    assert_eq!(
        m.read_with(cx, |m, _| m.last_call().cloned()),
        Some(McpCallOutcome::Cancelled {
            subject: McpSubject::Tool("slow".into())
        })
    );
    assert_eq!(label(cx, s.win, "mcp-call").as_deref(), Some("Call"));
}

#[gpui_kit::test]
fn a_hidden_character_in_the_arguments_brings_up_the_note(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    m.update(cx, |m, cx| m.set_args("add", "{\"a\": 2}".into(), cx));
    frame(cx, s.win);
    assert!(!shown(cx, s.win, "mcp-args-hidden"));
    type_at_end(cx, s.win, None, "mcp-args", "\u{202e}");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    frame(cx, s.win);
    assert!(shown(cx, s.win, "mcp-args-hidden"));
    assert_eq!(
        m.read_with(cx, |m, _| m.args_for("add")),
        "{\"a\": 2}\u{202e}"
    );
}
