//! The gRPC log pane: rows, expansion, the badge, Clear and the dropped count.

use crate::support::*;

use apinata_app::grpc_call_model::GrpcCallModel;
use apinata_app::grpc_log_view::GrpcLogView;
use apinata_app::grpc_model::GrpcModel;
use apinata_core::{GrpcBatch, GrpcEvent, GrpcEventKind};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use std::time::SystemTime;

fn ev(seq: u64, kind: GrpcEventKind, data: &str, truncated: bool) -> GrpcEvent {
    GrpcEvent::new(
        seq,
        SystemTime::now(),
        kind,
        data.into(),
        data.len() as u64,
        truncated,
    )
}

fn pane(
    cx: &mut TestAppContext,
    events: Vec<GrpcEvent>,
    dropped: u64,
) -> (
    AnyWindowHandle,
    Entity<GrpcCallModel>,
    tempfile::TempDir,
    tempfile::TempDir,
) {
    let col = echo_collection("grpc://127.0.0.1:9");
    let (state, ws, _root) = open_dir(cx, &col);
    crate::support::init(cx);
    let schema = cx.new(|_| GrpcModel::new(ws.clone()));
    let model = cx.new(|_| GrpcCallModel::new(ws.clone(), schema));
    let m = model.clone();
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| GrpcLogView::new(m, w, cx))
            })
        })
        .unwrap();
    model.update(cx, |m, cx| m.absorb(&GrpcBatch::new(events, dropped), cx));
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

fn call() -> Vec<GrpcEvent> {
    vec![
        ev(
            0,
            GrpcEventKind::Connecting,
            "grpc://127.0.0.1:9 /echo.Echo/Unary",
            false,
        ),
        ev(
            1,
            GrpcEventKind::Sent { index: 0 },
            "{\"text\":\"hi\"}",
            false,
        ),
        ev(2, GrpcEventKind::Received, "{\"text\":\"hi\"}", true),
        ev(
            3,
            GrpcEventKind::Trailers {
                status: 5,
                message: "no such thing".into(),
                metadata: vec![("x-why".into(), "gone".into())],
            },
            "NOT_FOUND: no such thing",
            false,
        ),
    ]
}

#[gpui_kit::test]
fn rows_cut_marks_badge_and_dropped_count_render(cx: &mut TestAppContext) {
    let (win, _m, _c, _s) = pane(cx, call(), 4);
    for i in 0..4usize {
        assert!(shown(cx, win, ("grpc-row", i)), "row {i}");
    }
    assert!(shown(cx, win, ("grpc-row-cut", 2usize)));
    assert!(!shown(cx, win, ("grpc-row-cut", 1usize)));
    assert_eq!(
        text(cx, win, "grpc-log-badge").as_deref(),
        Some("NOT_FOUND: no such thing")
    );
    assert_eq!(
        text(cx, win, "grpc-log-dropped").as_deref(),
        Some("4 earlier events not shown")
    );
    assert!(!shown(cx, win, "grpc-log-end-stream"), "no live stream");
    assert!(!shown(cx, win, "grpc-log-send-error"));
}

#[gpui_kit::test]
fn a_row_expands_to_its_full_text(cx: &mut TestAppContext) {
    let (win, _m, _c, _s) = pane(cx, call(), 0);
    assert!(!shown(cx, win, ("grpc-row-body", 3usize)));
    click(cx, win, ("grpc-row", 3usize));
    assert_eq!(
        text(cx, win, ("grpc-row-body", 3usize)).as_deref(),
        Some("x-why: gone")
    );
    click(cx, win, ("grpc-row", 1usize));
    assert_eq!(
        text(cx, win, ("grpc-row-body", 1usize)).as_deref(),
        Some("{\n  \"text\": \"hi\"\n}")
    );
    click(cx, win, ("grpc-row", 3usize));
    assert!(!shown(cx, win, ("grpc-row-body", 3usize)));
}

#[gpui_kit::test]
fn opening_a_tall_last_row_keeps_its_header_in_view(cx: &mut TestAppContext) {
    let items: Vec<String> = (0..400).map(|k| k.to_string()).collect();
    let tall = format!("{{\"items\":[{}]}}", items.join(","));
    let mut events = call();
    events.push(ev(4, GrpcEventKind::Received, &tall, false));
    let (win, _m, _c, _s) = pane(cx, events, 0);
    click(cx, win, ("grpc-row", 4usize));
    assert!(shown(cx, win, ("grpc-row-body", 4usize)));
    let (row, list) = cx
        .update_window(win, |_, w, _| {
            (
                w.find(("grpc-row", 4usize)).bounds(),
                w.find("grpc-log-rows").bounds(),
            )
        })
        .unwrap();
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "the opened row's header {row:?} stays inside the list {list:?}"
    );
}

#[gpui_kit::test]
fn clear_empties_the_rows(cx: &mut TestAppContext) {
    let (win, model, _c, _s) = pane(cx, call(), 0);
    click(cx, win, "grpc-log-clear");
    assert!(!shown(cx, win, ("grpc-row", 0usize)));
    assert_eq!(model.read_with(cx, |m, _| m.log().events().len()), 0);
}
