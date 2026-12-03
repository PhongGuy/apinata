//! A WebSocket item opens in a tab: its view, its sections, its message list and settings.

use crate::support;

use apinata_core::RequestKind;
use gpui_kit::TestAppContext;
use support::*;

pub const ECHO: &str = "info:\n  name: Echo\n  type: websocket\n  seq: 5\n\nwebsocket:\n  url: ws://127.0.0.1:9/ws\n  message:\n    - title: hello\n      selected: true\n      message:\n        type: text\n        data: hi\n    - title: ping\n      selected: false\n      message:\n        type: json\n        data: \"{\\\"op\\\":1}\"\n  auth: inherit\n";

pub fn echo_tree(extra: &str) -> tempfile::TempDir {
    let echo = format!("{ECHO}{extra}");
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("echo.yml", &echo),
        ("a.yml", &request("a", "http://x/0")),
    ])
}

#[gpui_kit::test]
fn a_websocket_item_has_a_view_and_opens_in_a_tab(cx: &mut TestAppContext) {
    let col = echo_tree("");
    let (_state, ws, root) = open_dir(cx, &col);
    let view = view_of(cx, &ws, &root, "echo.yml");
    assert_eq!(view.kind, RequestKind::Websocket);
    assert_eq!(view.url, "ws://127.0.0.1:9/ws");
    let w = view.ws.as_ref().expect("a WebSocket view");
    let titles: Vec<_> = (w.messages.iter())
        .map(|m| (m.title.as_str(), m.selected, m.message_type.as_str()))
        .collect();
    assert_eq!(titles, [("hello", true, "text"), ("ping", false, "json")]);
    assert_eq!((w.settings.timeout, w.settings.keep_alive_interval), (0, 0));
    assert!(view_of(cx, &ws, &root, "a.yml").ws.is_none());
    open_tab(cx, &ws, &root, "echo.yml");
    assert_eq!(tab_names(cx, &ws), ["echo.yml"]);
    let before = std::fs::read(col.path().join("echo.yml")).unwrap();
    cx.run_until_parked();
    assert_eq!(std::fs::read(col.path().join("echo.yml")).unwrap(), before);
}
