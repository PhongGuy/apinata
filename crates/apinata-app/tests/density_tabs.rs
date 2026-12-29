//! The Density setting in the tab strips and the dock's header.

use crate::support;

use apinata_app::settings::Density;
use apinata_app::style::{
    FOCUS_RING_ROOM, REQUEST_PANE_NEEDED, at_zoom, dock_header, request_pane_needed,
    tab_strip_height,
};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Pixels, TestAppContext, VisualTestContext, px, size};
use support::*;

const DENSITIES: [Density; 3] = [Density::Compact, Density::Default, Density::Comfortable];
const ZOOMS: [f32; 4] = [0.5, 1.0, 1.5, 2.0];

fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(0.5)
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.top() >= outer.top() - px(0.5) && inner.bottom() <= outer.bottom() + px(0.5)
}

fn look(cx: &mut TestAppContext, density: Density, zoom: f32) {
    set_prefs(cx, |s| {
        s.density = density;
        s.zoom = zoom;
    });
}

#[test]
fn each_density_has_its_strip_height() {
    let at = |zoom| DENSITIES.map(|d| f32::from(tab_strip_height(d, zoom)));
    assert_eq!(at(1.0), [30., 35.75, 40.]);
    assert_eq!(at(2.0), [54., 58.5, 58.5], "the caps");
    for zoom in ZOOMS {
        let [compact, default, comfortable] = at(zoom);
        assert!(compact < default && default <= comfortable, "{zoom}");
    }
}

#[test]
fn a_taller_strip_adds_to_the_height_the_request_wants() {
    let base = at_zoom(REQUEST_PANE_NEEDED, 1.0);
    assert_eq!(request_pane_needed(Density::Compact, 1.0), base);
    assert_eq!(request_pane_needed(Density::Default, 1.0), base);
    assert_eq!(
        request_pane_needed(Density::Comfortable, 1.0),
        base + px(4.25)
    );
}

#[gpui_kit::test]
fn labels_and_close_buttons_fit_their_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    for density in DENSITIES {
        for zoom in ZOOMS {
            look(cx, density, zoom);
            let at = format!("{density:?} at {zoom}");
            let want = tab_strip_height(density, zoom);
            let sections = bounds_of(cx, s.win, "section-strip");
            assert!(near(sections.size.height, want), "{at}: {sections:?}");
            for ix in 0..3usize {
                let label = bounds_of(cx, s.win, ("section", ix));
                assert!(inside(label, sections), "{at}: {label:?} in {sections:?}");
            }
            // `("tab", 0)` is only the name inside the tab, so the strip is measured.
            let tabs = bounds_of(cx, s.win, "tab-strip");
            assert!(near(tabs.size.height, want), "{at}: {tabs:?}");
            let name = bounds_of(cx, s.win, ("tab", 0usize));
            assert!(inside(name, tabs), "{at}: {name:?} in {tabs:?}");
            let close = bounds_of(cx, s.win, ("tab-close", 0usize));
            assert!(inside(close, tabs), "{at}: {close:?} in {tabs:?}");
            assert!(near(close.size.width, close.size.height), "{at}: {close:?}");
        }
    }
}

// The ring of the "All tabs" button is drawn outside its box, so the strip must hold both.
#[gpui_kit::test]
fn the_all_tabs_button_keeps_its_ring_in_the_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    for density in DENSITIES {
        for zoom in ZOOMS {
            look(cx, density, zoom);
            let overflows = [700., 600., 500., 400., 300.]
                .into_iter()
                .any(|width: f32| {
                    VisualTestContext::from_window(s.win, cx)
                        .simulate_resize(size(px(width * zoom), px(900.)));
                    frame(cx, s.win);
                    frame(cx, s.win);
                    present(cx, s.win, "section-overflow")
                });
            assert!(overflows, "{density:?} at {zoom}: the strip overflows");
            let strip = bounds_of(cx, s.win, "section-strip");
            let button = bounds_of(cx, s.win, "section-overflow");
            assert!(
                button.top() - FOCUS_RING_ROOM >= strip.top() - px(0.5)
                    && button.bottom() + FOCUS_RING_ROOM <= strip.bottom() + px(0.5),
                "{density:?} at {zoom}: {button:?} rings past {strip:?}"
            );
        }
    }
}

// Only a dirty window is drawn here, so a strip drawn from its last frame would keep its height.
#[gpui_kit::test]
fn a_change_redraws_the_strips_at_once(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    for density in [Density::Compact, Density::Comfortable, Density::Default] {
        set_prefs(cx, |p| p.density = density);
        next_frame(cx, s.win);
        next_frame(cx, s.win);
        let (tabs, sections) = cx
            .update_window(s.win, |_, w, _| {
                (
                    w.find("tab-strip").bounds().size.height,
                    w.find("section-strip").bounds().size.height,
                )
            })
            .unwrap();
        let want = tab_strip_height(density, 1.0);
        assert!(near(tabs, want), "{density:?}: request tabs {tabs:?}");
        assert!(near(sections, want), "{density:?}: sections {sections:?}");
    }
}

// In a 500 px window the open dock is at its least height, where a taller header leaves the
// least room for the filter row.
#[gpui_kit::test]
fn the_dock_header_follows_and_leaves_room_for_the_filter(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1000.), px(500.)));
    press_in_shell(cx, &s, "ctrl-`");
    frame(cx, s.win);
    for density in DENSITIES {
        set_prefs(cx, |p| p.density = density);
        frame(cx, s.win);
        let header = bounds_of(cx, s.win, "dock-header");
        assert!(
            near(header.size.height, dock_header(density, 1.0)),
            "{density:?}: {header:?}"
        );
        let dock = bounds_of(cx, s.win, "console-dock");
        let search = bounds_of(cx, s.win, "dock-console-search");
        assert!(inside(search, dock), "{density:?}: {search:?} in {dock:?}");
    }
}
