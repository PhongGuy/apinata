//! The log pane renders the tab's events: rows, expansion, search, Clear, the badge.

use crate::support::Opened as _;
use crate::support::*;

use apinata_app::body_text::format_size;
use apinata_app::ws_log::LOG_EVENTS;
use apinata_app::ws_log_view::{EXPANDED_CAP, WsLogView};
use apinata_app::ws_model::WsModel;
use apinata_core::{ClosedBy, WsBatch, WsDirection, WsEvent, WsEventKind};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, ScrollDelta, TestAppContext, point, px};
use std::time::SystemTime;

fn ev(seq: u64, direction: WsDirection, kind: WsEventKind, data: &str, truncated: bool) -> WsEvent {
    WsEvent::new(
        seq,
        SystemTime::now(),
        direction,
        kind,
        data.into(),
        data.len() as u64,
        truncated,
    )
}

fn got(seq: u64, data: &str) -> WsEvent {
    ev(
        seq,
        WsDirection::Incoming,
        WsEventKind::Received { binary: false },
        data,
        false,
    )
}

fn empty_pane(
    cx: &mut TestAppContext,
) -> (
    AnyWindowHandle,
    Entity<WsModel>,
    tempfile::TempDir,
    tempfile::TempDir,
) {
    let col = ws_collection("ws://127.0.0.1:9/ws");
    let (state, ws, _root) = open_dir(cx, &col);
    crate::support::init(cx);
    let model = cx.new(|_| WsModel::new(ws.clone()));
    let m = model.clone();
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| WsLogView::new(m, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    (win, model, col, state)
}

fn pane(
    cx: &mut TestAppContext,
) -> (
    AnyWindowHandle,
    Entity<WsModel>,
    tempfile::TempDir,
    tempfile::TempDir,
) {
    let (win, model, col, state) = empty_pane(cx);
    let events = vec![
        ev(
            0,
            WsDirection::Info,
            WsEventKind::Opened {
                status: 101,
                headers: Vec::new(),
                protocol: None,
            },
            "101 Switching Protocols",
            false,
        ),
        ev(
            1,
            WsDirection::Outgoing,
            WsEventKind::Sent {
                title: Some("hello".into()),
                message_type: "json".into(),
                warnings: Vec::new(),
            },
            "{\"a\":1}",
            false,
        ),
        ev(
            2,
            WsDirection::Incoming,
            WsEventKind::Received { binary: false },
            "Alpha",
            true,
        ),
        ev(
            3,
            WsDirection::Incoming,
            WsEventKind::Received { binary: true },
            "00 01 ff",
            false,
        ),
    ];
    model.update(cx, |m, cx| m.absorb(&WsBatch::new(events, 7), cx));
    frame(cx, win);
    (win, model, col, state)
}

fn text(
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
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, win);
}

#[gpui_kit::test]
fn rows_badge_cut_and_dropped_count_render(cx: &mut TestAppContext) {
    let (win, _model, _c, _s) = pane(cx);
    assert_eq!(text(cx, win, "ws-badge").as_deref(), Some("Open"));
    for i in 0..4usize {
        assert!(shown(cx, win, ("ws-row", i)), "row {i}");
    }
    assert!(shown(cx, win, ("ws-row-cut", 2usize)));
    assert!(!shown(cx, win, ("ws-row-cut", 1usize)));
    assert_eq!(
        text(cx, win, "ws-log-dropped").as_deref(),
        Some("7 earlier events not shown")
    );
}

#[gpui_kit::test]
fn a_row_expands_to_its_pretty_body(cx: &mut TestAppContext) {
    let (win, _model, _c, _s) = pane(cx);
    assert!(!shown(cx, win, ("ws-row-body", 1usize)));
    click(cx, win, ("ws-row", 1usize));
    let want = apinata_app::body_text::beautify_json("{\"a\":1}").unwrap();
    assert_eq!(text(cx, win, ("ws-row-body", 1usize)), Some(want));
}

#[gpui_kit::test]
fn expansion_keeps_two_sessions_with_the_same_seq_apart(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = empty_pane(cx);
    model.update(cx, |m, cx| {
        m.absorb(&WsBatch::new(vec![got(0, "first")], 0), cx)
    });
    model.update(cx, |m, cx| m.restart_log(cx));
    model.update(cx, |m, cx| {
        m.absorb(&WsBatch::new(vec![got(0, "second")], 0), cx)
    });
    frame(cx, win);
    click(cx, win, ("ws-row", 1usize));
    assert_eq!(
        text(cx, win, ("ws-row-body", 1usize)).as_deref(),
        Some("second")
    );
    assert!(
        !shown(cx, win, ("ws-row-body", 0usize)),
        "the earlier session's seq 0 stays closed"
    );
}

#[gpui_kit::test]
fn search_narrows_rows_and_clear_empties_the_log(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = pane(cx);
    type_at_end(cx, win, None, "ws-log-search", "alpha");
    assert_eq!(text(cx, win, "ws-log-matches").as_deref(), Some("1 of 4"));
    assert!(shown(cx, win, ("ws-row", 0usize)));
    assert!(!shown(cx, win, ("ws-row", 1usize)));
    click(cx, win, "ws-log-clear");
    assert_eq!(model.read_with(cx, |m, _| m.log().events().len()), 0);
    assert!(!shown(cx, win, "ws-log-dropped"));
}

#[gpui_kit::test]
fn the_badge_follows_a_close_and_the_composer_waits_for_open(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = pane(cx);
    let closed = ev(
        4,
        WsDirection::Info,
        WsEventKind::Closed {
            code: Some(4001),
            reason: "bye".into(),
            by: ClosedBy::Server,
        },
        "",
        false,
    );
    model.update(cx, |m, cx| m.absorb(&WsBatch::new(vec![closed], 0), cx));
    assert_eq!(
        text(cx, win, "ws-badge").as_deref(),
        Some("Closed 4001 bye")
    );
    type_at_end(cx, win, None, "ws-composer", "x");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, win);
    assert_eq!(
        text(cx, win, "ws-send-error").as_deref(),
        Some("Connect first")
    );
}

fn many(from: u64, n: u64) -> WsBatch {
    WsBatch::new(
        (from..from + n).map(|k| got(k, &format!("m{k}"))).collect(),
        0,
    )
}

#[gpui_kit::test]
fn a_reader_scrolled_up_on_a_full_log_stays_put_as_events_arrive(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = empty_pane(cx);
    let full = LOG_EVENTS as u64;
    model.update(cx, |m, cx| m.absorb(&many(0, full), cx));
    let last = LOG_EVENTS - 1;
    assert!(
        shown(cx, win, ("ws-row", last)),
        "a new log follows its end"
    );
    let up = ScrollDelta::Pixels(point(px(0.), px(800.)));
    cx.update_window(win, |_, w, cx| w.scroll("ws-log-rows", up, cx))
        .unwrap();
    assert!(
        !shown(cx, win, ("ws-row", last)),
        "scrolled up from the end"
    );
    for k in 0..3 {
        model.update(cx, |m, cx| m.absorb(&many(full + 5 * k, 5), cx));
        assert!(!shown(cx, win, ("ws-row", 0usize)), "not thrown to the top");
        assert!(!shown(cx, win, ("ws-row", last)), "not thrown to the end");
    }
}

/// A JSON array with one line per item once pretty-printed, far taller than the pane.
fn tall_json() -> String {
    let items: Vec<String> = (0..400).map(|k| k.to_string()).collect();
    format!("[{}]", items.join(","))
}

// Whether the element's whole box lies inside the list's box.
fn inside(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
    list: &'static str,
) -> bool {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        let (b, l) = (w.find(id).bounds(), w.find(list).bounds());
        b.top() >= l.top() && b.bottom() <= l.bottom()
    })
    .unwrap()
}

#[gpui_kit::test]
fn opening_a_tall_last_row_keeps_its_header_in_view(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = pane(cx);
    model.update(cx, |m, cx| {
        m.absorb(&WsBatch::new(vec![got(4, &tall_json())], 0), cx)
    });
    frame(cx, win);
    click(cx, win, ("ws-row", 4usize));
    assert!(shown(cx, win, ("ws-row-body", 4usize)));
    assert!(
        inside(cx, win, ("ws-row", 4usize), "ws-log-rows"),
        "the opened row's header stays in view"
    );
    // The open row stops the log following its end, so a new event leaves the header alone.
    model.update(cx, |m, cx| {
        m.absorb(&WsBatch::new(vec![got(5, "later")], 0), cx)
    });
    assert!(inside(cx, win, ("ws-row", 4usize), "ws-log-rows"));
    click(cx, win, ("ws-row", 4usize));
    assert!(
        !shown(cx, win, ("ws-row-body", 4usize)),
        "a second click closes it"
    );
}

#[gpui_kit::test]
fn a_search_takes_in_new_matches_and_lets_evicted_ones_go(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = pane(cx);
    type_at_end(cx, win, None, "ws-log-search", "alpha");
    model.update(cx, |m, cx| {
        m.absorb(&WsBatch::new(vec![got(4, "alpha two")], 0), cx)
    });
    assert_eq!(text(cx, win, "ws-log-matches").as_deref(), Some("2 of 5"));
    assert!(shown(cx, win, ("ws-row", 1usize)));
    model.update(cx, |m, cx| m.clear_log(cx));
    assert_eq!(text(cx, win, "ws-log-matches").as_deref(), Some("0 of 0"));
    assert!(!shown(cx, win, ("ws-row", 0usize)));
}

#[gpui_kit::test]
fn a_large_expanded_row_is_capped_with_a_note(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = empty_pane(cx);
    let big = "x".repeat(EXPANDED_CAP * 3);
    model.update(cx, |m, cx| {
        m.absorb(&WsBatch::new(vec![got(0, &big)], 0), cx)
    });
    frame(cx, win);
    click(cx, win, ("ws-row", 0usize));
    let body = text(cx, win, ("ws-row-body", 0usize)).unwrap();
    assert_eq!(body.len(), EXPANDED_CAP);
    let want = format!(
        "Showing the first {} of {}.",
        format_size(EXPANDED_CAP as u64),
        format_size(big.len() as u64)
    );
    assert_eq!(text(cx, win, ("ws-row-cap", 0usize)), Some(want));
}

#[gpui_kit::test]
fn a_socketio_pane_has_no_composer(cx: &mut TestAppContext) {
    let l = crate::sio_connect::sio_live(cx);
    crate::sio_connect::connect_open(cx, &l);
    crate::support::init(cx);
    let m = l.model.clone();
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| WsLogView::new(m, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    assert!(shown(cx, win, ("ws-row", 0usize)));
    assert!(!present(cx, win, "ws-composer"));
    assert!(!present(cx, win, "ws-composer-send"));
}

#[gpui_kit::test]
fn the_composer_marks_hidden_characters(cx: &mut TestAppContext) {
    let (win, _model, _c, _s) = pane(cx);
    assert_marks_hidden(cx, win, "ws-composer");
}

fn warned_sent(seq: u64, warnings: Vec<apinata_core::Warning>) -> WsEvent {
    ev(
        seq,
        WsDirection::Outgoing,
        WsEventKind::Sent {
            title: None,
            message_type: "text".into(),
            warnings,
        },
        "hi",
        false,
    )
}

// A sent message's warnings mark its row, and their lines show once the row is opened.
#[gpui_kit::test]
fn a_warned_sent_row_is_marked_and_lists_its_warnings_when_opened(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = empty_pane(cx);
    let warnings = vec![
        apinata_core::Warning::ScriptsNotRun,
        apinata_core::Warning::HiddenCharactersOmitted(2),
    ];
    let batch = WsBatch::new(
        vec![warned_sent(0, warnings), warned_sent(1, Vec::new())],
        0,
    );
    model.update(cx, |m, cx| m.absorb(&batch, cx));
    assert_eq!(
        text(cx, win, ("ws-row-warned", 0usize)).as_deref(),
        Some("2 warnings")
    );
    let name = text(cx, win, ("ws-row", 0usize)).unwrap_or_default();
    assert!(name.ends_with(", with warnings"), "{name}");
    let clean = text(cx, win, ("ws-row", 1usize)).unwrap_or_default();
    assert!(!clean.contains("warnings"), "{clean}");
    assert!(!shown(cx, win, ("ws-row-warned", 1usize)), "a clean row");
    assert!(!shown(cx, win, ("ws-row-warnings", 0usize)));
    click(cx, win, ("ws-row", 0usize));
    assert_eq!(
        text(cx, win, ("ws-row-body", 0usize)).as_deref(),
        Some("hi")
    );
    let want = "Scripts not executed\nHidden characters in 2 more places are not listed";
    assert_eq!(
        text(cx, win, ("ws-row-warnings", 0usize)).as_deref(),
        Some(want)
    );
    click(cx, win, ("ws-row", 1usize));
    assert!(shown(cx, win, ("ws-row-body", 1usize)));
    assert!(!shown(cx, win, ("ws-row-warnings", 1usize)));
}
