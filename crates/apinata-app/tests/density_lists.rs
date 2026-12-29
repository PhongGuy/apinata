//! The Density setting in the logs, the live events and the load figures.

use crate::support;
use crate::support::sse_server::{Script, Step, event};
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

// The first row of `list` that shows, wholly or in part.
fn top_row(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    list: &'static str,
    row: &'static str,
) -> usize {
    cx.update_window(win, |_, w, _| {
        let top = w.find(list).bounds().top();
        (0..EVENTS as usize)
            .find(|ix| {
                w.try_find((row, *ix))
                    .is_some_and(|r| r.bounds().bottom() > top + px(1.))
            })
            .expect("a row in view")
    })
    .unwrap()
}

// Whether the last row ends inside the box of `list`.
fn ends_with_last(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    list: &'static str,
    row: &'static str,
) -> bool {
    cx.update_window(win, |_, w, _| {
        let bottom = w.find(list).bounds().bottom();
        w.try_find((row, EVENTS as usize - 1))
            .is_some_and(|r| r.bounds().bottom() <= bottom + px(1.))
    })
    .unwrap()
}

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
    assert!(ends_with_last(cx, win, list, row), "it follows its end");
    wheel(cx, 100.);
    let after = bounds_of(cx, win, (row, ix)).top();
    let moved = f32::from(after - before);
    assert!(
        (moved - 100.).abs() <= 1.,
        "a 100 px wheel moved {moved} px"
    );
    wheel(cx, 700.);
    let top = top_row(cx, win, list, row);
    for (density, height) in HEIGHTS {
        set_prefs(cx, |s| s.density = density);
        next_frame(cx, win);
        assert_eq!(top_row(cx, win, list, row), top, "{density:?}: at the top");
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

const LIST: &str = "response-events";
const ROW: &str = "event-row";

// A response of 200 events in its Events tab, finished or still open.
fn many_events(
    cx: &mut TestAppContext,
    live: bool,
) -> (
    tempfile::TempDir,
    Started,
    gpui_kit::Entity<apinata_app::request_editor::RequestEditor>,
) {
    http_ready(cx);
    let mut steps: Vec<_> = (0..EVENTS).map(|k| event(&format!("m{k}"))).collect();
    if !live {
        steps.push(Step::Finish);
    }
    let server = sse(cx, Script::sse(steps));
    let col = sse_collection(&server);
    let s = started(cx, &col);
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("send", cx))
        .unwrap();
    let editor = editor_of(cx, &s, tab);
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    if live {
        wait_real(cx, |cx| {
            model.read_with(cx, |m, _| {
                m.live()
                    .is_some_and(|l| l.events().len() == EVENTS as usize)
            })
        });
    } else {
        finished(cx, &model);
    }
    let pane = editor.read_with(cx, |e, _| e.response().clone());
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Events, cx));
    frame(cx, s.win);
    frame(cx, s.win);
    (col, s, editor)
}

fn wheel_events(cx: &mut TestAppContext, s: &Started, by: f32) {
    let delta = ScrollDelta::Pixels(point(px(0.), px(by)));
    cx.update_window(s.win, |_, w, cx| w.scroll(LIST, delta, cx))
        .unwrap();
    frame(cx, s.win);
}

// Changes the settings and draws once, as the app does: the first frame must be right already.
fn change(
    cx: &mut TestAppContext,
    s: &Started,
    f: impl FnOnce(&mut apinata_app::settings::Settings),
) {
    set_prefs(cx, f);
    next_frame(cx, s.win);
}

fn assert_events_keep_their_top(cx: &mut TestAppContext, s: &Started) {
    let top = top_row(cx, s.win, LIST, ROW);
    assert!(top > 20, "scrolled well into the list: {top}");
    for (density, _) in HEIGHTS {
        change(cx, s, |p| p.density = density);
        assert_eq!(top_row(cx, s.win, LIST, ROW), top, "{density:?}");
    }
    for zoom in [1.1, 1.2, 0.9, 1.] {
        change(cx, s, |p| p.zoom = zoom);
        assert_eq!(top_row(cx, s.win, LIST, ROW), top, "zoom {zoom}");
    }
    for round in 0..10 {
        change(cx, s, |p| p.density = HEIGHTS[round % 3].0);
    }
    assert_eq!(
        top_row(cx, s.win, LIST, ROW),
        top,
        "no drift in ten changes"
    );
}

#[gpui_kit::test]
fn scrolled_events_keep_their_top_row(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    // Not a whole number of rows, so the top row is partly hidden.
    wheel_events(cx, &s, -(28. * 60. + 11.));
    assert_events_keep_their_top(cx, &s);
}

#[gpui_kit::test]
fn filtered_events_keep_their_top_row(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    replace_input(cx, s.win, None, "events-filter-input", "1");
    frame(cx, s.win);
    wheel_events(cx, &s, -(28. * 40.));
    assert!(present(cx, s.win, (ROW, 42usize)));
    assert!(!present(cx, s.win, (ROW, 119usize)), "fewer than all");
    assert_events_keep_their_top(cx, &s);
}

#[gpui_kit::test]
fn events_at_their_start_stay_there(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    for (density, _) in HEIGHTS {
        change(cx, &s, |p| p.density = density);
        assert_eq!(top_row(cx, s.win, LIST, ROW), 0, "{density:?}");
    }
}

fn assert_events_stay_at_their_end(cx: &mut TestAppContext, s: &Started) {
    wheel_events(cx, s, -100_000.);
    assert!(ends_with_last(cx, s.win, LIST, ROW));
    for (density, _) in HEIGHTS {
        change(cx, s, |p| p.density = density);
        assert!(ends_with_last(cx, s.win, LIST, ROW), "{density:?}");
    }
    for zoom in [1.5, 0.8, 1.] {
        change(cx, s, |p| p.zoom = zoom);
        assert!(ends_with_last(cx, s.win, LIST, ROW), "zoom {zoom}");
    }
}

#[gpui_kit::test]
fn finished_events_at_their_end_stay_there(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    assert_events_stay_at_their_end(cx, &s);
}

#[gpui_kit::test]
fn live_events_at_their_end_stay_there(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, true);
    assert_events_stay_at_their_end(cx, &s);
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
}

const SCALES: [f32; 4] = [1., 1.25, 1.5, 2.];
const SMALL_ZOOMS: [f32; 5] = [0.5, 0.6, 0.7, 0.8, 0.9];

// Runs `check` with the list wheeled to its end at each small zoom on each display scale, where
// a row's height is seldom a whole number of pixels.
fn at_the_end_of_each_small_zoom(
    cx: &mut TestAppContext,
    s: &Started,
    list: &'static str,
    mut check: impl FnMut(&mut TestAppContext, &str),
) {
    cx.simulate_window_resize(s.win, gpui_kit::size(px(1280.), px(800.)));
    frame(cx, s.win);
    for scale in SCALES {
        cx.simulate_window_scale_factor_change(s.win, scale);
        for zoom in SMALL_ZOOMS {
            change(cx, s, |p| p.zoom = zoom);
            frame(cx, s.win);
            for by in [300., -100_000.] {
                let delta = ScrollDelta::Pixels(point(px(0.), px(by)));
                cx.update_window(s.win, |_, w, cx| w.scroll(list, delta, cx))
                    .unwrap();
                frame(cx, s.win);
            }
            check(cx, &format!("zoom {zoom}, scale {scale}"));
        }
    }
}

fn assert_events_wheeled_to_their_end_stay(cx: &mut TestAppContext, s: &Started) {
    let mut lost = Vec::new();
    at_the_end_of_each_small_zoom(cx, s, LIST, |cx, at| {
        assert!(ends_with_last(cx, s.win, LIST, ROW), "{at}");
        change(cx, s, |p| p.density = Density::Comfortable);
        if !ends_with_last(cx, s.win, LIST, ROW) {
            lost.push(format!("{at}, density"));
        }
        change(cx, s, |p| p.density = Density::Default);
        wheel_events(cx, s, 300.);
        wheel_events(cx, s, -100_000.);
        change(cx, s, |p| p.zoom = 1.);
        if !ends_with_last(cx, s.win, LIST, ROW) {
            lost.push(format!("{at}, zoom"));
        }
    });
    assert!(lost.is_empty(), "{lost:#?}");
}

#[gpui_kit::test]
fn finished_events_wheeled_to_their_end_stay_at_any_zoom(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    assert_events_wheeled_to_their_end_stay(cx, &s);
}

#[gpui_kit::test]
fn live_events_wheeled_to_their_end_stay_at_any_zoom(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, true);
    assert_events_wheeled_to_their_end_stay(cx, &s);
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
}

#[gpui_kit::test]
fn a_live_body_wheeled_to_its_end_stays_at_any_zoom(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, true);
    let pane = editor.read_with(cx, |e, _| e.response().clone());
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Body, cx));
    frame(cx, s.win);
    let last = pane.read_with(cx, |p, cx| p.live_rows(cx).len()) - 1;
    let mut lost = Vec::new();
    at_the_end_of_each_small_zoom(cx, &s, "live-body", |cx, at| {
        assert!(present(cx, s.win, ("live-row", last)), "{at}");
        change(cx, &s, |p| p.zoom = 1.);
        frame(cx, s.win);
        if !present(cx, s.win, ("live-row", last)) {
            lost.push(at.to_owned());
        }
    });
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
    assert!(lost.is_empty(), "{lost:#?}");
}

// The keys change the zoom as a person does: the box of the list gets its new height a frame
// before the rows get theirs.
fn assert_the_end_stays_through_the_zoom_keys(
    cx: &mut TestAppContext,
    s: &Started,
    list: &'static str,
    at_end: impl Fn(&mut TestAppContext) -> bool,
) {
    cx.simulate_window_scale_factor_change(s.win, 1.);
    cx.simulate_window_resize(s.win, gpui_kit::size(px(1280.), px(800.)));
    frame(cx, s.win);
    for _ in 0..5 {
        press_key(cx, s.win, &secondary("-"));
    }
    for by in [2000., -30_000.] {
        let delta = ScrollDelta::Pixels(point(px(0.), px(by)));
        cx.update_window(s.win, |_, w, cx| w.scroll(list, delta, cx))
            .unwrap();
        frame(cx, s.win);
    }
    assert!(at_end(cx), "after the wheel");
    press_key(cx, s.win, &secondary("0"));
    assert!(at_end(cx), "after the zoom");
}

#[gpui_kit::test]
fn finished_events_at_their_end_stay_through_the_zoom_keys(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    assert_the_end_stays_through_the_zoom_keys(cx, &s, LIST, |cx| {
        ends_with_last(cx, s.win, LIST, ROW)
    });
}

#[gpui_kit::test]
fn live_events_at_their_end_stay_through_the_zoom_keys(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, true);
    assert_the_end_stays_through_the_zoom_keys(cx, &s, LIST, |cx| {
        ends_with_last(cx, s.win, LIST, ROW)
    });
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
}

#[gpui_kit::test]
fn a_live_body_at_its_end_stays_through_the_zoom_keys(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, true);
    let pane = editor.read_with(cx, |e, _| e.response().clone());
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Body, cx));
    frame(cx, s.win);
    let last = pane.read_with(cx, |p, cx| p.live_rows(cx).len()) - 1;
    assert_the_end_stays_through_the_zoom_keys(cx, &s, "live-body", |cx| {
        present(cx, s.win, ("live-row", last))
    });
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
}

// A slow touchpad scroll moves less than a pixel at a time, and must not be pulled back.
fn assert_a_slow_scroll_leaves_the_end(
    cx: &mut TestAppContext,
    s: &Started,
    list: &'static str,
    last: (&'static str, usize),
) {
    let wheel = |cx: &mut TestAppContext, by| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(by)));
        cx.update_window(s.win, |_, w, cx| w.scroll(list, delta, cx))
            .unwrap();
        frame(cx, s.win);
    };
    wheel(cx, -100_000.);
    // A finished list holds its end after this, a live one always does.
    change(cx, s, |p| p.density = Density::Comfortable);
    let before = bounds_of(cx, s.win, last).top();
    for _ in 0..20 {
        wheel(cx, 0.5);
    }
    let after = bounds_of(cx, s.win, last).top();
    assert!(after - before >= px(9.), "{before:?} {after:?}");
}

#[gpui_kit::test]
fn a_slow_scroll_leaves_the_end_of_finished_events(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    assert_a_slow_scroll_leaves_the_end(cx, &s, LIST, (ROW, 199));
}

#[gpui_kit::test]
fn a_slow_scroll_leaves_the_end_of_live_events(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, true);
    assert_a_slow_scroll_leaves_the_end(cx, &s, LIST, (ROW, 199));
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
}

#[gpui_kit::test]
fn a_slow_scroll_leaves_the_end_of_a_live_body(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, true);
    let pane = editor.read_with(cx, |e, _| e.response().clone());
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Body, cx));
    frame(cx, s.win);
    let last = pane.read_with(cx, |p, cx| p.live_rows(cx).len()) - 1;
    assert_a_slow_scroll_leaves_the_end(cx, &s, "live-body", ("live-row", last));
    let model = editor.read_with(cx, |e, _| e.send_model().clone());
    model.update(cx, |m, cx| m.cancel(cx));
    finished(cx, &model);
}

// The density can change while another tab of the response shows.
#[gpui_kit::test]
fn events_keep_their_top_row_while_another_tab_shows(cx: &mut TestAppContext) {
    let (_col, s, editor) = many_events(cx, false);
    wheel_events(cx, &s, -(28. * 60.));
    let top = top_row(cx, s.win, LIST, ROW);
    let pane = editor.read_with(cx, |e, _| e.response().clone());
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Headers, cx));
    frame(cx, s.win);
    change(cx, &s, |p| p.density = Density::Comfortable);
    pane.update(cx, |p, cx| p.set_tab(ResponseTab::Events, cx));
    frame(cx, s.win);
    assert_eq!(top_row(cx, s.win, LIST, ROW), top);
}

// Picking an event opens its details under the list, which gets shorter: the row stays in view.
#[gpui_kit::test]
fn an_event_picked_at_the_end_stays_in_view_after_a_density_change(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    wheel_events(cx, &s, -100_000.);
    change(cx, &s, |p| p.density = Density::Comfortable);
    let top = top_row(cx, s.win, LIST, ROW) + 1;
    cx.update_window(s.win, |_, w, cx| w.click((ROW, top), cx))
        .unwrap();
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(present(cx, s.win, (ROW, top)));
    assert!(top_row(cx, s.win, LIST, ROW) <= top);
}

#[gpui_kit::test]
fn an_event_picked_at_the_end_stays_in_view_when_the_rows_grow(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    wheel_events(cx, &s, -100_000.);
    let top = top_row(cx, s.win, LIST, ROW) + 1;
    cx.update_window(s.win, |_, w, cx| w.click((ROW, top), cx))
        .unwrap();
    frame(cx, s.win);
    change(cx, &s, |p| p.density = Density::Comfortable);
    assert!(top_row(cx, s.win, LIST, ROW) <= top);
    assert!(present(cx, s.win, (ROW, top)));
}

#[gpui_kit::test]
fn a_wheel_leaves_the_end_after_a_density_change(cx: &mut TestAppContext) {
    let (_col, s, _editor) = many_events(cx, false);
    wheel_events(cx, &s, -100_000.);
    change(cx, &s, |p| p.density = Density::Comfortable);
    let before = bounds_of(cx, s.win, (ROW, 199usize)).top();
    wheel_events(cx, &s, 5.);
    frame(cx, s.win);
    let after = bounds_of(cx, s.win, (ROW, 199usize)).top();
    assert!((f32::from(after - before) - 5.).abs() <= 1., "{after:?}");
}
