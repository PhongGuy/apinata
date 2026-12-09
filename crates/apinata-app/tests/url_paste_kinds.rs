//! A curl command pasted into the URL bar of a WebSocket, gRPC or MCP tab leaves a draft that
//! saves, and the saved file keeps its kind.

use crate::support;

use apinata_app::command::{Command, Target};
use apinata_core::RequestKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, ClipboardItem, TestAppContext};
use support::*;

const CURL: &str = "curl https://example.invalid/";

// Replaces the URL bar's text with a keyboard paste of `CURL`, saves, and returns the view and
// the file as written.
fn paste_and_save(
    cx: &mut TestAppContext,
    col: &tempfile::TempDir,
    rel: &str,
) -> (std::sync::Arc<apinata_app::snapshot::RequestView>, String) {
    let (_state, ws, root) = open_dir(cx, col);
    let (win, _editor) = editor_for(cx, &ws, &root, rel, false);
    frame(cx, win);
    cx.write_to_clipboard(ClipboardItem::new_string(CURL.to_owned()));
    cx.update_window(win, |_, w, cx| {
        w.click("url", cx);
        w.press(&secondary("a"), cx);
        w.press(&secondary("v"), cx);
    })
    .unwrap();
    frame(cx, win);
    ws.update(cx, |w, cx| {
        w.send(&root, Command::Save(Target::Request(ip(rel))), cx)
    });
    cx.run_until_parked();
    frame(cx, win);
    let text = std::fs::read_to_string(col.path().join(rel)).unwrap();
    (view_of(cx, &ws, &root, rel), text)
}

#[gpui_kit::test]
fn a_websocket_tab_saves_after_a_curl_paste(cx: &mut TestAppContext) {
    let col = ws_collection("ws://127.0.0.1:9/");
    let (view, text) = paste_and_save(cx, &col, "echo.yml");
    assert!(!view.dirty, "the draft saved: {text}");
    assert_eq!(view.kind, RequestKind::Websocket);
    assert!(text.contains("example.invalid"), "{text}");
}

#[gpui_kit::test]
fn a_grpc_tab_saves_after_a_curl_paste(cx: &mut TestAppContext) {
    let col = grpc_collection("127.0.0.1:9");
    let (view, text) = paste_and_save(cx, &col, "g.yml");
    assert!(!view.dirty, "the draft saved: {text}");
    assert_eq!(view.kind, RequestKind::Grpc);
    assert!(text.contains("example.invalid"), "{text}");
}

#[gpui_kit::test]
fn an_http_mcp_tab_saves_after_a_curl_paste(cx: &mut TestAppContext) {
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let (view, text) = paste_and_save(cx, &col, "tools.yml");
    assert!(!view.dirty, "the draft saved: {text}");
    assert_eq!(view.kind, RequestKind::Mcp);
    assert!(text.contains("example.invalid"), "{text}");
}

#[gpui_kit::test]
fn a_stdio_mcp_tab_saves_after_a_curl_paste(cx: &mut TestAppContext) {
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let (view, text) = paste_and_save(cx, &col, "local.yml");
    assert!(!view.dirty, "the draft saved: {text}");
    assert_eq!(view.kind, RequestKind::Mcp);
    assert!(text.contains("transport: stdio"), "{text}");
}
