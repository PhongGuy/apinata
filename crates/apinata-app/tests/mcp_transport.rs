//! The MCP transport switch: both transports' fields stay, a live session blocks it, and a
//! command edit in flight is never written as a URL.

use crate::support::*;

use apinata_app::mcp_model::McpPhase;
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::snapshot::McpView;
use apinata_app::tabs::TabId;
use apinata_core::McpTransport;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};

fn editor(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    })
}

fn tab_of(cx: &mut TestAppContext, s: &Started, rel: &str) -> Entity<RequestEditor> {
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip(rel), true, cx))
            .expect("opens");
    frame(cx, s.win);
    editor(cx, s, tab)
}

fn mcp(cx: &mut TestAppContext, s: &Started, rel: &str) -> McpView {
    view_of(cx, &s.ws, &s.root, rel)
        .mcp
        .clone()
        .expect("mcp view")
}

fn switch(cx: &mut TestAppContext, e: &Entity<RequestEditor>, to: McpTransport) -> bool {
    let switched = e.update(cx, |e, cx| e.switch_mcp_transport(to, cx));
    cx.run_until_parked();
    switched
}

fn switchable(cx: &mut TestAppContext, e: &Entity<RequestEditor>) -> bool {
    cx.read(|app| e.read(app).transport_switchable(app))
}

#[gpui_kit::test]
fn switching_keeps_each_transports_fields(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "tools.yml");
    assert!(switchable(cx, &e));
    assert!(switch(cx, &e, McpTransport::Stdio));
    assert_eq!(mcp(cx, &s, "tools.yml").transport, McpTransport::Stdio);
    frame(cx, s.win);
    let sections = cx.read(|app| e.read(app).sections(app));
    assert!(
        sections.contains(&Section::Process) && !sections.contains(&Section::Headers),
        "{sections:?}"
    );
    assert_eq!(cx.read(|app| e.read(app).url(app)), "");
    cx.update_window(s.win, |_, w, cx| {
        e.update(cx, |e, cx| e.edit_url("node", w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(mcp(cx, &s, "tools.yml").command, "node");
    assert!(switch(cx, &e, McpTransport::Http));
    frame(cx, s.win);
    let back = view_of(cx, &s.ws, &s.root, "tools.yml");
    assert_eq!(back.url, "http://127.0.0.1:9/mcp");
    assert_eq!(back.mcp.as_ref().expect("mcp").command, "node");
    assert_eq!(
        cx.read(|app| e.read(app).url(app)),
        "http://127.0.0.1:9/mcp"
    );
}

#[gpui_kit::test]
fn a_command_edit_in_flight_holds_the_switch_back(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "local.yml");
    let switched = cx
        .update_window(s.win, |_, w, cx| {
            e.update(cx, |e, cx| {
                e.edit_url("uvx", w, cx);
                e.switch_mcp_transport(McpTransport::Http, cx)
            })
        })
        .unwrap();
    assert!(!switched, "the command edit is still on its way");
    cx.run_until_parked();
    let held = mcp(cx, &s, "local.yml");
    assert_eq!(
        (held.transport, held.command.as_str()),
        (McpTransport::Stdio, "uvx")
    );
    assert!(switch(cx, &e, McpTransport::Http));
    let v = view_of(cx, &s.ws, &s.root, "local.yml");
    assert_eq!(v.url, "");
    assert_eq!(v.mcp.as_ref().expect("mcp").command, "uvx");
}

#[gpui_kit::test]
fn a_live_session_blocks_the_switch_until_it_ends(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "tools.yml");
    let m = cx.read(|app| e.read(app).mcp_model().clone());
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Open)
    });
    assert!(!switchable(cx, &e));
    assert!(!switch(cx, &e, McpTransport::Stdio));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("mcp-transport-stdio", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(mcp(cx, &s, "tools.yml").transport, McpTransport::Http);
    m.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Closed)
    });
    assert!(switchable(cx, &e));
}

// Whether resting on the switch shows the locked tooltip.
fn locked_tip(cx: &mut TestAppContext, s: &Started) -> bool {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.hover("mcp-tag", cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    shown(cx, s.win, "mcp-transport-tip")
}

#[gpui_kit::test]
fn the_switch_redraws_locked_while_live_and_unlocked_after(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "tools.yml");
    assert!(!locked_tip(cx, &s), "idle: no lock");
    let m = cx.read(|app| e.read(app).mcp_model().clone());
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Open)
    });
    assert!(locked_tip(cx, &s), "live: the tooltip says why");
    m.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Closed)
    });
    assert!(!locked_tip(cx, &s), "closed: unlocked again");
}

#[gpui_kit::test]
fn clicking_a_segment_switches_and_the_tag_stays(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let s = started(cx, &col);
    let _e = tab_of(cx, &s, "tools.yml");
    assert!(shown(cx, s.win, "mcp-tag"));
    cx.update_window(s.win, |_, w, cx| w.click("mcp-transport-stdio", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(mcp(cx, &s, "tools.yml").transport, McpTransport::Stdio);
    assert!(shown(cx, s.win, "mcp-tag"));
    assert!(shown(cx, s.win, "mcp-transport-http"));
}

fn undo(cx: &mut TestAppContext, s: &Started, e: &Entity<RequestEditor>) {
    cx.update_window(s.win, |_, w, cx| e.update(cx, |e, cx| e.undo_edit(w, cx)))
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn undoing_a_switch_waits_until_the_session_ends(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "tools.yml");
    assert!(switch(cx, &e, McpTransport::Stdio));
    assert!(switch(cx, &e, McpTransport::Http));
    let m = cx.read(|app| e.read(app).mcp_model().clone());
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Open)
    });
    undo(cx, &s, &e);
    assert_eq!(
        mcp(cx, &s, "tools.yml").transport,
        McpTransport::Http,
        "undo must not flip the transport under a live session"
    );
    m.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Closed)
    });
    undo(cx, &s, &e);
    assert_eq!(mcp(cx, &s, "tools.yml").transport, McpTransport::Stdio);
}

fn toasts(cx: &mut TestAppContext, s: &Started) -> usize {
    cx.update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

// The words the held-undo toast reads out, if it is showing.
fn held_note(cx: &mut TestAppContext, s: &Started) -> Option<String> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find("undo-held")
            .and_then(|f| f.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn an_undo_held_by_a_live_session_says_to_disconnect(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "tools.yml");
    assert!(switch(cx, &e, McpTransport::Stdio));
    assert!(switch(cx, &e, McpTransport::Http));
    let m = cx.read(|app| e.read(app).mcp_model().clone());
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Open)
    });
    let before = toasts(cx, &s);
    assert_eq!(held_note(cx, &s), None);
    undo(cx, &s, &e);
    assert_eq!(
        mcp(cx, &s, "tools.yml").transport,
        McpTransport::Http,
        "nothing undone"
    );
    assert_eq!(toasts(cx, &s), before + 1, "the refusal shows a toast");
    assert_eq!(
        held_note(cx, &s).as_deref(),
        Some("Disconnect to undo changes to this request.")
    );
    m.update(cx, |m, cx| m.disconnect(cx));
}

// The segment `id` as assistive technology reads it: role, label, selected, disabled.
fn segment(
    cx: &mut TestAppContext,
    s: &Started,
    id: &'static str,
) -> (
    Option<gpui_kit::Role>,
    Option<String>,
    Option<bool>,
    Option<bool>,
) {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let el = w.find(id);
        (
            el.role(),
            el.label().map(str::to_owned),
            el.selected(),
            el.disabled(),
        )
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_segments_read_as_tabs_with_the_shown_one_selected(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "tools.yml");
    let tab = Some(gpui_kit::Role::Tab);
    let http = segment(cx, &s, "mcp-transport-http");
    let stdio = segment(cx, &s, "mcp-transport-stdio");
    assert_eq!(
        (http.0, http.1.as_deref(), http.2),
        (tab, Some("HTTP transport"), Some(true))
    );
    assert_eq!(
        (stdio.0, stdio.1.as_deref(), stdio.2),
        (tab, Some("stdio transport"), Some(false))
    );
    assert_ne!(stdio.3, Some(true), "idle: the switch takes clicks");
    let m = cx.read(|app| e.read(app).mcp_model().clone());
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Open)
    });
    assert_eq!(segment(cx, &s, "mcp-transport-stdio").3, Some(true));
    assert_eq!(segment(cx, &s, "mcp-transport-http").3, Some(true));
    m.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Closed)
    });
}

// The solid fills painted over exactly the segment `id`'s box.
fn fills_over(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Vec<gpui_kit::Hsla> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let scale = w.scale_factor();
        let b = w.find(id).bounds();
        let (l, t) = (b.left().as_f32() * scale, b.top().as_f32() * scale);
        let (r, bt) = (b.right().as_f32() * scale, b.bottom().as_f32() * scale);
        crate::support::whole_quads(w)
            .into_iter()
            .filter(|q| {
                let (x, y) = (q.bounds.origin.x.0, q.bounds.origin.y.0);
                let (x2, y2) = (x + q.bounds.size.width.0, y + q.bounds.size.height.0);
                (x - l).abs() < 1.
                    && (y - t).abs() < 1.
                    && (x2 - r).abs() < 1.
                    && (y2 - bt).abs() < 1.
            })
            .filter_map(|q| q.background.as_solid())
            .filter(|c| c.a > 0.)
            .collect()
    })
    .unwrap()
}

// The shown transport wears the pressed fill other selected switches use, the other segment
// none, and a live session keeps that fill so the locked switch still says which one is on.
#[gpui_kit::test]
fn the_shown_segment_is_filled_and_stays_filled_while_locked(cx: &mut TestAppContext) {
    use apinata_app::theme::{SelectedStyle, selected_look};
    use gpui_kit::component::ActiveTheme as _;
    http_ready(cx);
    let server = mcp_served(cx);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let e = tab_of(cx, &s, "tools.yml");
    let (_, on) = cx.update(|cx| selected_look(cx.theme(), SelectedStyle::Toggle));
    assert_eq!(
        fills_over(cx, &s, "mcp-transport-http"),
        vec![on],
        "idle: HTTP is shown"
    );
    assert_eq!(
        fills_over(cx, &s, "mcp-transport-stdio"),
        vec![],
        "idle: stdio is not"
    );
    let m = cx.read(|app| e.read(app).mcp_model().clone());
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Open)
    });
    assert_eq!(
        fills_over(cx, &s, "mcp-transport-http"),
        vec![on],
        "live: still marked"
    );
    assert_eq!(fills_over(cx, &s, "mcp-transport-stdio"), vec![], "live");
    m.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| *m.phase() == McpPhase::Closed)
    });
}
