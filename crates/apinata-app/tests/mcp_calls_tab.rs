//! The Calls section of an MCP tab: save the arguments, select, run, rename, delete, Ctrl+Enter.

use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpModel, McpPhase, McpSubject};
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::tab_area::SendActive;
use apinata_core::{McpCall, McpEventKind};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};

// Three saved calls: one that adds, one with an undefined variable, one to an unlisted tool.
const CALLS: &str = "  calls:\n    - title: three\n      selected: false\n      tool: add\n      arguments: '{\"a\": 1, \"b\": 2}'\n    - title: broken\n      selected: false\n      tool: add\n      arguments: '{\"a\": {{nope}}}'\n    - title: ghost\n      selected: false\n      tool: nosuch\n      arguments: \"{}\"\n";

struct Tab {
    _server: mcp_fixture::McpServer,
    _col: tempfile::TempDir,
    s: Started,
    e: Entity<RequestEditor>,
    m: Entity<McpModel>,
}

fn setup(cx: &mut TestAppContext, with_calls: bool) -> Tab {
    http_ready(cx);
    let server = mcp_served(cx);
    let mut item = mcp_item(&server.url);
    if with_calls {
        item = item.replace("  auth: inherit\n", &format!("  auth: inherit\n{CALLS}"));
    }
    let col = write_tree(&[("opencollection.yml", ROOT), ("tools.yml", &item)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let e = cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    });
    let m = cx.read(|app| e.read(app).mcp_model().clone());
    Tab {
        _server: server,
        _col: col,
        s,
        e,
        m,
    }
}

fn open(cx: &mut TestAppContext, t: &Tab) {
    let root = t.s.root.clone();
    t.m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        t.m.read_with(cx, |m, _| {
            *m.phase() == McpPhase::Open && !m.tools().is_empty()
        })
    });
}

fn calls(cx: &mut TestAppContext, t: &Tab) -> Vec<McpCall> {
    view_of(cx, &t.s.ws, &t.s.root, "tools.yml")
        .mcp
        .as_ref()
        .expect("mcp view")
        .calls
        .clone()
}

fn titles(cx: &mut TestAppContext, t: &Tab) -> Vec<(String, bool)> {
    calls(cx, t)
        .iter()
        .map(|c| (c.title.clone(), c.selected))
        .collect()
}

fn finished(cx: &mut TestAppContext, t: &Tab) -> McpCallOutcome {
    wait_real(cx, |cx| {
        t.m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    t.m.read_with(cx, |m, _| m.last_call().cloned())
        .expect("an outcome")
}

fn tool_calls(cx: &mut TestAppContext, t: &Tab) -> usize {
    let call = McpEventKind::Sent {
        method: Some("tools/call".into()),
    };
    t.m.read_with(cx, |m, _| {
        m.log().events().filter(|e| e.kind == call).count()
    })
}

fn send_active(cx: &mut TestAppContext, t: &Tab) {
    let area = cx.read(|cx| t.s.shell.read(cx).tab_area().clone());
    cx.update_window(t.s.win, |_, w, cx| {
        area.update(cx, |a, cx| a.send_active(&SendActive, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn saving_stores_the_typed_text_unexpanded_and_selects_it(cx: &mut TestAppContext) {
    let t = setup(cx, false);
    assert!(
        !t.e.update(cx, |e, cx| e.save_mcp_call(cx)),
        "no tool is selected before connecting"
    );
    open(cx, &t);
    t.m.update(cx, |m, cx| {
        m.set_args("add", "{\"a\": {{n}}, \"b\": 2}".into(), cx)
    });
    assert!(t.e.update(cx, |e, cx| e.save_mcp_call(cx)));
    cx.run_until_parked();
    let saved = calls(cx, &t);
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (
            saved[0].title.as_str(),
            saved[0].selected,
            saved[0].tool.as_str(),
            saved[0].arguments.as_str()
        ),
        ("add", true, "add", "{\"a\": {{n}}, \"b\": 2}")
    );
    assert!(t.e.update(cx, |e, cx| e.save_mcp_call(cx)));
    cx.run_until_parked();
    assert_eq!(
        titles(cx, &t),
        [("add".to_owned(), false), ("add 2".to_owned(), true)]
    );
}

#[gpui_kit::test]
fn selecting_a_call_loads_its_arguments_into_its_tools_draft(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    open(cx, &t);
    t.m.update(cx, |m, cx| m.select_tool("whoami", cx));
    t.e.update(cx, |e, cx| e.select_mcp_call(0, cx));
    cx.run_until_parked();
    assert!(calls(cx, &t)[0].selected);
    let (tool, draft) = t.m.read_with(cx, |m, _| {
        (m.selected_tool().map(str::to_owned), m.args_for("add"))
    });
    assert_eq!(tool.as_deref(), Some("add"));
    assert_eq!(draft, "{\"a\": 1, \"b\": 2}");
}

#[gpui_kit::test]
fn running_a_call_calls_its_tool_with_its_arguments(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    assert!(
        !t.e.update(cx, |e, cx| e.run_mcp_call(0, cx)),
        "a run needs an open session"
    );
    open(cx, &t);
    assert!(t.e.update(cx, |e, cx| e.run_mcp_call(0, cx)));
    match finished(cx, &t) {
        McpCallOutcome::Done {
            subject,
            is_error,
            blocks,
        } => {
            assert_eq!(subject, McpSubject::Tool("add".into()));
            assert!(!is_error);
            assert_eq!(blocks[0].body, "3");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(tool_calls(cx, &t), 1);
}

#[gpui_kit::test]
fn a_call_with_an_undefined_variable_sends_nothing(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    open(cx, &t);
    assert!(t.e.update(cx, |e, cx| e.run_mcp_call(1, cx)));
    assert!(matches!(finished(cx, &t), McpCallOutcome::Failed { .. }));
    assert_eq!(tool_calls(cx, &t), 0);
    assert_eq!(t.m.read_with(cx, |m, _| m.phase().clone()), McpPhase::Open);
}

#[gpui_kit::test]
fn a_call_to_an_unlisted_tool_still_goes_out(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    open(cx, &t);
    assert!(t.e.update(cx, |e, cx| e.run_mcp_call(2, cx)));
    finished(cx, &t);
    assert_eq!(tool_calls(cx, &t), 1);
}

#[gpui_kit::test]
fn rename_and_delete_write_the_list(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    t.e.update(cx, |e, cx| e.rename_mcp_call(0, "sum", cx));
    cx.run_until_parked();
    assert_eq!(calls(cx, &t)[0].title, "sum");
    t.e.update(cx, |e, cx| e.rename_mcp_call(0, "   ", cx));
    cx.run_until_parked();
    assert_eq!(calls(cx, &t)[0].title, "add");
    t.e.update(cx, |e, cx| e.delete_mcp_call(1, cx));
    cx.run_until_parked();
    let left: Vec<String> = calls(cx, &t).into_iter().map(|c| c.title).collect();
    assert_eq!(left, ["add", "ghost"]);
}

#[gpui_kit::test]
fn two_quick_edits_both_land(cx: &mut TestAppContext) {
    let t = setup(cx, false);
    open(cx, &t);
    t.e.update(cx, |e, cx| {
        assert!(e.save_mcp_call(cx));
        e.rename_mcp_call(0, "first", cx);
    });
    cx.run_until_parked();
    assert_eq!(titles(cx, &t), [("first".to_owned(), true)]);
}

#[gpui_kit::test]
fn ctrl_enter_on_calls_runs_the_selected_call(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    open(cx, &t);
    t.e.update(cx, |e, cx| e.show(Section::Calls, cx));
    send_active(cx, &t);
    assert_eq!(tool_calls(cx, &t), 0, "no call is selected");
    assert!(t.m.read_with(cx, |m, _| m.last_call().is_none()));
    t.e.update(cx, |e, cx| e.select_mcp_call(0, cx));
    cx.run_until_parked();
    send_active(cx, &t);
    match finished(cx, &t) {
        McpCallOutcome::Done { blocks, .. } => assert_eq!(blocks[0].body, "3"),
        other => panic!("{other:?}"),
    }
}

#[gpui_kit::test]
fn the_section_lists_the_calls_and_a_click_selects_one(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    let sections = cx.read(|app| t.e.read(app).sections(app));
    let at = |s: Section| sections.iter().position(|x| *x == s);
    assert!(at(Section::Calls) > at(Section::Tools), "{sections:?}");
    t.e.update(cx, |e, cx| e.show(Section::Calls, cx));
    frame(cx, t.s.win);
    assert!(shown(cx, t.s.win, ("mcp-call", 2usize)));
    cx.update_window(t.s.win, |_, w, cx| w.click(("mcp-call", 1usize), cx))
        .unwrap();
    cx.run_until_parked();
    assert!(calls(cx, &t)[1].selected);
}

// Clicks `id` on a fresh frame and flushes its events, but lets no edit land.
fn click_now(cx: &mut TestAppContext, t: &Tab, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    cx.update_window(t.s.win, |_, w, cx| {
        w.render_frame(cx);
        w.click(id, cx)
    })
    .unwrap();
}

// Whether `id` is on a fresh frame, without letting an edit in flight land.
fn shown_now(cx: &mut TestAppContext, t: &Tab, id: impl Into<gpui_kit::ElementId>) -> bool {
    let id = id.into();
    cx.update_window(t.s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).is_some()
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_section_shows_a_delete_before_it_saves_so_clicks_act_on_what_is_shown(
    cx: &mut TestAppContext,
) {
    let t = setup(cx, true);
    t.e.update(cx, |e, cx| e.show(Section::Calls, cx));
    t.e.update(cx, |e, cx| e.select_mcp_call(0, cx));
    frame(cx, t.s.win);
    click_now(cx, &t, "mcp-call-delete");
    assert!(
        !shown_now(cx, &t, "mcp-call-delete"),
        "the deleted call's Delete is gone at once"
    );
    assert!(!shown_now(cx, &t, ("mcp-call", 2usize)));
    click_now(cx, &t, ("mcp-call", 0usize));
    click_now(cx, &t, "mcp-call-delete");
    cx.run_until_parked();
    let left: Vec<String> = calls(cx, &t).into_iter().map(|c| c.title).collect();
    assert_eq!(left, ["ghost"]);
}

#[gpui_kit::test]
fn a_select_after_a_delete_selects_the_call_shown(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    t.e.update(cx, |e, cx| e.show(Section::Calls, cx));
    t.e.update(cx, |e, cx| e.select_mcp_call(1, cx));
    frame(cx, t.s.win);
    click_now(cx, &t, "mcp-call-delete");
    assert!(
        !shown_now(cx, &t, ("mcp-call", 2usize)),
        "the list shows two calls"
    );
    click_now(cx, &t, ("mcp-call", 1usize));
    cx.run_until_parked();
    assert_eq!(
        titles(cx, &t),
        [("three".to_owned(), false), ("ghost".to_owned(), true)]
    );
}

#[gpui_kit::test]
fn an_undo_of_a_delete_shows_the_restored_list_before_it_saves(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    t.e.update(cx, |e, cx| e.show(Section::Calls, cx));
    t.e.update(cx, |e, cx| e.select_mcp_call(0, cx));
    frame(cx, t.s.win);
    click_now(cx, &t, "mcp-call-delete");
    cx.run_until_parked();
    assert_eq!(calls(cx, &t).len(), 2);
    let e = t.e.clone();
    cx.update_window(t.s.win, |_, w, cx| e.update(cx, |e, cx| e.undo_edit(w, cx)))
        .unwrap();
    assert!(
        shown_now(cx, &t, ("mcp-call", 2usize)),
        "the undone list shows its three calls at once"
    );
    click_now(cx, &t, ("mcp-call", 2usize));
    cx.run_until_parked();
    assert_eq!(
        titles(cx, &t),
        [
            ("three".to_owned(), false),
            ("broken".to_owned(), false),
            ("ghost".to_owned(), true)
        ]
    );
}

// The saved call's Run label on a fresh frame.
fn run_label(cx: &mut TestAppContext, t: &Tab) -> Option<String> {
    cx.update_window(t.s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find("mcp-call-run")
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn run_reads_cancel_while_a_tool_call_runs(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    open(cx, &t);
    t.e.update(cx, |e, cx| e.show(Section::Calls, cx));
    frame(cx, t.s.win);
    cx.update_window(t.s.win, |_, w, cx| w.click(("mcp-call", 0usize), cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(run_label(cx, &t).as_deref(), Some("Run"));
    let root = t.s.root.clone();
    assert!(t.m.update(cx, |m, cx| {
        m.run_saved(&root, ip("tools.yml"), "slow", "{}", None, cx)
    }));
    assert_eq!(run_label(cx, &t).as_deref(), Some("Cancel"));
    cx.update_window(t.s.win, |_, w, cx| w.click("mcp-call-run", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        t.m.read_with(cx, |m, _| m.last_call().cloned()),
        Some(McpCallOutcome::Cancelled {
            subject: McpSubject::Tool("slow".into())
        })
    );
    assert_eq!(run_label(cx, &t).as_deref(), Some("Run"));
}

#[gpui_kit::test]
fn the_call_title_marks_hidden_characters(cx: &mut TestAppContext) {
    let t = setup(cx, true);
    t.e.update(cx, |e, cx| e.show(Section::Calls, cx));
    t.e.update(cx, |e, cx| e.select_mcp_call(0, cx));
    frame(cx, t.s.win);
    assert_marks_hidden(cx, t.s.win, "mcp-call-title");
}
