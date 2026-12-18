//! Long menus take the window's height: whole when it fits, scrolling only when it cannot.

use crate::support;

use apinata_app::app_menu::app_menu_rows;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Pixels, TestAppContext, VisualTestContext, px, size,
};
use support::*;

// The kit keeps a popup this far from the window's edge.
const MARGIN: f32 = 8.;

fn resize(cx: &mut TestAppContext, win: AnyWindowHandle, height: f32) {
    VisualTestContext::from_window(win, cx).simulate_resize(size(px(1280.), px(height)));
    frame(cx, win);
}

// The last row of the open popup menu, separators counted.
fn last_row(cx: &mut TestAppContext, win: AnyWindowHandle) -> usize {
    cx.update_window(win, |_, w, _| {
        (0..64usize)
            .rev()
            .find(|ix| w.within("popup-menu").try_find(*ix).is_some())
            .expect("the menu has rows")
    })
    .unwrap()
}

fn row_visible(cx: &mut TestAppContext, win: AnyWindowHandle, ix: usize) -> bool {
    cx.update_window(win, |_, w, _| w.within("popup-menu").find(ix).visible())
        .unwrap()
}

fn menu_bounds(cx: &mut TestAppContext, win: AnyWindowHandle) -> Bounds<Pixels> {
    cx.update_window(win, |_, w, _| w.find("popup-menu").bounds())
        .unwrap()
}

fn open_app_menu(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("app-menu", cx)
    })
    .unwrap();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn a_tall_window_shows_the_whole_app_menu(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, s.win, 1500.);
    open_app_menu(cx, &s);
    let groups = app_menu_rows();
    let rows = groups.iter().map(Vec::len).sum::<usize>() + groups.len() - 1;
    assert_eq!(last_row(cx, s.win), rows - 1);
    for ix in [0, rows / 2, rows - 1] {
        assert!(row_visible(cx, s.win, ix), "row {ix} of {rows} shows");
    }
    let menu = menu_bounds(cx, s.win);
    assert!(menu.bottom() <= px(1500. - MARGIN), "{menu:?}");
}

#[gpui_kit::test]
fn a_short_window_scrolls_the_app_menu_to_its_last_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    // The regrouped menu fits 500 px whole, so only a shorter window still cuts it.
    resize(cx, s.win, 360.);
    open_app_menu(cx, &s);
    let last = last_row(cx, s.win);
    assert!(!row_visible(cx, s.win, last), "the menu is cut");
    // The menu takes the room down to the window's margin, not the kit's half-window cap.
    let menu = menu_bounds(cx, s.win);
    let floor = px(360. - MARGIN);
    assert!(
        menu.bottom() <= floor && menu.bottom() > floor - px(8.),
        "{menu:?}"
    );
    cx.simulate_keystrokes(s.win, "up");
    cx.run_until_parked();
    frame(cx, s.win);
    // The last row is Help, whose submenu shows once it is selected, so read the top menu.
    let shows = cx
        .update_window(s.win, |_, w, _| top_menu_row(w, last).map(|r| r.visible()))
        .unwrap();
    assert_eq!(shows, Some(true), "Up from the top reaches it");
}

#[gpui_kit::test]
fn a_short_window_scrolls_the_collection_menu_to_its_last_row(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    // With the new requests folded into one row, the menu fits 400 px whole.
    resize(cx, h.win, 300.);
    cx.update_window(h.win, |_, w, cx| w.right_click(row(""), cx))
        .unwrap();
    frame(cx, h.win);
    let last = last_row(cx, h.win);
    assert!(!row_visible(cx, h.win, last), "the menu is cut");
    let menu = menu_bounds(cx, h.win);
    assert!(
        menu.top() >= px(MARGIN) && menu.bottom() <= px(300. - MARGIN),
        "{menu:?}"
    );
    assert!(menu.size.height > px(200.), "{menu:?} uses the room");
    cx.simulate_keystrokes(h.win, "up");
    cx.run_until_parked();
    frame(cx, h.win);
    assert!(row_visible(cx, h.win, last), "Up from the top reaches it");
}
