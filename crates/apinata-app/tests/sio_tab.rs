//! The Socket.IO tab end to end: Connect, the shortcut, card emits, Emit all, Escape, Stop, the
//! status bar and closing.

use crate::common::sio_server::SioServer;
use crate::support::*;

use apinata_app::tab_area::{SendActive, StopActive, TabArea};
use apinata_app::tabs::TabId;
use apinata_app::ws_model::{WsModel, WsPhase};
use apinata_core::{SioDisconnect, WsEventKind};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Context, Entity, TestAppContext, Window};
use tempfile::TempDir;

fn setup(cx: &mut TestAppContext) -> (SioServer, TempDir, Started, TabId) {
    http_ready(cx);
    let server = sio_serve(cx);
    let col = sio_collection(&server.http());
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("chat.yml"), true, cx))
            .expect("a request");
    frame(cx, s.win);
    (server, col, s, tab)
}

fn model(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<WsModel> {
    cx.read(|cx| {
        let area = s.shell.read(cx).tab_area().read(cx);
        area.editor(tab)
            .expect("the tab's editor")
            .read(cx)
            .ws_model()
            .clone()
    })
}

fn phase(cx: &mut TestAppContext, m: &Entity<WsModel>) -> WsPhase {
    m.read_with(cx, |m, _| m.phase().clone())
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

fn click(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

fn count(
    cx: &mut TestAppContext,
    m: &Entity<WsModel>,
    want: impl Fn(&WsEventKind) -> bool,
) -> usize {
    m.read_with(cx, |m, _| {
        m.log().events().filter(|e| want(&e.kind)).count()
    })
}

fn status(cx: &mut TestAppContext, s: &Started) -> Option<String> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.try_find("status-ws")
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn connect_emit_and_stop_drive_the_session(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    assert!(shown(cx, s.win, "sio-connect"));
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == WsPhase::Open);
    assert!(shown(cx, s.win, "sio-disconnect"));
    assert_eq!(status(cx, &s).as_deref(), Some("Socket.IO: Open"));
    // The shortcut on an open tab emits nothing.
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    assert_eq!(
        count(cx, &m, |k| matches!(k, WsEventKind::Emitted { .. })),
        0
    );
    click(cx, s.win, ("sio-message-emit", 0usize));
    wait_real(cx, |cx| {
        count(
            cx,
            &m,
            |k| matches!(k, WsEventKind::Event { event, .. } if event == "echoed"),
        ) == 1
    });
    click(cx, s.win, "sio-emit-all");
    wait_real(cx, |cx| {
        count(cx, &m, |k| matches!(k, WsEventKind::Ack { .. })) == 1
    });
    assert_eq!(
        count(cx, &m, |k| matches!(k, WsEventKind::Emitted { .. })),
        3
    );
    assert!(
        present(cx, s.win, ("ws-row", 0usize)),
        "the log pane shows the rows"
    );
    act(cx, &s, |a, w, cx| a.stop_active(&StopActive, w, cx));
    wait_real(cx, |cx| {
        phase(cx, &m) == WsPhase::Disconnected(SioDisconnect::ClientDisconnect)
    });
    wait_real(cx, |cx| shown(cx, s.win, "sio-connect"));
}

#[gpui_kit::test]
fn escape_in_the_url_disconnects(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    click(cx, s.win, "sio-connect");
    wait_real(cx, |cx| phase(cx, &m) == WsPhase::Open);
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    wait_real(cx, |cx| matches!(phase(cx, &m), WsPhase::Disconnected(_)));
}

#[gpui_kit::test]
fn a_typed_namespace_is_the_one_connect_uses(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    cx.update_window(s.win, |_, w, cx| {
        w.click("sio-namespace", cx);
        w.press(&secondary("a"), cx);
        w.input("/", cx);
    })
    .unwrap();
    click(cx, s.win, "sio-connect");
    wait_real(cx, |cx| phase(cx, &m) == WsPhase::Open);
    let connected = m.read_with(cx, |m, _| {
        m.log()
            .events()
            .find(|e| matches!(e.kind, WsEventKind::Connected { .. }))
            .map(|e| e.data.clone())
    });
    assert_eq!(connected.as_deref(), Some("/"));
}

#[gpui_kit::test]
fn closing_the_tab_frees_the_session(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| phase(cx, &m) == WsPhase::Open);
    let weak = m.downgrade();
    drop(m);
    act(cx, &s, |a, w, cx| a.close(vec![tab], w, cx));
    wait_real(cx, |_| weak.upgrade().is_none());
}

#[gpui_kit::test]
fn the_namespace_marks_hidden_characters(cx: &mut TestAppContext) {
    let (_server, _col, s, _tab) = setup(cx);
    assert_marks_hidden(cx, s.win, "sio-namespace");
}
