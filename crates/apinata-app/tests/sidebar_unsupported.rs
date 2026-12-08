//! WebSocket, Socket.IO, MCP and gRPC request files carry a kind tag. WebSocket rows and MCP rows
//! with a known transport open their item; Socket.IO, gRPC and unknown-transport MCP rows stay
//! closed with a tooltip. The file itself is never touched.

use crate::support;

use apinata_app::sidebar::marker_id;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use support::*;

const GRPC: &str = "info:\n  name: Greeter\n  type: grpc\n  seq: 3\n";
// A graphql file core cannot read stays an opaque row, but GraphQL is sendable.
const BROKEN_GRAPHQL: &str = "info:\n  name: Query\n  type: graphql\n  seq: 4\n";
const GRPC_NOTE: &str = "gRPC requests cannot be sent yet. The file is kept as it is.";

fn harness(cx: &mut TestAppContext) -> SidebarHarness {
    let mut files = sidebar_files();
    files.push(("rpc.yml", GRPC.to_string()));
    files.push(("query.yml", BROKEN_GRAPHQL.to_string()));
    open_sidebar_with(cx, files)
}

fn label(cx: &mut TestAppContext, win: AnyWindowHandle, id: gpui_kit::SharedString) -> String {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(id.clone())
            .and_then(|e| e.label().map(str::to_owned))
            .unwrap_or_else(|| panic!("{id} is not shown"))
    })
    .unwrap()
}

// The tooltip text shown after resting the pointer on the row at `path`, if any.
fn tooltip(cx: &mut TestAppContext, win: AnyWindowHandle, path: &str) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.hover(row(path), cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(marker_id("unsupported-tip", &row(path)))
            .map(|t| t.label().unwrap_or_default().to_owned())
    })
    .unwrap()
}

// The text of the "cannot be opened or sent yet" toast showing, if any.
fn note(cx: &mut TestAppContext, win: AnyWindowHandle) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find("unsupported-note")
            .map(|t| t.label().unwrap_or_default().to_owned())
    })
    .unwrap()
}

#[gpui_kit::test]
fn websocket_and_grpc_rows_show_a_kind_tag(cx: &mut TestAppContext) {
    let h = harness(cx);
    assert_eq!(label(cx, h.win, marker_id("method", &row("ws.yml"))), "WS");
    assert_eq!(
        label(cx, h.win, marker_id("method", &row("rpc.yml"))),
        "gRPC"
    );
    assert!(
        !shown(cx, h.win, marker_id("method", &row("query.yml"))),
        "a graphql file gets no unsupported tag"
    );
}

#[gpui_kit::test]
fn hovering_a_grpc_row_says_it_cannot_be_sent_yet(cx: &mut TestAppContext) {
    let h = harness(cx);
    assert_eq!(tooltip(cx, h.win, "ws.yml"), None);
    assert_eq!(tooltip(cx, h.win, "rpc.yml").as_deref(), Some(GRPC_NOTE));
    assert_eq!(tooltip(cx, h.win, "query.yml"), None);
}

#[gpui_kit::test]
fn enter_on_a_grpc_row_says_it_cannot_be_sent(cx: &mut TestAppContext) {
    let h = harness(cx);
    let tree = h.view.read_with(cx, |s, _| s.tree().clone());
    tree.update(cx, |t, cx| {
        let ix = t.index_of(&row("rpc.yml"));
        t.set_selected_index(ix, cx)
    });
    focus_tree(cx, &h);
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(note(cx, h.win).as_deref(), Some(GRPC_NOTE));
    assert_eq!(
        std::fs::read_to_string(h.root.join("rpc.yml")).unwrap(),
        GRPC
    );
}

#[gpui_kit::test]
fn clicking_a_broken_graphql_row_shows_no_unsupported_note(cx: &mut TestAppContext) {
    let h = harness(cx);
    cx.update_window(h.win, |_, w, cx| w.click(row("query.yml"), cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(note(cx, h.win), None);
}

// A WebSocket file the format fully models is a request row that opens its item.
const FULL_WS: &str = "info:\n  name: Echo\n  type: websocket\n  seq: 5\n\nwebsocket:\n  url: ws://localhost:8081/ws\n  message:\n    - title: hello\n      selected: true\n      message:\n        type: text\n        data: hi\n  auth: inherit\n";

#[gpui_kit::test]
fn a_websocket_row_opens_a_tab_without_a_note(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("echo.yml", FULL_WS.to_string()));
    let h = open_sidebar_with(cx, files);
    assert_eq!(
        label(cx, h.win, marker_id("method", &row("echo.yml"))),
        "WS"
    );
    let events = sidebar_events(cx, &h.view);
    cx.update_window(h.win, |_, w, cx| w.click(row("echo.yml"), cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(note(cx, h.win), None);
    assert!(
        events.borrow().iter().any(|e| matches!(
            e,
            apinata_app::sidebar::SidebarEvent::OpenItem { path, .. } if *path == ip("echo.yml")
        )),
        "the row opens its item"
    );
}

// A Socket.IO file loads as a request, but its row stays closed until Socket.IO can be sent.
const SIO: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 6\n\nsocketio:\n  url: http://localhost:3000\n  namespace: /chat\n  auth: inherit\n";
const SIO_NOTE: &str = "Socket.IO requests cannot be sent yet. The file is kept as it is.";

fn with_sio(cx: &mut TestAppContext) -> SidebarHarness {
    let mut files = sidebar_files();
    files.push(("chat.yml", SIO.to_string()));
    open_sidebar_with(cx, files)
}

#[gpui_kit::test]
fn a_socketio_row_shows_its_tag_and_tooltip(cx: &mut TestAppContext) {
    let h = with_sio(cx);
    assert_eq!(
        label(cx, h.win, marker_id("method", &row("chat.yml"))),
        "SIO"
    );
    assert_eq!(tooltip(cx, h.win, "chat.yml").as_deref(), Some(SIO_NOTE));
}

#[gpui_kit::test]
fn clicking_a_socketio_row_says_so_and_opens_nothing(cx: &mut TestAppContext) {
    let h = with_sio(cx);
    let events = sidebar_events(cx, &h.view);
    cx.update_window(h.win, |_, w, cx| w.click(row("chat.yml"), cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(note(cx, h.win).as_deref(), Some(SIO_NOTE));
    assert!(
        !events
            .borrow()
            .iter()
            .any(|e| matches!(e, apinata_app::sidebar::SidebarEvent::OpenItem { .. })),
        "no tab opens"
    );
    assert_eq!(
        std::fs::read_to_string(h.root.join("chat.yml")).unwrap(),
        SIO
    );
}

#[test]
fn socketio_names_its_kind_and_its_skip() {
    let kind = apinata_app::snapshot::Unsupported::from_type("socketio").expect("a known kind");
    assert_eq!(
        (kind.tag(), kind.kind_name(), kind.notice()),
        ("SIO", "Socket.IO", SIO_NOTE)
    );
    assert_eq!(
        kind.skip_note("Chat"),
        "Chat (Socket.IO) was skipped: Socket.IO requests cannot be sent yet"
    );
}

#[test]
fn a_socketio_request_offers_no_curl_code_or_conversion() {
    use apinata_app::sidebar::menu::{MenuEntry, for_request_kind};
    use apinata_core::RequestKind;
    for entry in [
        MenuEntry::ConvertToGraphql,
        MenuEntry::CopyAsCurl,
        MenuEntry::GenerateCode,
    ] {
        assert_eq!(
            for_request_kind(entry, RequestKind::SocketIo),
            None,
            "{entry:?}"
        );
    }
    assert_eq!(
        for_request_kind(MenuEntry::CloneItem, RequestKind::SocketIo),
        Some(MenuEntry::CloneItem)
    );
}

// An MCP file with a transport the app does not know loads as a request, but its row stays closed.
const MCP: &str =
    "info:\n  name: Tools\n  type: mcp\n  seq: 6\n\nmcp:\n  transport: smtp\n  command: node\n";
const MCP_NOTE: &str =
    "This MCP request has no transport the app can use. The file is kept as it is.";

fn with_mcp(cx: &mut TestAppContext) -> SidebarHarness {
    let mut files = sidebar_files();
    files.push(("tools.yml", MCP.to_string()));
    open_sidebar_with(cx, files)
}

#[gpui_kit::test]
fn an_unknown_transport_mcp_row_shows_its_tag_and_tooltip(cx: &mut TestAppContext) {
    let h = with_mcp(cx);
    assert_eq!(
        label(cx, h.win, marker_id("method", &row("tools.yml"))),
        "MCP"
    );
    assert_eq!(tooltip(cx, h.win, "tools.yml").as_deref(), Some(MCP_NOTE));
}

#[gpui_kit::test]
fn clicking_an_unknown_transport_mcp_row_says_so_and_opens_nothing(cx: &mut TestAppContext) {
    let h = with_mcp(cx);
    let events = sidebar_events(cx, &h.view);
    cx.update_window(h.win, |_, w, cx| w.click(row("tools.yml"), cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(note(cx, h.win).as_deref(), Some(MCP_NOTE));
    assert!(
        !events
            .borrow()
            .iter()
            .any(|e| matches!(e, apinata_app::sidebar::SidebarEvent::OpenItem { .. })),
        "no tab opens"
    );
    assert_eq!(
        std::fs::read_to_string(h.root.join("tools.yml")).unwrap(),
        MCP
    );
}

#[test]
fn mcp_names_its_kind_and_its_skip() {
    let kind = apinata_app::snapshot::Unsupported::from_type("mcp").expect("a known kind");
    assert_eq!(
        (kind.tag(), kind.kind_name(), kind.notice()),
        ("MCP", "MCP", MCP_NOTE)
    );
    assert_eq!(
        kind.skip_note("Tools"),
        "Tools (MCP) was skipped: MCP requests are not run"
    );
}

#[test]
fn an_mcp_request_offers_no_curl_code_or_conversion() {
    use apinata_app::sidebar::menu::{MenuEntry, for_request_kind};
    use apinata_core::RequestKind;
    for entry in [
        MenuEntry::ConvertToGraphql,
        MenuEntry::CopyAsCurl,
        MenuEntry::GenerateCode,
    ] {
        assert_eq!(for_request_kind(entry, RequestKind::Mcp), None, "{entry:?}");
    }
    assert_eq!(
        for_request_kind(MenuEntry::CloneItem, RequestKind::Mcp),
        Some(MenuEntry::CloneItem)
    );
}

// A full gRPC file loads as a request, but its row stays closed until gRPC items can be called.
const GRPC_FULL: &str = "info:\n  name: Full\n  type: grpc\n  seq: 7\n\ngrpc:\n  url: localhost:50051\n  method: /helloworld.Greeter/SayHello\n  methodType: unary\n  message:\n    - title: message 1\n      message: \"{}\"\n  auth: inherit\n";

#[gpui_kit::test]
fn clicking_a_full_grpc_row_says_so_and_opens_nothing(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("full.yml", GRPC_FULL.to_string()));
    let h = open_sidebar_with(cx, files);
    assert_eq!(
        label(cx, h.win, marker_id("method", &row("full.yml"))),
        "gRPC"
    );
    assert_eq!(tooltip(cx, h.win, "full.yml").as_deref(), Some(GRPC_NOTE));
    let events = sidebar_events(cx, &h.view);
    cx.update_window(h.win, |_, w, cx| w.click(row("full.yml"), cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(note(cx, h.win).as_deref(), Some(GRPC_NOTE));
    assert!(
        !events
            .borrow()
            .iter()
            .any(|e| matches!(e, apinata_app::sidebar::SidebarEvent::OpenItem { .. })),
        "no tab opens"
    );
    assert_eq!(
        std::fs::read_to_string(h.root.join("full.yml")).unwrap(),
        GRPC_FULL
    );
}

#[test]
fn a_grpc_request_offers_no_curl_code_or_conversion() {
    use apinata_app::sidebar::menu::{MenuEntry, for_request_kind};
    use apinata_core::RequestKind;
    for entry in [
        MenuEntry::ConvertToGraphql,
        MenuEntry::CopyAsCurl,
        MenuEntry::GenerateCode,
    ] {
        assert_eq!(
            for_request_kind(entry, RequestKind::Grpc),
            None,
            "{entry:?}"
        );
    }
    assert_eq!(
        for_request_kind(MenuEntry::CloneItem, RequestKind::Grpc),
        Some(MenuEntry::CloneItem)
    );
}

#[gpui_kit::test]
fn mcp_rows_of_either_transport_show_the_mcp_tag_and_no_tooltip(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("local.yml", MCP_STDIO.to_string()));
    files.push(("remote.yml", mcp_item("http://127.0.0.1:9/mcp")));
    let h = open_sidebar_with(cx, files);
    for rel in ["local.yml", "remote.yml"] {
        assert_eq!(
            label(cx, h.win, marker_id("method", &row(rel))),
            "MCP",
            "{rel}"
        );
        assert_eq!(tooltip(cx, h.win, rel), None, "{rel}");
    }
}
