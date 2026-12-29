//! The Density setting in the logs, the live events and the load figures.

use crate::support;
use crate::support::sse_server::{Script, event};
use crate::support::*;

use apinata_app::grpc_call_model::GrpcCallModel;
use apinata_app::grpc_log_view::GrpcLogView;
use apinata_app::grpc_model::GrpcModel;
use apinata_app::load_chart::{ChartPoint, Seen};
use apinata_app::load_figures::LoadFigures;
use apinata_app::response_pane::ResponseTab;
use apinata_app::settings::Density;
use apinata_app::ws_log_view::WsLogView;
use apinata_app::ws_model::WsModel;
use apinata_core::{
    GrpcBatch, GrpcEvent, GrpcEventKind, McpBatch, McpDirection, McpEvent, McpEventKind, WsBatch,
    WsDirection, WsEvent, WsEventKind,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, ScrollDelta, TestAppContext, WindowOptions, point, px,
};
use std::time::{Duration, SystemTime};

const HEIGHTS: [(Density, f32); 3] = [
    (Density::Compact, 24.),
    (Density::Comfortable, 32.),
    (Density::Default, 28.),
];
const EVENTS: u64 = 200;

// The log, at its end, is changed from Compact to Comfortable. The rows just above the view were
// measured while they were in it, so without a new measure a wheel would count them too short
// and move the log too far. Then, scrolled up, the rows in view take each density's height, one
// after the other, in the first frame after the change.
fn assert_log_follows(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    list: &'static str,
    row: &'static str,
) {
    set_prefs(cx, |s| s.density = Density::Compact);
    frame(cx, win);
    frame(cx, win);
    set_prefs(cx, |s| s.density = Density::Comfortable);
    frame(cx, win);
    let (ix, before) = cx
        .update_window(win, |_, w, _| {
            (0..EVENTS as usize)
                .find_map(|ix| w.try_find((row, ix)).map(|r| (ix, r.bounds().top())))
                .expect("a row in view")
        })
        .unwrap();
    let wheel = |cx: &mut TestAppContext, by: f32| {
        let up = ScrollDelta::Pixels(point(px(0.), px(by)));
        cx.update_window(win, |_, w, cx| w.scroll(list, up, cx))
            .unwrap();
        frame(cx, win);
    };
    wheel(cx, 100.);
    let after = bounds_of(cx, win, (row, ix)).top();
    let moved = f32::from(after - before);
    assert!(
        (moved - 100.).abs() <= 1.,
        "a 100 px wheel moved {moved} px"
    );
    wheel(cx, 700.);
    for (density, height) in HEIGHTS {
        set_prefs(cx, |s| s.density = density);
        next_frame(cx, win);
        let rows: Vec<_> = cx
            .update_window(win, |_, w, _| {
                (0..EVENTS as usize)
                    .filter_map(|ix| w.try_find((row, ix)).map(|r| r.bounds()))
                    .collect()
            })
            .unwrap();
        assert!(rows.len() > 5, "{density:?}: rows are in view");
        for pair in rows.windows(2) {
            let got = f32::from(pair[0].size.height);
            assert!((got - height).abs() <= 0.5, "{density:?}: {:?}", pair[0]);
            // One pixel is the line between two rows.
            let pitch = f32::from(pair[1].top() - pair[0].top());
            assert!((pitch - height - 1.).abs() <= 0.5, "{density:?}: {pair:?}");
        }
    }
}

#[gpui_kit::test]
fn websocket_rows_follow_while_scrolled(cx: &mut TestAppContext) {
    support::init(cx);
    let col = ws_collection("ws://127.0.0.1:9/ws");
    let s = started(cx, &col);
    let model = cx.new(|_| WsModel::new(s.ws.clone()));
    let m = model.clone();
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| WsLogView::new(m, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let events = (0..EVENTS)
        .map(|k| {
            let kind = WsEventKind::Received { binary: false };
            let data = format!("m{k}");
            let len = data.len() as u64;
            WsEvent::new(
                k,
                SystemTime::now(),
                WsDirection::Incoming,
                kind,
                data,
                len,
                false,
            )
        })
        .collect();
    model.update(cx, |m, cx| m.absorb(&WsBatch::new(events, 0), cx));
    assert_log_follows(cx, win, "ws-log-rows", "ws-row");
}

#[gpui_kit::test]
fn grpc_rows_follow_while_scrolled(cx: &mut TestAppContext) {
    support::init(cx);
    let col = two_requests();
    let s = started(cx, &col);
    let schema = cx.new(|_| GrpcModel::new(s.ws.clone()));
    let model = cx.new(|_| GrpcCallModel::new(s.ws.clone(), schema));
    let m = model.clone();
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| GrpcLogView::new(m, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let events = (0..EVENTS)
        .map(|k| {
            let data = format!("m{k}");
            let len = data.len() as u64;
            GrpcEvent::new(
                k,
                SystemTime::now(),
                GrpcEventKind::Received,
                data,
                len,
                false,
            )
        })
        .collect();
    model.update(cx, |m, cx| m.absorb(&GrpcBatch::new(events, 0), cx));
    assert_log_follows(cx, win, "grpc-log-rows", "grpc-row");
}

#[gpui_kit::test]
fn mcp_rows_follow_while_scrolled(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let (model, out) = editor_of(cx, &s, tab)
        .read_with(cx, |e, _| (e.mcp_model().clone(), e.mcp_output().clone()));
    out.update(cx, |o, cx| o.show_log(true, cx));
    let events = (0..EVENTS)
        .map(|k| {
            let kind = McpEventKind::Sent {
                method: Some(format!("m{k}")),
            };
            let out = McpDirection::Outgoing;
            McpEvent::new(k, SystemTime::now(), out, kind, "{}".to_owned(), 2, false)
        })
        .collect();
    model.update(cx, |m, cx| m.absorb(&McpBatch::new(events, 0), cx));
    assert_log_follows(cx, s.win, "mcp-log-rows", "mcp-row");
}

// The one event is the last row, which has no line under it, so its button is the whole row.
#[gpui_kit::test]
fn event_rows_follow_and_hold_their_copy_button(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = sse(cx, Script::sse(vec![event("one")]));
    let col = sse_collection(&server);
    let s = started(cx, &col);
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("send", cx))
        .unwrap();
    let editor = editor_of(cx, &s, tab);
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| m.live().is_some_and(|l| l.events().len() == 1))
    });
    let pane = editor.read_with(cx, |e, _| e.response().clone());
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Events, cx));
    for (density, height) in HEIGHTS {
        set_prefs(cx, |p| p.density = density);
        let row = bounds_of(cx, s.win, ("event-row", 0usize));
        let got = f32::from(row.size.height);
        assert!((got - height).abs() <= 0.5, "{density:?}: {row:?}");
        let copy = bounds_of(cx, s.win, ("event-copy", 0usize));
        assert!(
            copy.top() >= row.top() && copy.bottom() <= row.bottom(),
            "{density:?}: {copy:?} in {row:?}"
        );
    }
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
}

#[gpui_kit::test]
fn load_figures_follow_and_keep_their_text_in_the_row(cx: &mut TestAppContext) {
    support::init(cx);
    let col = two_requests();
    let _s = started(cx, &col);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| LoadFigures::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let points = (1..=3)
        .map(|end| ChartPoint {
            end: Duration::from_secs(end),
            target: 4,
            seen: Some(Seen {
                active: 3,
                sent: 20,
                error_pct: 2.5,
                p95_ms: Some(12.),
            }),
        })
        .collect();
    view.update(cx, |f, cx| f.set(points, false, cx));
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click("load-figures-table", cx))
        .unwrap();
    for (density, height) in HEIGHTS {
        for zoom in [0.5, 1.0, 1.5, 2.0] {
            set_prefs(cx, |p| {
                p.density = density;
                p.zoom = zoom;
            });
            frame(cx, win);
            let (row, text) = cx
                .update_window(win, |_, w, _| {
                    let table = w.within("load-points");
                    let row = table.find(("row", 0usize)).bounds();
                    (row, table.find(("load-text", 0usize)).bounds())
                })
                .unwrap();
            let at = format!("{density:?} at {zoom}");
            let got = f32::from(row.size.height);
            assert!((got - height * zoom).abs() <= 0.5, "{at}: {row:?}");
            assert!(
                text.top() >= row.top() && text.bottom() <= row.bottom() + px(0.5),
                "{at}: {text:?} in {row:?}"
            );
            if density == Density::Default && zoom == 1.0 {
                assert_eq!(text.top() - row.top(), px(4.), "where it is today");
            }
        }
    }
}
