//! Hidden and direction-changing characters outside the approval question: marked in drawn
//! text, and shown as a named token in the command bar and the Process inputs.

use crate::support::*;

use apinata_app::mcp_launch::{CANCEL, ONCE};
use apinata_app::mcp_log::mcp_row;
use apinata_app::mcp_model::{McpModel, McpPhase};
use apinata_app::mcp_output_view::McpOutputView;
use apinata_app::request_editor::RequestEditor;
use apinata_app::tabs::TabId;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use tempfile::TempDir;

const RLO: char = '\u{202e}';
const MARK: char = '\u{fffd}';

// A stdio item whose program holds an override and does not exist, so starting it fails.
fn disguised(cx: &mut TestAppContext, tail: &str) -> (TempDir, Started, TabId) {
    http_ready(cx);
    let item = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: \"no\\u202Ede{tail}\"\n"
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("local.yml", &item)]);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("local.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (col, s, tab)
}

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

fn marked(text: &str) -> bool {
    text.contains(MARK) && !text.contains(RLO)
}

// Connects the disguised item, allows it once and waits for the start to fail.
fn fail_to_start(
    cx: &mut TestAppContext,
    s: &Started,
    tab: TabId,
) -> (Entity<McpModel>, Entity<McpOutputView>, String) {
    let e = editor(cx, s, tab);
    let (m, out) = cx.read(|app| {
        let e = e.read(app);
        (e.mcp_model().clone(), e.mcp_output().clone())
    });
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("local.yml"), cx));
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, CANCEL)
    });
    cx.update_window(s.win, |_, w, cx| w.click(ONCE, cx))
        .unwrap();
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| matches!(m.phase(), McpPhase::Failed(_)))
    });
    let reason = m.read_with(cx, |m, _| match m.phase() {
        McpPhase::Failed(reason) => reason.to_string(),
        other => panic!("{other:?}"),
    });
    (m, out, reason)
}

#[test]
fn the_badge_marks_hidden_characters_in_a_failure() {
    let failed = McpPhase::Failed("Couldn't start no\u{202e}de".into());
    assert_eq!(
        apinata_app::mcp_model::badge(&failed, None),
        "Couldn't start no\u{fffd}de"
    );
}

#[gpui_kit::test]
fn a_command_that_fails_to_start_is_drawn_with_its_override_marked(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, "");
    let (m, out, reason) = fail_to_start(cx, &s, tab);
    assert!(
        reason.contains(RLO),
        "the stored failure stays raw: {reason:?}"
    );
    let badge = label(cx, s.win, "mcp-badge").unwrap_or_default();
    assert!(marked(&badge), "{badge:?}");

    // The log row that names the command: its stored data is raw, its preview is marked.
    wait_real(cx, |cx| out.read_with(cx, |o, _| o.showing_log()));
    let (ix, row) = m.read_with(cx, |m, _| {
        let ix = (m.log().events())
            .position(|e| e.data.contains(RLO))
            .expect("a log row names the command");
        (ix, mcp_row(m.log().get(ix).expect("row")))
    });
    assert!(marked(&row.preview), "{:?}", row.preview);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(("mcp-row", ix), cx))
        .unwrap();
    cx.run_until_parked();
    let body = label(cx, s.win, ("mcp-row-body", ix)).expect("the row opened");
    assert!(marked(&body), "{body:?}");
}

#[gpui_kit::test]
fn a_cut_failure_shows_its_whole_text_marked_on_hover(cx: &mut TestAppContext) {
    let (_col, s, tab) = disguised(cx, &"-server".repeat(12));
    let (_m, _out, reason) = fail_to_start(cx, &s, tab);
    let badge = label(cx, s.win, "mcp-badge").unwrap_or_default();
    assert!(badge.ends_with('…') && marked(&badge), "{badge:?}");
    cx.update_window(s.win, |_, w, cx| w.hover("mcp-badge", cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    let tip = label(cx, s.win, "mcp-badge-tooltip").expect("the badge has a tooltip");
    assert!(marked(&tip), "{tip:?}");
    assert_eq!(tip.chars().count(), reason.chars().count());
}
