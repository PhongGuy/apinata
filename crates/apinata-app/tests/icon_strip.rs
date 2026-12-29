//! The icon strip along the window's left edge: where it stands, whose width it takes, what
//! its buttons run and how the keyboard walks them.

use crate::support;

use apinata_app::command::{Command, TreeOp};
use apinata_app::icon_strip::theme_icon;
use apinata_app::request_editor::TabAreaRoom;
use apinata_app::settings::ThemeChoice;
use apinata_app::style::{SideRoom, side_room};
use apinata_app::theme::next_theme;
use apinata_core::ItemPath;
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Pixels, TestAppContext, VisualTestContext, px, size};
use support::*;

const STRIP: &[&str] = &[
    "strip-search",
    "strip-history",
    "strip-cookies",
    "strip-preferences",
    "strip-theme",
];

fn room(cx: &mut TestAppContext, s: &Started, w: f32, h: f32, zoom: f32) {
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(w), px(h)));
    set_prefs(cx, |p| p.zoom = zoom);
    for _ in 0..3 {
        frame(cx, s.win);
    }
}

fn near(a: Pixels, b: f32) -> bool {
    (f32::from(a) - b).abs() < 1.
}

fn tab_room(cx: &mut TestAppContext) -> Pixels {
    cx.update(|cx| cx.global::<TabAreaRoom>().0)
}

fn label(cx: &mut TestAppContext, s: &Started, id: &'static str) -> String {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.find(id).label().unwrap_or_default().to_owned()
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    platform_click(cx, s.win, id);
    frame(cx, s.win);
}

#[test]
fn the_side_region_is_divided_between_the_strip_and_the_panel() {
    let at = |preferred: f32, shown: bool, cap: f32| {
        side_room(px(preferred), px(40.), shown, px(186.), px(cap))
    };
    let want = |panel: f32, from: f32, to: f32| SideRoom {
        panel: px(panel),
        range: px(from)..px(to),
    };
    // The default, a width over the cap, and one under the minimum.
    assert_eq!(at(240., true, 512.), want(200., 186., 472.));
    assert_eq!(at(700., true, 400.), want(360., 186., 360.));
    assert_eq!(at(100., true, 512.), want(186., 186., 472.));
    // Without the strip the panel is the same, and the whole cap is its own.
    assert_eq!(at(240., false, 280.), want(200., 186., 280.));
    // A cap under the minimum wins, as in a very narrow window.
    assert_eq!(at(240., false, 128.), want(128., 128., 128.));
}

#[gpui_kit::test]
fn the_strip_stands_left_of_the_sidebar_between_the_bars(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    let strip = bounds_of(cx, s.win, "icon-strip");
    let panel = bounds_of(cx, s.win, "sidebar");
    let tabs = bounds_of(cx, s.win, "tab-area");
    let title = bounds_of(cx, s.win, "title-bar");
    let status = bounds_of(cx, s.win, "status-bar");
    assert!(
        near(strip.left(), 0.) && near(strip.size.width, 40.),
        "{strip:?}"
    );
    assert!(
        near(panel.left(), 40.) && near(panel.size.width, 200.),
        "{panel:?}"
    );
    assert!((f32::from(tabs.left()) - 240.).abs() < 4., "{tabs:?}");
    assert!(
        strip.top() >= title.bottom() - px(0.5),
        "{strip:?} {title:?}"
    );
    assert!(
        strip.bottom() <= status.top() + px(0.5),
        "{strip:?} {status:?}"
    );
    assert!(near(tab_room(cx), 1040.), "the tabs keep today's width");
}

#[gpui_kit::test]
fn the_strip_stays_when_the_sidebar_is_hidden(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    press_in_shell(cx, &s, &key("b"));
    frame(cx, s.win);
    assert!(!s.shell.read_with(cx, |sh, _| sh.sidebar_visible()));
    assert!(present(cx, s.win, "icon-strip"));
    assert!(near(tab_room(cx), 1240.));
    let tabs = bounds_of(cx, s.win, "tab-area");
    assert!((f32::from(tabs.left()) - 40.).abs() < 4., "{tabs:?}");
}

#[gpui_kit::test]
fn a_window_under_720_ui_px_has_no_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    for (width, zoom, shows) in [
        (720., 1., true),
        (719., 1., false),
        (1440., 2., true),
        (1439., 2., false),
    ] {
        room(cx, &s, width, 800., zoom);
        assert_eq!(present(cx, s.win, "icon-strip"), shows, "{width} at {zoom}");
    }
    room(cx, &s, 700., 800., 1.);
    assert!(near(tab_room(cx), 700.), "no strip and no sidebar");
    press_in_shell(cx, &s, &key("b"));
    frame(cx, s.win);
    frame(cx, s.win);
    let panel = bounds_of(cx, s.win, "sidebar");
    assert!(
        near(panel.left(), 0.) && near(panel.size.width, 200.),
        "{panel:?}"
    );
}

#[gpui_kit::test]
fn the_strip_follows_the_zoom(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1500., 800., 2.);
    let strip = bounds_of(cx, s.win, "icon-strip");
    let panel = bounds_of(cx, s.win, "sidebar");
    assert!(near(strip.size.width, 80.), "{strip:?}");
    assert!(near(panel.size.width, 400.), "{panel:?}");
}

// Strip and panel add up to the width a drag chose, through a narrow window and back.
#[gpui_kit::test]
fn a_dragged_width_survives_the_strip_going_and_coming(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1000., 800., 1.);
    drag(cx, &s, 300.);
    assert!((saved(cx, &s) - 340.).abs() < 1., "{}", saved(cx, &s));
    room(cx, &s, 700., 800., 1.);
    room(cx, &s, 1000., 800., 1.);
    let panel = bounds_of(cx, s.win, "sidebar");
    assert!(near(panel.size.width, 300.), "{panel:?}");
    assert!((saved(cx, &s) - 340.).abs() < 1., "{}", saved(cx, &s));
}

fn drag(cx: &mut TestAppContext, s: &Started, width: f32) {
    let split = s.shell.read_with(cx, |sh, _| sh.split().clone());
    cx.update_window(s.win, |_, w, cx| {
        split.update(cx, |sp, cx| sp.resize_panel(0, px(width), w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    frame(cx, s.win);
}

fn saved(cx: &mut TestAppContext, s: &Started) -> f32 {
    s.ws.read_with(cx, |w, cx| w.session().read(cx).get().sidebar_width)
        .expect("a saved width")
}

// The width saved in a narrow window counts the strip that is not there, so neither the drag
// itself nor the widening after it moves the panel's edge.
#[gpui_kit::test]
fn a_drag_in_a_narrow_window_keeps_its_width_when_widened(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 700., 800., 1.);
    press_in_shell(cx, &s, &key("b"));
    frame(cx, s.win);
    frame(cx, s.win);
    drag(cx, &s, 250.);
    let panel = bounds_of(cx, s.win, "sidebar");
    assert!(near(panel.size.width, 250.), "the drag holds: {panel:?}");
    assert!((saved(cx, &s) - 290.).abs() < 1., "{}", saved(cx, &s));
    room(cx, &s, 1000., 800., 1.);
    assert!(present(cx, s.win, "icon-strip"));
    let panel = bounds_of(cx, s.win, "sidebar");
    assert!(near(panel.size.width, 250.), "{panel:?}");
    assert!((saved(cx, &s) - 290.).abs() < 1., "{}", saved(cx, &s));
}

// A width saved at an older minimum shows raised to today's and is kept.
#[gpui_kit::test]
fn a_saved_width_under_the_minimum_is_raised_for_both(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    for (zoom, old, panel, region) in [(1., 186., 186., 226.), (2., 344., 344., 424.)] {
        s.ws.update(cx, |w, cx| {
            w.session()
                .update(cx, |p, cx| p.update(cx, |st| st.sidebar_width = Some(old)))
        });
        room(cx, &s, 1500., 800., zoom);
        let b = bounds_of(cx, s.win, "sidebar");
        assert!(near(b.size.width, panel), "{zoom}: {b:?}");
        assert!(
            near(tab_room(cx), 1500. - region),
            "{zoom}: {:?}",
            tab_room(cx)
        );
        assert_eq!(saved(cx, &s), old, "{zoom}");
    }
}

#[gpui_kit::test]
fn the_console_starts_right_of_the_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    press_in_shell(cx, &s, "ctrl-`");
    frame(cx, s.win);
    let dock = bounds_of(cx, s.win, "console-dock");
    let strip = bounds_of(cx, s.win, "icon-strip");
    assert!(near(dock.left(), 40.), "{dock:?}");
    assert!(
        strip.bottom() >= dock.bottom() - px(1.),
        "{strip:?} {dock:?}"
    );
}

#[gpui_kit::test]
fn the_buttons_are_square_and_inside_the_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    let strip = bounds_of(cx, s.win, "icon-strip");
    let mut above = strip.top();
    for id in STRIP.iter().copied() {
        let b = bounds_of(cx, s.win, id);
        assert!(
            near(b.size.width, 32.) && near(b.size.height, 32.),
            "{id} {b:?}"
        );
        assert!(
            b.left() >= strip.left() && b.right() <= strip.right(),
            "{id} {b:?}"
        );
        assert!(b.top() >= above, "{id} is out of order: {b:?}");
        above = b.bottom();
    }
}

#[gpui_kit::test]
fn cookies_and_preferences_open_from_the_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    assert_eq!(label(cx, &s, "strip-cookies"), "Cookies…");
    assert_eq!(label(cx, &s, "strip-preferences"), "Preferences…");
    for (id, opens) in [
        ("strip-cookies", "cookie-jar"),
        ("strip-preferences", "preferences"),
    ] {
        click(cx, &s, id);
        assert!(present(cx, s.win, opens), "{id} opens {opens}");
        cx.update_window(s.win, |_, w, cx| w.close_dialog(cx))
            .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        frame(cx, s.win);
        assert!(!present(cx, s.win, opens), "{opens} closed");
    }
}

#[gpui_kit::test]
fn search_opens_from_the_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    assert_eq!(label(cx, &s, "strip-search"), "Search collection…");
    click(cx, &s, "strip-search");
    assert!(present(cx, s.win, "collection-search"));
}

#[gpui_kit::test]
fn history_opens_from_the_strip_and_not_from_the_filter_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    assert!(
        present(cx, s.win, "sidebar-expand-all"),
        "the filter row is drawn"
    );
    assert!(!present(cx, s.win, "sidebar-history"));
    assert!(
        present(cx, s.win, "sidebar-filter-kbd"),
        "the key hint has room again"
    );
    assert_eq!(label(cx, &s, "strip-history"), "History…");
    click(cx, &s, "strip-history");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "history-palette")
    });
}

// Only a dirty view is drawn after the open, so a strip that missed it would stay locked.
#[gpui_kit::test]
fn search_and_history_are_locked_until_a_collection_opens(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    room(cx, &s, 1280., 800., 1.);
    let locked = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, _| {
            STRIP
                .iter()
                .copied()
                .filter(|id| w.find(*id).disabled() == Some(true))
                .collect::<Vec<_>>()
        })
        .unwrap()
    };
    assert_eq!(locked(cx), ["strip-search", "strip-history"]);
    assert_eq!(label(cx, &s, "strip-search"), "Search collection…");
    assert_eq!(label(cx, &s, "strip-history"), "History…");
    let b = bounds_of(cx, s.win, "strip-search");
    assert!(
        near(b.size.width, 32.),
        "a locked button stays square: {b:?}"
    );
    let col = two_requests();
    let root = col.path().to_path_buf();
    s.ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    next_frame(cx, s.win);
    assert_eq!(locked(cx), Vec::<&str>::new());
    s.ws.update(cx, |w, cx| w.close(&root, cx));
    cx.run_until_parked();
    next_frame(cx, s.win);
    assert_eq!(locked(cx), ["strip-search", "strip-history"]);
}

// The scratch pad listed for a draft without a tab: there is no collection to search, but its
// history opens, as it did from the filter row.
#[gpui_kit::test]
fn history_opens_with_only_the_scratch_pad_listed(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    room(cx, &s, 1280., 800., 1.);
    let scratch = s.ws.update(cx, |w, cx| w.open_scratch(cx)).unwrap();
    cx.run_until_parked();
    // Sent directly, not through `new_draft`, so no tab opens for the draft.
    let draft = Command::Tree(TreeOp::CreateDraftFromPresets {
        parent: ItemPath::root(),
    });
    s.ws.update(cx, |w, cx| w.send(&scratch, draft, cx));
    cx.run_until_parked();
    next_frame(cx, s.win);
    let (tabs, root, listed) = s.ws.read_with(cx, |w, cx| {
        (
            w.tabs().entries().len(),
            w.current_root(),
            w.listed_collections(cx).len(),
        )
    });
    assert_eq!(
        (tabs, root, listed),
        (0, None, 1),
        "only the scratch is listed"
    );
    let disabled = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(s.win, |_, w, _| w.find(id).disabled())
            .unwrap()
    };
    assert_eq!(disabled(cx, "strip-search"), Some(true));
    assert_ne!(disabled(cx, "strip-history"), Some(true));
    click(cx, &s, "strip-history");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "history-palette")
    });
}

#[test]
fn the_theme_goes_round_and_its_first_step_shows() {
    use ThemeChoice::{Dark, Light, System};
    let round = |dark: bool| {
        let mut at = System;
        [(); 3].map(|()| {
            at = next_theme(at, dark);
            at
        })
    };
    assert_eq!(round(false), [Dark, Light, System]);
    assert_eq!(round(true), [Light, Dark, System]);
}

#[test]
fn the_theme_icon_follows_the_choice() {
    assert_eq!(theme_icon(ThemeChoice::System), IconName::SunMoon);
    assert_eq!(theme_icon(ThemeChoice::Light), IconName::Sun);
    assert_eq!(theme_icon(ThemeChoice::Dark), IconName::Moon);
}

// The test window's system is light.
#[gpui_kit::test]
fn the_theme_button_cycles_and_says_which_is_on(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    let dark = |cx: &mut TestAppContext| {
        cx.update(|cx| gpui_kit::component::Theme::global(cx).mode.is_dark())
    };
    assert_eq!(label(cx, &s, "strip-theme"), "Theme: System");
    assert!(!dark(cx));
    for (name, is_dark) in [
        ("Theme: Dark", true),
        ("Theme: Light", false),
        ("Theme: System", false),
    ] {
        click(cx, &s, "strip-theme");
        assert_eq!(label(cx, &s, "strip-theme"), name);
        assert_eq!(dark(cx), is_dark, "{name}");
    }
}

// Going from System to Light under a light system changes no colour, so only the strip's own
// notice can redraw its name.
#[gpui_kit::test]
fn a_choice_made_in_preferences_shows_in_the_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    set_prefs(cx, |p| p.theme = ThemeChoice::Light);
    next_frame(cx, s.win);
    let name = cx
        .update_window(s.win, |_, w, _| {
            w.find("strip-theme").label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(name.as_deref(), Some("Theme: Light"));
}

// A settings write redraws the strip only when the theme choice moved.
#[gpui_kit::test]
fn an_unrelated_setting_never_redraws_the_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    let strip = s.shell.read_with(cx, |sh, _| sh.icon_strip().clone());
    let renders = |cx: &mut TestAppContext| strip.read_with(cx, |v, _| v.renders());
    next_frame(cx, s.win);
    let before = renders(cx);
    set_prefs(cx, |p| p.line_numbers = !p.line_numbers);
    next_frame(cx, s.win);
    assert_eq!(renders(cx), before);
    set_prefs(cx, |p| p.theme = ThemeChoice::Dark);
    next_frame(cx, s.win);
    assert!(renders(cx) > before, "the theme choice does");
}
