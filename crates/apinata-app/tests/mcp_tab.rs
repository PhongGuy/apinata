//! The MCP tab end to end: the connect slot, Ctrl+Enter and Stop.

use crate::support::*;

use apinata_app::mcp_model::{McpModel, McpPhase};
use apinata_app::request_editor::CancelRequest;
use apinata_app::tab_area::{SendActive, StopActive, TabArea};
use apinata_app::tabs::TabId;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Context, Entity, TestAppContext, Window};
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

fn act(
    cx: &mut TestAppContext,
    s: &Started,
    f: impl FnOnce(&mut TabArea, &mut Window, &mut Context<TabArea>),
) {
    let area = cx.read(|cx| s.shell.read(cx).tab_area().clone());
    cx.update_window(s.win, |_, w, cx| area.update(cx, |a, cx| f(a, w, cx)))
        .unwrap();
    cx.run_until_parked();
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

fn phase(cx: &mut TestAppContext, m: &Entity<McpModel>) -> McpPhase {
    m.read_with(cx, |m, _| m.phase().clone())
}

#[gpui_kit::test]
fn the_slot_connects_and_disconnects(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    assert!(shown(cx, s.win, "mcp-connect"));
    click(cx, s.win, "mcp-connect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    assert!(shown(cx, s.win, "mcp-disconnect"));
    click(cx, s.win, "mcp-disconnect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
    assert!(shown(cx, s.win, "mcp-connect"));
}

#[gpui_kit::test]
fn ctrl_enter_connects_then_calls_and_stop_disconnects(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            *m.phase() == McpPhase::Open && !m.tools().is_empty()
        })
    });
    m.update(cx, |m, cx| {
        m.set_args("add", "{\"a\": 4, \"b\": 4}".into(), cx)
    });
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    act(cx, &s, |a, w, cx| a.stop_active(&StopActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

#[gpui_kit::test]
fn cancel_disconnects_a_live_session(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    click(cx, s.win, "mcp-connect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    act(cx, &s, |a, w, cx| a.cancel_active(&CancelRequest, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

#[gpui_kit::test]
fn closing_the_tab_drops_the_session(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    click(cx, s.win, "mcp-connect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    let weak = m.downgrade();
    drop(m);
    act(cx, &s, |a, w, cx| a.close(vec![tab], w, cx));
    // A frame may still hold the old tree, so redraw until the entity is released.
    wait_real(cx, |cx| {
        frame(cx, s.win);
        weak.upgrade().is_none()
    });
}
