//! Cancel and the button that starts the work share a place and swap at once while the work is
//! planned, so the second half of a double click must not undo the first.

use crate::load_view::load_tab;
use crate::support;

use apinata_app::load_model::{LoadModel, LoadState};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, AppContext as _, Entity, InputEvent as _, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, TestAppContext, Window,
};
use support::*;
use wiremock::ResponseTemplate;

// Presses and releases the left button at `at`, as click `count` of a quick series.
fn click_at(w: &mut Window, at: Point<Pixels>, count: usize, cx: &mut App) {
    let down = MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::none(),
        click_count: count,
        first_mouse: false,
    };
    let up = MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Modifiers::none(),
        click_count: count,
    };
    w.dispatch_event(down.to_platform_input(), cx);
    w.dispatch_event(up.to_platform_input(), cx);
    w.render_frame(cx);
}

#[gpui_kit::test]
fn cancel_replaces_start_at_once_and_ignores_a_double_click(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let s = started(cx, &col);
    let m = load_tab(cx, &s);
    let planning =
        |m: &Entity<LoadModel>, cx: &App| matches!(m.read(cx).state(), LoadState::Planning);
    // Nothing runs between these events, so the load test is still planning at each of them.
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let start = w.find("load-start").bounds().center();
        click_at(w, start, 1, cx);
        assert!(planning(&m, cx));
        assert!(w.try_find("load-start").is_none());
        // The second half of the double click, where Start was and where Cancel is.
        let cancel = w.find("load-cancel").bounds().center();
        click_at(w, start, 2, cx);
        click_at(w, cancel, 2, cx);
        assert!(planning(&m, cx), "a double click cancelled the start");

        click_at(w, cancel, 1, cx);
        assert!(matches!(m.read(cx).state(), LoadState::Idle));
        assert!(w.find("load-start").bounds().contains(&cancel));
        click_at(w, cancel, 2, cx);
        assert!(matches!(m.read(cx).state(), LoadState::Idle));
    })
    .unwrap();
    cx.run_until_parked();
    assert!(served(cx, &server).is_empty());
}
