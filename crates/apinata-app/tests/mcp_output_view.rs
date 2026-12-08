//! The MCP output pane: badge, result blocks after a call, and the log rows.

use crate::support::*;

use apinata_app::mcp_model::McpModel;
use apinata_app::mcp_output_view::McpOutputView;
use apinata_app::tabs::TabId;
use gpui_kit::AppContext as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext};
use tempfile::TempDir;

fn setup_at(
    cx: &mut TestAppContext,
    url: Option<&str>,
) -> (Option<mcp_fixture::McpServer>, TempDir, Started, TabId) {
    http_ready(cx);
    let server = url.is_none().then(|| mcp_served(cx));
    let target = url.map_or_else(
        || server.as_ref().expect("served").url.clone(),
        str::to_owned,
    );
    let col = mcp_collection(&target);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (server, col, s, tab)
}

fn parts(
    cx: &mut TestAppContext,
    s: &Started,
    tab: TabId,
) -> (Entity<McpModel>, Entity<McpOutputView>) {
    cx.read(|app| {
        let editor = s
            .shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .read(app);
        (editor.mcp_model().clone(), editor.mcp_output().clone())
    })
}

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_call_fills_the_result_tab_and_the_log_tab_lists_the_exchange(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_at(cx, None);
    let (m, out) = parts(cx, &s, tab);
    assert_eq!(
        label(cx, s.win, "mcp-badge").as_deref(),
        Some("Not connected")
    );
    assert_eq!(
        label(cx, s.win, "mcp-result-empty").as_deref(),
        Some("Call a tool to see its result")
    );
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
    assert_eq!(
        label(cx, s.win, "mcp-badge").as_deref(),
        Some("Connected to fixture 1.2.3")
    );
    out.update(cx, |o, cx| o.show_log(true, cx));
    m.update(cx, |m, cx| {
        m.set_args("add", "{\"a\": 1, \"b\": 2}".into(), cx)
    });
    let root = s.root.clone();
    assert!(m.update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    assert!(
        !out.read_with(cx, |o, _| o.showing_log()),
        "a finished call shows its result"
    );
    assert_eq!(label(cx, s.win, "mcp-result-status").as_deref(), Some("OK"));
    assert_eq!(
        label(cx, s.win, ("mcp-block", 0usize)).as_deref(),
        Some("Text")
    );
    click(cx, s.win, "mcp-tab-log");
    assert_eq!(
        label(cx, s.win, ("mcp-row", 0usize)).as_deref(),
        Some("Connecting")
    );
    assert!(shown(cx, s.win, "mcp-log-rows"));
}

#[gpui_kit::test]
fn a_failed_connect_shows_the_reason_and_the_log(cx: &mut TestAppContext) {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_none, _col, s, tab) = setup_at(cx, Some(&format!("http://127.0.0.1:{port}/mcp")));
    let (m, out) = parts(cx, &s, tab);
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| out.read_with(cx, |o, _| o.showing_log()));
    let badge = label(cx, s.win, "mcp-badge").unwrap_or_default();
    assert!(badge.contains("could not connect"), "{badge}");
    assert_eq!(
        label(cx, s.win, ("mcp-row", 0usize)).as_deref(),
        Some("Connecting")
    );
}

#[gpui_kit::test]
fn a_disconnect_during_a_call_keeps_the_log_showing(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_at(cx, None);
    let (m, out) = parts(cx, &s, tab);
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
    assert!(m.update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    assert!(
        shown(cx, s.win, "mcp-result-scroll"),
        "the result column scrolls"
    );
    out.update(cx, |o, cx| o.show_log(true, cx));
    m.update(cx, |m, cx| m.select_tool("slow", cx));
    assert!(m.update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx)));
    frame(cx, s.win);
    m.update(cx, |m, cx| m.disconnect(cx));
    frame(cx, s.win);
    assert!(
        out.read_with(cx, |o, _| o.showing_log()),
        "a dropped call leaves the old result behind"
    );
}

#[gpui_kit::test]
fn the_block_editors_follow_the_wrap_setting_live(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_at(cx, None);
    let (_m, out) = parts(cx, &s, tab);
    assert!(out.read_with(cx, |o, _| o.wrap()));
    let settings = cx.update(|cx| cx.global::<apinata_app::app::AppState>().settings.clone());
    settings.update(cx, |p, cx| p.update(cx, |s| s.wrap_editors = false));
    frame(cx, s.win);
    assert!(!out.read_with(cx, |o, _| o.wrap()));
}

#[gpui_kit::test]
fn a_new_result_starts_at_the_top(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_at(cx, None);
    let (m, out) = parts(cx, &s, tab);
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
    // Blocks are as tall as their text, so the result needs long blocks to scroll at all.
    let long = (1..=200)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let args = serde_json::json!({ "texts": [&long, &long] }).to_string();
    let call = |cx: &mut TestAppContext| {
        assert!(m.update(cx, |m, cx| m.run_saved(
            &root,
            ip("tools.yml"),
            "echo",
            &args,
            cx
        )));
        wait_real(cx, |cx| {
            m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
        });
        frame(cx, s.win);
    };
    call(cx);
    let scroll = out.read_with(cx, |o, _| o.result_scroll().clone());
    scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-40.)));
    frame(cx, s.win);
    assert!(
        scroll.offset().y < gpui_kit::px(0.),
        "the column scrolled down before the next call"
    );
    // The same result again is still a new call, so it starts at the top too.
    call(cx);
    assert_eq!(scroll.offset().y, gpui_kit::px(0.));
}

/// Connects, calls the fixture's unlisted `echo` with one text block per string, and waits
/// until the result has laid out. The server and collection guards come back with the window.
struct Echoed {
    _server: Option<mcp_fixture::McpServer>,
    _col: TempDir,
    s: Started,
    out: Entity<McpOutputView>,
}

fn echo(cx: &mut TestAppContext, texts: &[&str]) -> Echoed {
    let (server, col, s, tab) = setup_at(cx, None);
    let (m, out) = parts(cx, &s, tab);
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
    let args = serde_json::json!({ "texts": texts }).to_string();
    assert!(m.update(cx, |m, cx| m.run_saved(
        &root,
        ip("tools.yml"),
        "echo",
        &args,
        cx
    )));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    frame(cx, s.win);
    frame(cx, s.win);
    Echoed {
        _server: server,
        _col: col,
        s,
        out,
    }
}

fn bounds(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| w.find(id).bounds())
        .unwrap()
}

fn wheel_over(cx: &mut TestAppContext, win: AnyWindowHandle, ix: usize, dy: f32) {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.scroll(
            ("mcp-block-editor", ix),
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(dy))),
            cx,
        )
    })
    .unwrap();
    frame(cx, win);
}

fn editor_max() -> gpui_kit::Pixels {
    apinata_app::style::at_zoom(apinata_app::style::EDITOR_HEIGHT, 1.0)
}

fn lines(n: usize) -> String {
    (1..=n)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[gpui_kit::test]
fn a_one_line_block_leaves_the_next_block_in_view(cx: &mut TestAppContext) {
    let Echoed { s, .. } = echo(cx, &["5", "{\"sum\": 5}"]);
    let first = bounds(cx, s.win, ("mcp-block-editor", 0usize));
    assert!(
        first.size.height < editor_max() / 3.,
        "a one-line block is {:?} tall",
        first.size.height
    );
    let column = bounds(cx, s.win, "mcp-result-scroll");
    let second = bounds(cx, s.win, ("mcp-block-editor", 1usize));
    assert!(
        second.bottom() <= column.bottom(),
        "the second block {second:?} sits inside the column {column:?}"
    );
}

#[gpui_kit::test]
fn a_long_block_stops_at_the_editor_height(cx: &mut TestAppContext) {
    let long = lines(200);
    let Echoed { s, .. } = echo(cx, &[&long]);
    let block = bounds(cx, s.win, ("mcp-block-editor", 0usize));
    assert_eq!(block.size.height, editor_max());
}

#[gpui_kit::test]
fn the_wheel_over_a_block_that_fits_scrolls_the_column(cx: &mut TestAppContext) {
    let (short, long) = (lines(10), lines(200));
    let Echoed { s, out, .. } = echo(cx, &[&short, &long, &long]);
    let scroll = out.read_with(cx, |o, _| o.result_scroll().clone());
    assert_eq!(scroll.offset().y, gpui_kit::px(0.));
    wheel_over(cx, s.win, 0, -30.);
    assert!(
        scroll.offset().y < gpui_kit::px(0.),
        "the column moved: {:?}",
        scroll.offset()
    );
}

#[gpui_kit::test]
fn the_wheel_over_a_capped_block_scrolls_that_block(cx: &mut TestAppContext) {
    let long = lines(200);
    let Echoed { s, out, .. } = echo(cx, &[&long, &long]);
    let scroll = out.read_with(cx, |o, _| o.result_scroll().clone());
    wheel_over(cx, s.win, 0, -30.);
    assert_eq!(scroll.offset().y, gpui_kit::px(0.));
}

#[gpui_kit::test]
fn turning_wrap_off_shrinks_a_wrapped_block_and_it_stays_put(cx: &mut TestAppContext) {
    let wide = "word ".repeat(400);
    let Echoed { s, .. } = echo(cx, &[&wide]);
    let wrapped = bounds(cx, s.win, ("mcp-block-editor", 0usize)).size.height;
    let settings = cx.update(|cx| cx.global::<apinata_app::app::AppState>().settings.clone());
    settings.update(cx, |p, cx| p.update(cx, |s| s.wrap_editors = false));
    frame(cx, s.win);
    let one_line = bounds(cx, s.win, ("mcp-block-editor", 0usize)).size.height;
    assert!(one_line < wrapped, "{one_line:?} < {wrapped:?}");
    for _ in 0..3 {
        frame(cx, s.win);
    }
    assert_eq!(
        bounds(cx, s.win, ("mcp-block-editor", 0usize)).size.height,
        one_line
    );
}
