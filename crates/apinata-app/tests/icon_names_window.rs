//! The icon buttons around the request, in the title bar, the sidebar and the environments tab,
//! show their names to the keyboard.

use crate::icon_names::{key_to, popup, step, stood};
use crate::icon_names_bars::ready;
use crate::support;

use gpui_kit::{AppContext as _, ElementId, TestAppContext, VisualTestContext, px, size};
use support::*;

#[gpui_kit::test]
fn the_app_menu_shows_its_name_until_it_opens(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    key_to(cx, s.win, "app-menu");
    let (tip, button) = (
        popup(cx, s.win, "app-menu").expect("the app menu's name"),
        stood(cx, s.win, "app-menu"),
    );
    assert!(tip.top() >= button.bottom(), "{tip:?} {button:?}");
    step(cx, s.win, "enter");
    next_frame(cx, s.win);
    assert!(present(cx, s.win, "popup-menu"));
    assert_eq!(popup(cx, s.win, "app-menu"), None, "its menu is open");
}

// New has its word on it in a wide sidebar and only an icon in a narrow one; the focus stays.
#[gpui_kit::test]
fn new_shows_its_name_only_while_the_word_is_gone(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    cx.update_window(h.win, |_, w, _| w.activate_window())
        .unwrap();
    let wide = |cx: &mut TestAppContext, width: f32| {
        VisualTestContext::from_window(h.win, cx).simulate_resize(size(px(width), px(700.)));
        for _ in 0..3 {
            frame(cx, h.win);
        }
    };
    wide(cx, 400.);
    key_to(cx, h.win, "sidebar-new");
    for (width, shows) in [(400., false), (150., true), (400., false)] {
        wide(cx, width);
        assert!(ring_on(cx, h.win, "sidebar-new"), "at {width}");
        assert_eq!(
            popup(cx, h.win, "sidebar-new").is_some(),
            shows,
            "at {width}"
        );
    }
}

#[gpui_kit::test]
fn the_environment_menu_shows_its_name(cx: &mut TestAppContext) {
    let dev = "name: dev\nvariables:\n  - name: host\n    value: x\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", dev)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = env_editor(cx, &ws, &root);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, win);
    key_to(cx, win, "env-more");
    assert!(popup(cx, win, "env-more").is_some());
}

// A swatch is a drawn dot, so its colour's name is nowhere on screen.
#[gpui_kit::test]
fn every_colour_swatch_shows_its_name(cx: &mut TestAppContext) {
    let dev = "name: dev\nvariables:\n  - name: host\n    value: x\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", dev)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _editor) = env_editor(cx, &ws, &root);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    VisualTestContext::from_window(win, cx).simulate_resize(size(px(1280.), px(800.)));
    frame(cx, win);
    let ids: [ElementId; 2] = ["env-swatch-none".into(), ("env-swatch", 0usize).into()];
    for id in ids {
        let before = stood(cx, win, id.clone()).size;
        key_to(cx, win, id.clone());
        // Tab onto a swatch may scroll it into view, which takes one more frame.
        frame(cx, win);
        assert!(popup(cx, win, id.clone()).is_some(), "{id:?}");
        assert_eq!(stood(cx, win, id.clone()).size, before, "{id:?}");
    }
}
