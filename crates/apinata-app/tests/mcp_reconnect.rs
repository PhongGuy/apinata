//! A reconnect in an MCP tab: the selected tool's schema follows the server, the selections
//! outlive listings that fail, come back empty or are not offered, and the old result goes.

use crate::support::*;

use apinata_app::mcp_model::{McpListing, McpModel, McpPhase};
use apinata_app::mcp_tools_section::McpToolsSection;
use apinata_app::request_editor::RequestEditor;
use apinata_app::tabs::TabId;
use gpui_kit::{Entity, TestAppContext};
use tempfile::TempDir;

use mcp_fixture::McpScript;

struct Tab {
    server: mcp_fixture::McpServer,
    _col: TempDir,
    s: Started,
    tab: TabId,
    m: Entity<McpModel>,
}

fn tab(cx: &mut TestAppContext) -> Tab {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let m = cx.read(|app| editor(app, &s, tab).read(app).mcp_model().clone());
    Tab {
        server,
        _col: col,
        s,
        tab,
        m,
    }
}

fn editor(app: &gpui_kit::App, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    s.shell
        .read(app)
        .tab_area()
        .read(app)
        .editor(tab)
        .expect("editor")
        .clone()
}

fn tools(cx: &mut TestAppContext, t: &Tab) -> Entity<McpToolsSection> {
    cx.read(|app| editor(app, &t.s, t.tab).read(app).mcp_tools().clone())
}

fn settled<T>(l: &McpListing<T>) -> bool {
    !matches!(l, McpListing::Unlisted | McpListing::Listing)
}

// Connects and waits until the session is open with every listing answered.
fn open(cx: &mut TestAppContext, t: &Tab) {
    let root = t.s.root.clone();
    assert!(t.m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        t.m.read_with(cx, |m, _| {
            *m.phase() == McpPhase::Open && settled(m.resources()) && settled(m.prompts())
        })
    });
    frame(cx, t.s.win);
}

// Closes the open session, switches the server to `script`, and opens a new one.
fn reconnect(cx: &mut TestAppContext, t: &Tab, script: McpScript) {
    t.m.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| {
        t.m.read_with(cx, |m, _| *m.phase() == McpPhase::Closed)
    });
    t.server.set_script(script);
    open(cx, t);
}

fn selections(cx: &mut TestAppContext, t: &Tab) -> [Option<String>; 3] {
    t.m.read_with(cx, |m, _| {
        [
            m.selected_tool().map(str::to_owned),
            m.selected_resource().map(str::to_owned),
            m.selected_prompt().map(str::to_owned),
        ]
    })
}

fn picked(tool: &str) -> [Option<String>; 3] {
    [
        Some(tool.to_owned()),
        Some("file:///readme.md".to_owned()),
        Some("summarise".to_owned()),
    ]
}

#[gpui_kit::test]
fn a_reconnect_shows_the_new_schema_of_the_same_tool(cx: &mut TestAppContext) {
    let t = tab(cx);
    open(cx, &t);
    let section = tools(cx, &t);
    let schema = cx.read(|app| section.read(app).schema_text(app));
    assert!(
        schema.contains("\"b\"") && !schema.contains("\"c\""),
        "{schema}"
    );
    reconnect(
        cx,
        &t,
        McpScript {
            tools_changed: true,
            ..Default::default()
        },
    );
    assert_eq!(selections(cx, &t)[0].as_deref(), Some("add"));
    let schema = cx.read(|app| section.read(app).schema_text(app));
    assert!(schema.contains("\"c\""), "{schema}");
}

#[gpui_kit::test]
fn a_failed_tool_listing_keeps_the_picks_for_the_next_good_one(cx: &mut TestAppContext) {
    let t = tab(cx);
    open(cx, &t);
    t.m.update(cx, |m, cx| m.select_tool("whoami", cx));
    let failing = McpScript {
        tools_fail: true,
        resources_missing: true,
        prompts_fail: true,
        ..Default::default()
    };
    reconnect(cx, &t, failing);
    assert!(t.m.read_with(cx, |m, _| m.tools_error().is_some()));
    assert_eq!(selections(cx, &t), picked("whoami"));
    // A pick the session never listed is not called.
    let root = t.s.root.clone();
    assert!(!t.m.update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx)));
    reconnect(cx, &t, McpScript::default());
    assert_eq!(selections(cx, &t), picked("whoami"));
}

#[gpui_kit::test]
fn empty_and_unoffered_listings_keep_the_picks(cx: &mut TestAppContext) {
    let t = tab(cx);
    open(cx, &t);
    t.m.update(cx, |m, cx| m.select_tool("whoami", cx));
    let bare = McpScript {
        no_tools: true,
        tools_only: true,
        ..Default::default()
    };
    reconnect(cx, &t, bare);
    t.m.read_with(cx, |m, _| {
        assert!(m.tools().is_empty() && m.tools_error().is_none());
        assert_eq!(*m.resources(), McpListing::NotOffered);
        assert_eq!(*m.prompts(), McpListing::NotOffered);
    });
    assert_eq!(selections(cx, &t), picked("whoami"));
    reconnect(cx, &t, McpScript::default());
    assert_eq!(selections(cx, &t), picked("whoami"));
}

#[gpui_kit::test]
fn a_tool_gone_from_a_good_listing_drops_the_pick(cx: &mut TestAppContext) {
    let t = tab(cx);
    open(cx, &t);
    t.m.update(cx, |m, cx| m.select_tool("whoami", cx));
    reconnect(
        cx,
        &t,
        McpScript {
            tools_changed: true,
            ..Default::default()
        },
    );
    assert_eq!(selections(cx, &t)[0].as_deref(), Some("add"));
}

#[gpui_kit::test]
fn a_reconnect_clears_the_last_result(cx: &mut TestAppContext) {
    let t = tab(cx);
    open(cx, &t);
    let root = t.s.root.clone();
    assert!(t.m.update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        t.m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    reconnect(cx, &t, McpScript::default());
    assert_eq!(t.m.read_with(cx, |m, _| m.last_call().cloned()), None);
}
