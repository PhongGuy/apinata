//! A WebSocket, Socket.IO, gRPC or MCP tab shows its request's send-time warnings as rows
//! above its log, and shows none for a clean request.

use crate::support::Opened as _;
use crate::support::ws_script::{Script, Then};
use crate::support::*;

use apinata_app::grpc_call_model::GrpcCallModel;
use apinata_app::grpc_log_view::GrpcLogView;
use apinata_app::grpc_model::GrpcModel;
use apinata_app::mcp_model::{McpModel, McpPhase};
use apinata_app::mcp_output_view::McpOutputView;
use apinata_app::ws_log_view::WsLogView;
use apinata_app::ws_model::{WsModel, WsPhase};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, Render, TestAppContext};
use tempfile::TempDir;

const SHOWN: &str =
    "Hidden character U+200B in the value of header \"X-Key\", from variable \"zw\"";

/// Gives every request of `col` an inherited `X-Key` header whose value takes `zw`: a zero
/// width space, or plain text when `clean`.
fn key_header(col: &TempDir, clean: bool) {
    let zw = if clean { "c" } else { "\\u200B" };
    let root = format!(
        "{ROOT}request:\n  variables:\n    - name: zw\n      value: \"{zw}\"\n  headers:\n    - name: X-Key\n      value: \"a{{{{zw}}}}b\"\n"
    );
    std::fs::write(col.path().join("opencollection.yml"), root).expect("write");
}

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: &'static str,
    ix: usize,
) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find((id, ix))
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

/// A window showing the view `build` makes.
fn window<V: Render + 'static>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::Context<V>) -> V + 'static,
) -> AnyWindowHandle {
    crate::support::init(cx);
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| build(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    win
}

/// Connects `item` of `col` over WebSocket or Socket.IO and returns the open model's window.
fn socket_tab(
    cx: &mut TestAppContext,
    col: &TempDir,
    item: &str,
    sio: bool,
) -> (TempDir, Entity<WsModel>, AnyWindowHandle) {
    let (state, ws, root) = open_dir(cx, col);
    let model = cx.new(|_| WsModel::new(ws.clone()));
    model.update(cx, |m, cx| match sio {
        true => m.connect_sio(&root, ip(item), cx),
        false => m.connect(&root, ip(item), cx),
    });
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| *m.phase() == WsPhase::Open)
    });
    let shown = model.clone();
    let win = window(cx, move |w, cx| WsLogView::new(shown, w, cx));
    (state, model, win)
}

#[gpui_kit::test]
fn a_websocket_tab_shows_the_warning_above_its_log(cx: &mut TestAppContext) {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(Then::Echo));
    let col = ws_collection(&peer.ws("/ws"));
    key_header(&col, false);
    let (_state, model, win) = socket_tab(cx, &col, "echo.yml", false);
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    assert_eq!(label(cx, win, "ws-warning", 0).as_deref(), Some(SHOWN));
    assert_eq!(label(cx, win, "ws-warning", 1), None);

    // The next connect of a request that is now clean drops the row.
    model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_live()));
    key_header(&col, true);
    let (_state, clean, win) = socket_tab(cx, &col, "echo.yml", false);
    assert!(clean.read_with(cx, |m, _| m.warnings().is_empty()));
    assert_eq!(label(cx, win, "ws-warning", 0), None);
}

#[gpui_kit::test]
fn a_websocket_tab_shows_the_places_left_out_as_one_row(cx: &mut TestAppContext) {
    http_ready(cx);
    let peer = ws_scripted(cx, Script::open(Then::Echo));
    let col = ws_collection(&peer.ws("/ws"));
    let mut root = format!("{ROOT}request:\n  headers:\n");
    for i in 0..9 {
        root.push_str(&format!("    - name: X-{i}\n      value: \"a\\u200Bb\"\n"));
    }
    std::fs::write(col.path().join("opencollection.yml"), root).expect("write");
    let (_state, model, win) = socket_tab(cx, &col, "echo.yml", false);
    let lines = model.read_with(cx, |m, _| m.warnings().to_vec());
    assert_eq!(lines.len(), 9, "{lines:?}");
    assert_eq!(
        label(cx, win, "ws-warning", 8).as_deref(),
        Some("Hidden characters in 1 more place are not listed")
    );
}

#[gpui_kit::test]
fn a_socketio_tab_shows_the_warning_above_its_log(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = sio_serve(cx);
    let col = sio_collection(&server.http());
    key_header(&col, false);
    let (_state, model, win) = socket_tab(cx, &col, "chat.yml", true);
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    assert_eq!(label(cx, win, "ws-warning", 0).as_deref(), Some(SHOWN));

    let col = sio_collection(&server.http());
    key_header(&col, true);
    let (_state, clean, win) = socket_tab(cx, &col, "chat.yml", true);
    assert!(clean.read_with(cx, |m, _| m.warnings().is_empty()));
    assert_eq!(label(cx, win, "ws-warning", 0), None);
}

/// Calls `unary.yml` of `col` and returns the ended call's model and window.
fn grpc_tab(
    cx: &mut TestAppContext,
    col: &TempDir,
) -> (TempDir, Entity<GrpcCallModel>, AnyWindowHandle) {
    let (state, ws, root) = open_dir(cx, col);
    let schema = cx.new(|_| GrpcModel::new(ws.clone()));
    let model = cx.new(|_| GrpcCallModel::new(ws.clone(), schema));
    assert!(model.update(cx, |m, cx| m.start(&root, ip("unary.yml"), cx)));
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_live()));
    let shown = model.clone();
    let win = window(cx, move |w, cx| GrpcLogView::new(shown, w, cx));
    (state, model, win)
}

#[gpui_kit::test]
fn a_grpc_tab_shows_the_warning_above_its_log(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = grpc_echo(cx);
    let col = echo_collection(&server.url(false));
    key_header(&col, false);
    let (_state, model, win) = grpc_tab(cx, &col);
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    assert_eq!(
        label(cx, win, "grpc-log-warning", 0).as_deref(),
        Some(SHOWN)
    );

    let col = echo_collection(&server.url(false));
    key_header(&col, true);
    let (_state, clean, win) = grpc_tab(cx, &col);
    assert!(clean.read_with(cx, |m, _| m.warnings().is_empty()));
    assert_eq!(label(cx, win, "grpc-log-warning", 0), None);
}

/// Connects `tools.yml` of `col` and returns the open session's model and window.
fn mcp_tab(cx: &mut TestAppContext, col: &TempDir) -> (TempDir, Entity<McpModel>, AnyWindowHandle) {
    let (state, ws, root) = open_dir(cx, col);
    let model = cx.new(|_| McpModel::new(ws.clone()));
    assert!(model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| *m.phase() == McpPhase::Open)
    });
    let shown = model.clone();
    let win = window(cx, move |w, cx| McpOutputView::new(shown, w, cx));
    (state, model, win)
}

#[gpui_kit::test]
fn an_mcp_tab_shows_the_warning_above_its_badge_row(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    key_header(&col, false);
    let (_state, model, win) = mcp_tab(cx, &col);
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    assert_eq!(label(cx, win, "mcp-warning", 0).as_deref(), Some(SHOWN));

    let col = mcp_collection(&server.url);
    key_header(&col, true);
    let (_state, clean, win) = mcp_tab(cx, &col);
    assert!(clean.read_with(cx, |m, _| m.warnings().is_empty()));
    assert_eq!(label(cx, win, "mcp-warning", 0), None);
}
