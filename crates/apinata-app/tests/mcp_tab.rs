//! The MCP tab end to end: the connect slot, Ctrl+Enter, Stop and keeping a preview.

use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpModel, McpPhase, STOP_GRACE};
use apinata_app::request_chrome::ChromePart;
use apinata_app::request_editor::{CancelRequest, LIVE_KEY_CONTEXT, RequestEditor, Section};
use apinata_app::shortcuts::HOST_OS;
use apinata_app::tab_area::{SendActive, StopActive, TabArea};
use apinata_app::tabs::TabId;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, AsKeystroke as _, Context, Entity, KeyContext,
    TestAppContext, Window,
};
use std::time::Duration;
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
    assert_eq!(
        phase(cx, &m),
        McpPhase::Open,
        "a Stop just after the call answered does nothing"
    );
    past_grace(cx);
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

// Each open tab as its item and whether it is the preview.
fn tabs(cx: &mut TestAppContext, s: &Started) -> Vec<(String, bool)> {
    s.ws.read_with(cx, |w, _| {
        (w.tabs().entries().iter())
            .filter_map(|e| Some((e.item()?.as_str().to_owned(), e.preview)))
            .collect()
    })
}

// Connecting a preview tab keeps it, so previewing another item opens beside it and the
// session stays up.
fn connect_keeps_the_preview(cx: &mut TestAppContext, connect: fn(&mut TestAppContext, &Started)) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    assert_eq!(tabs(cx, &s), [("tools.yml".to_owned(), true)]);
    connect(cx, &s);
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("a.yml"), true, cx));
    frame(cx, s.win);
    assert_eq!(
        tabs(cx, &s),
        [("tools.yml".to_owned(), false), ("a.yml".to_owned(), true)]
    );
    assert_eq!(phase(cx, &m), McpPhase::Open, "the session survives");
}

#[gpui_kit::test]
fn connecting_with_the_send_shortcut_keeps_a_preview_tab(cx: &mut TestAppContext) {
    connect_keeps_the_preview(cx, |cx, s| {
        act(cx, s, |a, w, cx| a.send_active(&SendActive, w, cx))
    });
}

#[gpui_kit::test]
fn connecting_with_the_button_keeps_a_preview_tab(cx: &mut TestAppContext) {
    connect_keeps_the_preview(cx, |cx, s| click(cx, s.win, "mcp-connect"));
}

#[gpui_kit::test]
fn enter_in_the_url_connects_an_idle_tab(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("enter", cx)
    })
    .unwrap();
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
}

#[gpui_kit::test]
fn the_escape_key_disconnects_an_open_session(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    click(cx, s.win, "mcp-connect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

fn editor(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    cx.read(|app| {
        (s.shell.read(app).tab_area().read(app))
            .editor(tab)
            .expect("editor")
            .clone()
    })
}

// An open session with the Scripts section shown and the caret in the After call editor.
fn open_in_after_call(
    cx: &mut TestAppContext,
) -> (mcp_fixture::McpServer, TempDir, Started, Entity<McpModel>) {
    let (server, col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    click(cx, s.win, "mcp-connect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    let e = editor(cx, &s, tab);
    e.update(cx, |e, cx| e.show(Section::Script, cx));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click_at("script-post-response-code", code_at(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    (server, col, s, m)
}

#[gpui_kit::test]
fn escape_in_the_after_call_editor_keeps_the_session(cx: &mut TestAppContext) {
    let (_server, _col, s, m) = open_in_after_call(cx);
    cx.update_window(s.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(phase(cx, &m), McpPhase::Open, "the editor keeps its Escape");
    // The URL still ends the session, so the binding itself is live.
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

#[gpui_kit::test]
fn the_disconnect_tooltip_names_escape(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab) = setup(cx);
    let context = KeyContext::parse(LIVE_KEY_CONTEXT).expect("a key context");
    let keys = cx
        .update_window(s.win, |_, w, _| {
            w.highest_precedence_binding_for_action_in_context(&CancelRequest, context)
                .and_then(|b| {
                    b.keystrokes()
                        .first()
                        .map(|k| k.as_keystroke().unparse(HOST_OS))
                })
        })
        .unwrap();
    assert_eq!(keys.as_deref(), Some("escape"));
}

#[gpui_kit::test]
fn escape_on_the_disconnect_button_disconnects(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    click(cx, s.win, "mcp-connect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Open);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("url", cx))
        .unwrap();
    tab_to(cx, s.win, "mcp-disconnect");
    cx.update_window(s.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

// The keymap gates only the key: the action itself still ends the session from an editor.
#[gpui_kit::test]
fn cancel_from_the_after_call_editor_still_disconnects(cx: &mut TestAppContext) {
    let (_server, _col, s, m) = open_in_after_call(cx);
    cx.update_window(s.win, |_, w, cx| {
        w.dispatch_action(Box::new(CancelRequest), cx)
    })
    .unwrap();
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

fn open_session(cx: &mut TestAppContext, s: &Started, m: &Entity<McpModel>) {
    click(cx, s.win, "mcp-connect");
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            *m.phase() == McpPhase::Open && !m.tools().is_empty()
        })
    });
}

fn start_slow(cx: &mut TestAppContext, s: &Started, m: &Entity<McpModel>) {
    let root = s.root.clone();
    let started = m.update(cx, |m, cx| {
        m.select_tool("slow", cx);
        m.call(&root, ip("tools.yml"), cx)
    });
    assert!(started, "the slow call starts");
}

fn cancelled(cx: &mut TestAppContext, m: &Entity<McpModel>) -> bool {
    m.read_with(cx, |m, _| {
        !m.is_calling() && matches!(m.last_call(), Some(McpCallOutcome::Cancelled { .. }))
    })
}

// Moves the test clock past the grace window; real time never moves it.
fn past_grace(cx: &mut TestAppContext) {
    cx.executor()
        .advance_clock(STOP_GRACE + Duration::from_millis(1));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn stop_cancels_a_call_before_it_disconnects(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    start_slow(cx, &s, &m);
    act(cx, &s, |a, w, cx| a.stop_active(&StopActive, w, cx));
    assert!(cancelled(cx, &m), "the first Stop cancels the call");
    assert_eq!(phase(cx, &m), McpPhase::Open);
    act(cx, &s, |a, w, cx| a.stop_active(&StopActive, w, cx));
    assert_eq!(
        phase(cx, &m),
        McpPhase::Open,
        "a Stop inside the grace does nothing"
    );
    past_grace(cx);
    act(cx, &s, |a, w, cx| a.stop_active(&StopActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

#[gpui_kit::test]
fn escape_cancels_a_call_before_it_disconnects(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    start_slow(cx, &s, &m);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cancelled(cx, &m), "the first Escape cancels the call");
    assert_eq!(phase(cx, &m), McpPhase::Open);
    past_grace(cx);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
}

#[gpui_kit::test]
fn escape_in_the_after_call_editor_keeps_the_call(cx: &mut TestAppContext) {
    let (_server, _col, s, m) = open_in_after_call(cx);
    start_slow(cx, &s, &m);
    cx.update_window(s.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(
        m.read_with(cx, |m, _| m.is_calling()),
        "the editor keeps its Escape"
    );
}

#[gpui_kit::test]
fn the_disconnect_button_ends_the_session_even_mid_call(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    start_slow(cx, &s, &m);
    click(cx, s.win, "mcp-disconnect");
    wait_real(cx, |cx| phase(cx, &m) == McpPhase::Closed);
    assert!(!cancelled(cx, &m), "the button disconnects, not cancels");
}

// One frame as the platform draws it: views nobody notified are reused, not rebuilt.
fn draw(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.draw(cx).clear(cx))
        .unwrap();
}

// The Disconnect tooltip drops its Escape hint while a call runs, so the cached buttons
// must redraw as a call starts and again as it ends.
#[gpui_kit::test]
fn the_buttons_redraw_as_a_call_starts_and_ends(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    open_session(cx, &s, &m);
    draw(cx, s.win);
    let e = editor(cx, &s, tab);
    let buttons = e.read_with(cx, |e, _| e.chrome(ChromePart::Buttons).clone());
    let renders = |cx: &mut TestAppContext| buttons.read_with(cx, |v, _| v.renders());
    let idle = renders(cx);
    start_slow(cx, &s, &m);
    draw(cx, s.win);
    let calling = renders(cx);
    assert!(calling > idle, "the buttons redraw as the call starts");
    m.update(cx, |m, cx| m.cancel_call(cx));
    draw(cx, s.win);
    assert!(renders(cx) > calling, "the buttons redraw as the call ends");
}
