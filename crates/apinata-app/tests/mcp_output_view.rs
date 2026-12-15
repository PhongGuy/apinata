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
    assert_eq!(
        badge,
        format!("Couldn't reach 127.0.0.1:{port}: connection refused")
    );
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
            None,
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
        None,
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

// The position of the log's response to `list` (such as "prompts"), once the pane has it.
fn list_response(m: &McpModel, list: &str) -> Option<usize> {
    let head = format!("\"result\":{{\"{list}\"");
    m.log().events().position(|e| e.data.contains(&head))
}

// The text an expanded log row shows for `ix`: the event's data, pretty-printed when JSON.
fn full_text(cx: &mut TestAppContext, m: &Entity<McpModel>, ix: usize) -> String {
    m.read_with(cx, |m, _| {
        let data = m.log().events().nth(ix).expect("event").data.clone();
        apinata_app::body_text::beautify_json(&data).unwrap_or(data)
    })
}

#[gpui_kit::test]
fn a_log_row_expands_to_its_full_text_and_closes_again(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_at(cx, None);
    let (m, out) = parts(cx, &s, tab);
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    // The resource and prompt lists run side by side, so the log is whole once both answers
    // are in it, in whichever order they came.
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            list_response(m, "resources").is_some() && list_response(m, "prompts").is_some()
        })
    });
    out.update(cx, |o, cx| o.show_log(true, cx));
    // The prompt listing is wider than any row, and the whole log fits the pane before it opens.
    let ix = m.read_with(cx, |m, _| list_response(m, "prompts").expect("listed"));
    assert!(!shown(cx, s.win, ("mcp-row-body", ix)));
    click(cx, s.win, ("mcp-row", ix));
    assert_eq!(
        label(cx, s.win, ("mcp-row-body", ix)),
        Some(full_text(cx, &m, ix))
    );
    // Its body outgrows the pane, yet its header stays in view for the click that closes it.
    let (row, list) = (
        bounds(cx, s.win, ("mcp-row", ix)),
        bounds(cx, s.win, "mcp-log-rows"),
    );
    let body = bounds(cx, s.win, ("mcp-row-body", ix));
    assert!(
        body.size.height > list.size.height,
        "the body {body:?} outgrows {list:?}"
    );
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "the opened row's header {row:?} stays inside the list {list:?}"
    );
    click(cx, s.win, ("mcp-row", ix));
    assert!(!shown(cx, s.win, ("mcp-row-body", ix)));
}

// A space, slash and plus, so the URL carries it encoded and the header carries it raw.
const BADGE_SECRET: &str = "Badge S3cret/41+qrs";

#[gpui_kit::test]
fn the_full_connect_error_keeps_its_secrets_masked(cx: &mut TestAppContext) {
    http_ready(cx);
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let server = handle.block_on(wiremock::MockServer::start());
    let refusal = format!(
        "the credentials {BADGE_SECRET} were refused by this server, so no session was opened"
    );
    handle.block_on(
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(wiremock::ResponseTemplate::new(400).set_body_string(refusal))
            .mount(&server),
    );
    let item = format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"{}/mcp?key={{{{token}}}}\"\n  headers:\n    - name: x-key\n      value: \"{{{{token}}}}\"\n  auth: inherit\n\nsettings:\n  timeout: 10000\n",
        server.uri()
    );
    let dev = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("tools.yml", &item),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let store = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&store, &c.secret_key("dev", "token"), BADGE_SECRET).unwrap();
    let s = started_with_store(cx, &col, std::sync::Arc::new(store));
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let (m, out) = parts(cx, &s, tab);
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| out.read_with(cx, |o, _| o.showing_log()));
    let reason = m.read_with(cx, |m, _| match m.phase() {
        apinata_app::mcp_model::McpPhase::Failed(reason) => reason.clone(),
        other => panic!("{other:?}"),
    });
    assert!(reason.contains("[redacted]"), "{reason}");
    let badge = label(cx, s.win, "mcp-badge").unwrap_or_default();
    assert!(badge.ends_with('…'), "the badge cuts a long error: {badge}");

    // Hovering the cut badge shows the whole error, as masked as the session made it, in a
    // window narrower than that error on one line.
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(760.), gpui_kit::px(800.)));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.hover("mcp-badge", cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    let tip = label(cx, s.win, "mcp-badge-tooltip").expect("the badge has a tooltip");
    assert_eq!(tip, reason);
    assert!(!tip.contains(BADGE_SECRET), "{tip}");
    // The whole error wraps inside the window rather than running past its edge.
    cx.update_window(s.win, |_, w, _| {
        let whole = gpui_kit::Bounds::new(gpui_kit::Point::default(), w.viewport_size());
        let tip = w.find("mcp-badge-tooltip").bounds();
        assert!(
            tip.left() >= whole.left() && tip.right() <= whole.right(),
            "the tooltip at {tip:?} leaves the window {whole:?}"
        );
    })
    .unwrap();

    // Every expanded log row, the masked URL and the error alike, keeps the secret hidden.
    let rows = m.read_with(cx, |m, _| m.log().events().len());
    assert!(rows >= 2, "the attempt and its error are logged");
    for ix in 0..rows {
        click(cx, s.win, ("mcp-row", ix));
        let body = label(cx, s.win, ("mcp-row-body", ix)).expect("expanded");
        assert_eq!(body, full_text(cx, &m, ix));
        assert!(!body.contains(BADGE_SECRET), "{body}");
        assert!(!body.contains("S3cret"), "{body}");
    }
    let error = label(cx, s.win, ("mcp-row-body", rows - 1)).unwrap_or_default();
    assert!(error.contains("[redacted]"), "{error}");
}

// A refused connect to a URL holding a secret shows the short line and logs the whole error,
// and neither shows the secret.
#[gpui_kit::test]
fn a_refused_connect_keeps_its_secrets_masked(cx: &mut TestAppContext) {
    http_ready(cx);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let item = format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"http://127.0.0.1:{port}/mcp?key={{{{token}}}}\"\n  auth: inherit\n\nsettings:\n  timeout: 10000\n"
    );
    let dev = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("tools.yml", &item),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let store = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&store, &c.secret_key("dev", "token"), BADGE_SECRET).unwrap();
    let s = started_with_store(cx, &col, std::sync::Arc::new(store));
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let (m, out) = parts(cx, &s, tab);
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| out.read_with(cx, |o, _| o.showing_log()));
    assert_eq!(
        label(cx, s.win, "mcp-badge").as_deref(),
        Some(format!("Couldn't reach 127.0.0.1:{port}: connection refused").as_str())
    );
    let rows = m.read_with(cx, |m, _| m.log().events().len());
    for ix in 0..rows {
        let text = full_text(cx, &m, ix);
        assert!(!text.contains("S3cret"), "{text}");
        assert!(!text.contains("S3cret%2F41"), "{text}");
    }
    let error = full_text(cx, &m, rows - 1);
    assert!(error.contains("could not connect"), "{error}");
}

fn many(from: u64, n: u64) -> apinata_core::McpBatch {
    let events = (from..from + n)
        .map(|k| {
            let kind = apinata_core::McpEventKind::Sent {
                method: Some(format!("m{k}")),
            };
            let data = "{}".to_owned();
            let at = std::time::SystemTime::now();
            let out = apinata_core::McpDirection::Outgoing;
            apinata_core::McpEvent::new(k, at, out, kind, data, 2, false)
        })
        .collect();
    apinata_core::McpBatch::new(events, 0)
}

/// The label of the highest log row that reaches into the list's visible area.
fn top_row(cx: &mut TestAppContext, win: AnyWindowHandle) -> String {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        let list = w.find("mcp-log-rows").bounds();
        (0..apinata_app::ws_log::LOG_EVENTS)
            .filter_map(|i| w.try_find(("mcp-row", i)))
            .find(|row| row.bounds().bottom() > list.top())
            .and_then(|row| row.label().map(str::to_owned))
            .expect("a row in view")
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_reader_scrolled_up_stays_on_the_same_row_as_old_events_drop(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, point, px};
    let (_server, _col, s, tab) = setup_at(cx, Some("http://127.0.0.1:9/mcp"));
    let (m, out) = parts(cx, &s, tab);
    out.update(cx, |o, cx| o.show_log(true, cx));
    let full = apinata_app::ws_log::LOG_EVENTS as u64;
    m.update(cx, |m, cx| m.absorb(&many(0, full), cx));
    let last = apinata_app::ws_log::LOG_EVENTS - 1;
    assert!(
        shown(cx, s.win, ("mcp-row", last)),
        "a new log follows its end"
    );
    let up = ScrollDelta::Pixels(point(px(0.), px(800.)));
    cx.update_window(s.win, |_, w, cx| w.scroll("mcp-log-rows", up, cx))
        .unwrap();
    assert!(
        !shown(cx, s.win, ("mcp-row", last)),
        "scrolled up from the end"
    );
    let top = top_row(cx, s.win);
    for k in 0..3 {
        m.update(cx, |m, cx| m.absorb(&many(full + 5 * k, 5), cx));
        assert_eq!(
            top_row(cx, s.win),
            top,
            "the top row stays after eviction {k}"
        );
        assert!(
            !shown(cx, s.win, ("mcp-row", last)),
            "not thrown to the end"
        );
    }
    assert_eq!(
        label(cx, s.win, "mcp-log-dropped").as_deref(),
        Some(apinata_app::log_feed::omitted_label(15, "event").as_str())
    );
}

#[gpui_kit::test]
fn a_reconnect_starts_the_rows_over_and_closes_opened_ones(cx: &mut TestAppContext) {
    // A port bound then released: nothing listens there, so the connect fails at once.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}/mcp");
    let (_server, _col, s, tab) = setup_at(cx, Some(&url));
    let (m, out) = parts(cx, &s, tab);
    out.update(cx, |o, cx| o.show_log(true, cx));
    m.update(cx, |m, cx| m.absorb(&many(0, 3), cx));
    // An earlier session that lost rows to its ring, so the dropped note shows.
    m.update(cx, |m, cx| {
        m.absorb(&apinata_core::McpBatch::new(Vec::new(), 4), cx)
    });
    click(cx, s.win, ("mcp-row", 0usize));
    assert!(shown(cx, s.win, ("mcp-row-body", 0usize)), "row 0 opened");
    assert!(shown(cx, s.win, "mcp-log-dropped"));
    let root = s.root.clone();
    assert!(m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            matches!(m.phase(), apinata_app::mcp_model::McpPhase::Failed(_))
        })
    });
    assert_eq!(
        label(cx, s.win, ("mcp-row", 0usize)).as_deref(),
        Some("Connecting")
    );
    assert!(
        !shown(cx, s.win, ("mcp-row-body", 0usize)),
        "the new session's first row starts closed"
    );
    assert!(
        !shown(cx, s.win, "mcp-log-dropped"),
        "the dropped count starts over"
    );
}

#[gpui_kit::test]
fn a_cancelled_call_shows_cancelled_and_no_tests(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_at(cx, None);
    let (m, out) = parts(cx, &s, tab);
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| m.read_with(cx, |m, _| !m.tools().is_empty()));
    out.update(cx, |o, cx| o.show_log(true, cx));
    m.update(cx, |m, cx| m.select_tool("slow", cx));
    assert!(m.update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx)));
    frame(cx, s.win);
    assert!(m.update(cx, |m, cx| m.cancel_call(cx)));
    assert_eq!(
        label(cx, s.win, "mcp-result-status").as_deref(),
        Some("Cancelled")
    );
    assert!(
        !out.read_with(cx, |o, _| o.showing_log()),
        "a cancel shows the result tab"
    );
    assert_eq!(label(cx, s.win, "mcp-result-message"), None);
    click(cx, s.win, "mcp-tab-tests");
    assert_eq!(
        label(cx, s.win, "mcp-tests-note").as_deref(),
        Some("No tests ran: the call was cancelled.")
    );
}
