//! The WebSocket tab end to end: buttons, Ctrl+Enter, Escape, Stop, closing, preview, rename.

use crate::support::ws_script::{Frame, Script, Then};
use crate::support::*;

use apinata_app::app::AppState;
use apinata_app::command::{Command, TreeOp};
use apinata_app::settings::{Orientation, Settings};
use apinata_app::tab_area::{SendActive, StopActive, TabArea};
use apinata_app::tabs::TabId;
use apinata_app::ws_model::{WsModel, WsPhase};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Context, Entity, TestAppContext, Window};
use tempfile::TempDir;

// The collection directory is returned so it outlives the test body.
fn setup(cx: &mut TestAppContext) -> (ws_script::Peer, TempDir, Started, TabId) {
    setup_then(cx, Then::Echo)
}

// As `setup`, with the peer running `then` once the socket opens.
fn setup_then(cx: &mut TestAppContext, then: Then) -> (ws_script::Peer, TempDir, Started, TabId) {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(then));
    let col = ws_collection(&peer.ws("/ws"));
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("echo.yml"), true, cx))
            .expect("a request");
    frame(cx, s.win);
    (peer, col, s, tab)
}

fn model(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<WsModel> {
    cx.read(|cx| {
        let area = s.shell.read(cx).tab_area().read(cx);
        let editor = area.editor(tab).expect("the tab's editor");
        editor.read(cx).ws_model().clone()
    })
}

fn is_open(cx: &mut TestAppContext, m: &Entity<WsModel>) -> bool {
    m.read_with(cx, |m, _| *m.phase() == WsPhase::Open)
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

fn closes(peer: &ws_script::Peer) -> Vec<String> {
    peer.seen.with_prefix("close: ")
}

fn click(cx: &mut TestAppContext, win: gpui_kit::AnyWindowHandle, id: &'static str) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn buttons_and_the_send_shortcut_drive_the_session(cx: &mut TestAppContext) {
    let (peer, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    assert!(shown(cx, s.win, "ws-connect"));
    click(cx, s.win, "ws-connect");
    wait_real(cx, |cx| is_open(cx, &m));
    assert!(shown(cx, s.win, "ws-disconnect"));
    click(cx, s.win, "ws-send");
    wait_real(cx, |_| peer.seen.with_prefix("recv: ") == ["hi"]);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |_| peer.seen.with_prefix("recv: ").len() == 2);
    click(cx, s.win, "ws-send-all");
    wait_real(cx, |_| peer.seen.with_prefix("recv: ").len() == 4);
    act(cx, &s, |a, w, cx| a.stop_active(&StopActive, w, cx));
    wait_real(cx, |_| closes(&peer) == ["1000"]);
    wait_real(cx, |cx| shown(cx, s.win, "ws-connect"));
}

#[gpui_kit::test]
fn the_send_shortcut_connects_a_closed_tab(cx: &mut TestAppContext) {
    let (_peer, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| is_open(cx, &m));
}

#[gpui_kit::test]
fn escape_disconnects_an_open_or_connecting_session(cx: &mut TestAppContext) {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(Then::Echo));
    let col = ws_collection(&peer.ws("/ws"));
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, ed) = editor_for(cx, &ws, &root, "echo.yml", false);
    let m = ed.read_with(cx, |e, _| e.ws_model().clone());
    click(cx, win, "ws-connect");
    wait_real(cx, |cx| is_open(cx, &m));
    cx.update_window(win, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    wait_real(cx, |_| closes(&peer) == ["1000"]);

    // A listener that never answers the handshake holds the second tab in Connecting.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let col2 = ws_collection(&format!("ws://127.0.0.1:{port}/ws"));
    let (_state2, ws2, root2) = open_dir(cx, &col2);
    let (win2, ed2) = editor_for(cx, &ws2, &root2, "echo.yml", false);
    let m2 = ed2.read_with(cx, |e, _| e.ws_model().clone());
    click(cx, win2, "ws-connect");
    wait_real(cx, |cx| {
        m2.read_with(cx, |m, _| *m.phase() == WsPhase::Connecting)
    });
    cx.update_window(win2, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(m2.read_with(cx, |m, _| m.phase().clone()), WsPhase::Idle);
}

#[gpui_kit::test]
fn closing_the_tab_closes_the_socket_politely(cx: &mut TestAppContext) {
    let (peer, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| is_open(cx, &m));
    drop(m);
    act(cx, &s, |a, w, cx| a.close(vec![tab], w, cx));
    wait_real(cx, |_| closes(&peer) == ["1000"]);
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
    let (peer, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    assert_eq!(tabs(cx, &s), [("echo.yml".to_owned(), true)]);
    connect(cx, &s);
    wait_real(cx, |cx| is_open(cx, &m));
    s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("a.yml"), true, cx));
    frame(cx, s.win);
    assert_eq!(
        tabs(cx, &s),
        [("echo.yml".to_owned(), false), ("a.yml".to_owned(), true)]
    );
    assert!(is_open(cx, &m), "the session survives");
    assert!(closes(&peer).is_empty());
}

#[gpui_kit::test]
fn connecting_with_the_send_shortcut_keeps_a_preview_tab(cx: &mut TestAppContext) {
    connect_keeps_the_preview(cx, |cx, s| {
        act(cx, s, |a, w, cx| a.send_active(&SendActive, w, cx))
    });
}

#[gpui_kit::test]
fn connecting_with_the_button_keeps_a_preview_tab(cx: &mut TestAppContext) {
    connect_keeps_the_preview(cx, |cx, s| click(cx, s.win, "ws-connect"));
}

#[gpui_kit::test]
fn renaming_the_item_keeps_the_session(cx: &mut TestAppContext) {
    let (peer, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| is_open(cx, &m));
    let rename = TreeOp::Rename {
        item: ip("echo.yml"),
        name: "renamed".into(),
        rename_file: true,
    };
    s.ws.update(cx, |w, cx| w.send(&s.root, Command::Tree(rename), cx));
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(is_open(cx, &m), "still connected");
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |_| peer.seen.with_prefix("recv: ") == ["hi"]);
    assert!(closes(&peer).is_empty());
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
fn the_status_bar_shows_the_active_tabs_connection(cx: &mut TestAppContext) {
    let (_peer, _col, s, tab) = setup(cx);
    assert_eq!(status(cx, &s), None, "an idle tab shows nothing");
    let m = model(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| is_open(cx, &m));
    assert_eq!(status(cx, &s).as_deref(), Some("WebSocket: Open"));
    s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("a.yml"), false, cx));
    frame(cx, s.win);
    assert_eq!(status(cx, &s), None, "another tab is active");
}

#[gpui_kit::test]
fn the_status_bar_shows_a_close_by_the_peer(cx: &mut TestAppContext) {
    let (_peer, _col, s, tab) = setup_then(cx, Then::Say(vec![Frame::Close(4001, "bye")]));
    let m = model(cx, &s, tab);
    act(cx, &s, |a, w, cx| a.send_active(&SendActive, w, cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.phase(), WsPhase::Closed { .. }))
    });
    assert_eq!(
        status(cx, &s).as_deref(),
        Some("WebSocket: Closed 4001 bye")
    );
}

// Resizes the window to `w` by `h` and draws twice so the layout settles.
fn resized(cx: &mut TestAppContext, s: &Started, w: f32, h: f32) {
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(w), gpui_kit::px(h)));
    frame(cx, s.win);
    frame(cx, s.win);
}

fn bounds_of(
    cx: &mut TestAppContext,
    s: &Started,
    id: &'static str,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.find(id).bounds()
    })
    .unwrap()
}

#[gpui_kit::test]
fn send_and_send_all_show_without_scrolling_at_1280_by_800(cx: &mut TestAppContext) {
    let (_peer, _col, s, _tab) = setup(cx);
    resized(cx, &s, 1280., 800.);
    let bounds = |cx: &mut TestAppContext, id: &'static str| bounds_of(cx, &s, id);
    let pane = bounds(cx, "section-body");
    let title = bounds(cx, "ws-message-title-row");
    for id in ["ws-send", "ws-send-all"] {
        let b = bounds(cx, id);
        assert!(
            b.top() >= pane.top() && b.bottom() <= pane.bottom(),
            "{id} {b:?} inside the pane {pane:?}"
        );
        assert!(
            b.top() >= title.top() && b.bottom() <= title.bottom(),
            "{id} {b:?} on the title row {title:?}"
        );
    }
}

#[gpui_kit::test]
fn a_narrow_request_column_keeps_send_and_send_all_inside_the_pane(cx: &mut TestAppContext) {
    let (_peer, _col, s, _tab) = setup(cx);
    // Side by side, the response takes half the room, so the request column is narrowest.
    cx.update(|cx| {
        let p = cx.global::<AppState>().settings.clone();
        p.update(cx, |p, cx| {
            p.update(cx, |s: &mut Settings| {
                s.response_orientation = Orientation::Horizontal
            })
        });
    });
    for width in [1280., 1000., 800., 640.] {
        resized(cx, &s, width, 800.);
        let pane = bounds_of(cx, &s, "section-body");
        for id in ["ws-send", "ws-send-all"] {
            let b = bounds_of(cx, &s, id);
            assert!(
                b.left() >= pane.left() && b.right() <= pane.right(),
                "{width}: {id} {b:?} inside the pane {pane:?}"
            );
        }
    }
}

// A plain Enter in the URL field connects a closed tab and sends nothing on an open one.
#[gpui_kit::test]
fn plain_enter_in_the_url_connects_but_never_sends_a_message(cx: &mut TestAppContext) {
    let (peer, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    let url = cx.read(|cx| {
        let area = s.shell.read(cx).tab_area().read(cx);
        area.editor(tab)
            .expect("the tab's editor")
            .read(cx)
            .url_input()
            .clone()
    });
    cx.update_window(s.win, |_, w, cx| url.update(cx, |u, cx| u.focus(w, cx)))
        .unwrap();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    wait_real(cx, |cx| is_open(cx, &m));
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    assert!(is_open(cx, &m));
    assert!(
        peer.seen.with_prefix("recv: ").is_empty(),
        "no message sent"
    );
}

#[gpui_kit::test]
fn escape_in_the_composer_keeps_the_session(cx: &mut TestAppContext) {
    let (peer, _col, s, tab) = setup(cx);
    let m = model(cx, &s, tab);
    click(cx, s.win, "ws-connect");
    wait_real(cx, |cx| is_open(cx, &m));
    click(cx, s.win, "ws-composer");
    cx.update_window(s.win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(is_open(cx, &m), "the composer keeps its Escape");
    assert!(closes(&peer).is_empty());
    cx.update_window(s.win, |_, w, cx| {
        w.click("url", cx);
        w.press("escape", cx)
    })
    .unwrap();
    wait_real(cx, |_| closes(&peer) == ["1000"]);
}
