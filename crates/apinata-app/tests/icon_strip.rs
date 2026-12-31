//! The icon strip along the window's left edge: where it stands, whose width it takes, what
//! its buttons run and how the keyboard walks them.

use crate::escape_from_sidebar::http_running;
use crate::support;

use apinata_app::command::{Command, TreeOp};
use apinata_app::icon_strip::{HISTORY_LOCKED_TIP, SEARCH_LOCKED_TIP, theme_icon};
use apinata_app::request_editor::TabAreaRoom;
use apinata_app::settings::ThemeChoice;
use apinata_app::style::{SideRoom, side_room};
use apinata_app::theme::next_theme;
use apinata_core::{ItemPath, Outcome};
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point,
    px, rems, size,
};
use support::*;

const STRIP: &[&str] = &[
    "strip-requests",
    "strip-search",
    "strip-environments",
    "strip-history",
    "strip-cookies",
    "strip-preferences",
    "strip-theme",
];

// The buttons with nothing to act on until a collection opens.
const LOCKED: [&str; 3] = ["strip-search", "strip-environments", "strip-history"];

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
    // A 40 px allowance in every preferred width, and the strip as wide as it is drawn.
    let at = |preferred: f32, strip: f32, cap: f32| {
        side_room(px(preferred), px(40.), px(strip), px(186.), px(cap))
    };
    let want = |panel: f32, from: f32, to: f32| SideRoom {
        panel: px(panel),
        range: px(from)..px(to),
    };
    // The default width with names, without names and without a strip: the panel is the same.
    assert_eq!(at(240., 84., 512.), want(200., 186., 428.));
    assert_eq!(at(240., 40., 512.), want(200., 186., 472.));
    assert_eq!(at(240., 0., 280.), want(200., 186., 280.));
    // A width over the cap, which the drawn strip counts toward, and one under the minimum.
    assert_eq!(at(700., 84., 400.), want(316., 186., 316.));
    assert_eq!(at(700., 40., 400.), want(360., 186., 360.));
    assert_eq!(at(100., 84., 512.), want(186., 186., 428.));
    // A cap under the minimum wins, as in a very narrow window.
    assert_eq!(at(240., 0., 128.), want(128., 128., 128.));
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
    assert!(near(tab_room(cx), 1040.), "the tabs take the rest");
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

// The saved width counts a fixed 40 px beside the panel, through a narrow window and back.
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

// The width saved in a narrow window counts the same 40 px for a strip that is not there, so
// neither the drag itself nor the widening after it moves the panel's edge.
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
fn the_buttons_are_one_size_and_inside_the_strip(cx: &mut TestAppContext) {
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
    assert_eq!(locked(cx), LOCKED);
    assert_eq!(label(cx, &s, "strip-search"), "Search collection…");
    assert_eq!(label(cx, &s, "strip-history"), "History…");
    let b = bounds_of(cx, s.win, "strip-search");
    assert!(
        near(b.size.width, 32.) && near(b.size.height, 32.),
        "a locked button keeps its size: {b:?}"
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
    assert_eq!(locked(cx), LOCKED);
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

// A settings write redraws the strip only when it changes something drawn there.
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

fn press(cx: &mut TestAppContext, s: &Started, k: &str) {
    platform_press(cx, s.win, k);
    // A scroll to the focused button takes a frame to see it and one to apply.
    for _ in 0..3 {
        frame(cx, s.win);
    }
}

fn at(cx: &mut TestAppContext, s: &Started) -> Option<&'static str> {
    STRIP.iter().copied().find(|id| holds_focus(cx, s.win, *id))
}

// An active window with a.yml open: focus listeners run only in an active one.
fn ready(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    open_tab(cx, &s.ws, &s.root, "a.yml");
    room(cx, &s, 1280., 800., 1.);
    (col, s)
}

#[gpui_kit::test]
fn the_arrows_walk_the_strip_and_wrap(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    tab_to(cx, s.win, "strip-requests");
    for want in [
        "strip-search",
        "strip-environments",
        "strip-history",
        "strip-cookies",
        "strip-preferences",
        "strip-theme",
        "strip-requests",
    ] {
        press(cx, &s, "down");
        assert_eq!(at(cx, &s), Some(want));
    }
    for (k, want) in [
        ("up", "strip-theme"),
        ("home", "strip-requests"),
        ("end", "strip-theme"),
        ("ctrl-up", "strip-theme"),
        ("escape", "strip-theme"),
    ] {
        press(cx, &s, k);
        assert_eq!(at(cx, &s), Some(want), "{k}");
    }
}

#[gpui_kit::test]
fn the_strip_is_one_tab_stop_before_the_sidebar(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let on_new = |cx: &mut TestAppContext| holds_focus(cx, s.win, "sidebar-new");
    tab_to(cx, s.win, "strip-requests");
    press(cx, &s, "tab");
    assert!(on_new(cx), "Tab leaves the strip for the sidebar");
    press(cx, &s, "shift-tab");
    assert_eq!(at(cx, &s), Some("strip-requests"));
    press(cx, &s, "shift-tab");
    assert_eq!(at(cx, &s), None, "the title bar comes before the strip");
    // The strip remembers the button the arrows reached.
    press(cx, &s, "tab");
    press(cx, &s, "end");
    press(cx, &s, "tab");
    assert!(on_new(cx));
    press(cx, &s, "shift-tab");
    assert_eq!(at(cx, &s), Some("strip-theme"));
}

#[gpui_kit::test]
fn the_arrows_skip_locked_buttons(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    room(cx, &s, 1280., 800., 1.);
    tab_to(cx, s.win, "strip-requests");
    press(cx, &s, "down");
    assert_eq!(
        at(cx, &s),
        Some("strip-cookies"),
        "down passes the locked three"
    );
    press(cx, &s, "up");
    assert_eq!(at(cx, &s), Some("strip-requests"), "and so does up");
    press(cx, &s, "up");
    assert_eq!(at(cx, &s), Some("strip-theme"), "up wraps");
}

#[gpui_kit::test]
fn a_click_leaves_the_focus_in_the_editor(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    click(cx, &s, "url");
    assert!(holds_focus(cx, s.win, "url"));
    click(cx, &s, "strip-theme");
    assert_eq!(
        label(cx, &s, "strip-theme"),
        "Theme: Dark",
        "the click landed"
    );
    assert!(holds_focus(cx, s.win, "url"));
    cx.update(|cx| cx.set_reduce_motion(true));
    click(cx, &s, "strip-preferences");
    assert!(present(cx, s.win, "preferences"));
    close_with_escape(cx, &s);
    assert!(
        holds_focus(cx, s.win, "url"),
        "closing gives the focus back"
    );
}

#[gpui_kit::test]
fn a_dialog_opened_by_enter_returns_to_its_button(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    cx.update(|cx| cx.set_reduce_motion(true));
    tab_to(cx, s.win, "strip-requests");
    for _ in 0..5 {
        press(cx, &s, "down");
    }
    assert_eq!(at(cx, &s), Some("strip-preferences"));
    press(cx, &s, "enter");
    assert!(present(cx, s.win, "preferences"));
    close_with_escape(cx, &s);
    assert_eq!(at(cx, &s), Some("strip-preferences"));
}

fn close_with_escape(cx: &mut TestAppContext, s: &Started) {
    press(cx, s, "escape");
    for _ in 0..4 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        frame(cx, s.win);
    }
    let open = cx
        .update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap();
    assert!(!open, "Escape closes the dialog");
}

fn press_point(cx: &mut TestAppContext, s: &Started, at: Point<Pixels>) {
    VisualTestContext::from_window(s.win, cx).simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn a_click_beside_the_buttons_leaves_the_focus_in_the_editor(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    click(cx, &s, "url");
    assert!(holds_focus(cx, s.win, "url"));
    let gap = bounds_of(cx, s.win, "strip-gap").center();
    press_point(cx, &s, gap);
    assert!(holds_focus(cx, s.win, "url"), "the gap");
    let strip = bounds_of(cx, s.win, "icon-strip");
    press_point(cx, &s, strip.origin + point(px(2.), px(2.)));
    assert!(holds_focus(cx, s.win, "url"), "the background");
}

#[gpui_kit::test]
fn a_click_on_a_locked_button_moves_no_focus(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    room(cx, &s, 1280., 800., 1.);
    tab_to(cx, s.win, "app-menu");
    click(cx, &s, "strip-search");
    assert!(holds_focus(cx, s.win, "app-menu"));
    assert!(!present(cx, s.win, "collection-search"));
}

// Presses each mouse button at `at` and reads the focus before the app settles, since focus
// that lands on the window itself is handed back a moment later.
fn press_keeps_focus(cx: &mut TestAppContext, s: &Started, at: Point<Pixels>) -> bool {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};
    [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
        .into_iter()
        .all(|button| {
            let kept = cx
                .update_window(s.win, |_, w, cx| {
                    let before = w.focused(cx);
                    assert!(before.is_some(), "something holds the focus");
                    let down = MouseDownEvent {
                        button,
                        position: at,
                        click_count: 1,
                        ..Default::default()
                    };
                    let up = MouseUpEvent {
                        button,
                        position: at,
                        click_count: 1,
                        ..Default::default()
                    };
                    w.dispatch_event(down.to_platform_input(), cx);
                    let kept = w.focused(cx) == before;
                    w.dispatch_event(up.to_platform_input(), cx);
                    kept
                })
                .unwrap();
            cx.run_until_parked();
            frame(cx, s.win);
            kept
        })
}

#[gpui_kit::test]
fn a_press_beside_the_buttons_never_takes_the_focus(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    click(cx, &s, "url");
    let gap = bounds_of(cx, s.win, "strip-gap").center();
    assert!(press_keeps_focus(cx, &s, gap), "the gap");
    let corner = bounds_of(cx, s.win, "icon-strip").origin + point(px(2.), px(2.));
    assert!(press_keeps_focus(cx, &s, corner), "the background");
}

#[gpui_kit::test]
fn a_press_on_a_locked_button_never_takes_the_focus(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    room(cx, &s, 1280., 800., 1.);
    tab_to(cx, s.win, "app-menu");
    let locked = bounds_of(cx, s.win, "strip-search").center();
    assert!(press_keeps_focus(cx, &s, locked));
}

// Whether the focus is on something the last frame drew.
fn drawn(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| {
        w.focused(cx).is_some_and(|f| f.is_rendered(w))
    })
    .unwrap()
}

// Hiding the sidebar hands the focus on to the open tab, from the strip as from elsewhere.
#[gpui_kit::test]
fn hiding_the_sidebar_from_the_strip_keeps_the_keyboard(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let shows = |cx: &mut TestAppContext| s.shell.read_with(cx, |sh, _| sh.sidebar_visible());
    tab_to(cx, s.win, "strip-requests");
    press(cx, &s, "down");
    press(cx, &s, &key("b"));
    assert!(!shows(cx));
    assert!(drawn(cx, &s));
    assert_eq!(at(cx, &s), None, "the open tab has the focus");
    press(cx, &s, &key("b"));
    assert!(shows(cx), "the same key shows it again");
    assert!(drawn(cx, &s));
}

// The strip's button goes with the narrow window, or is locked as the last collection closes.
#[gpui_kit::test]
fn the_keyboard_is_never_stranded_by_the_strip(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    tab_to(cx, s.win, "strip-requests");
    room(cx, &s, 700., 800., 1.);
    assert!(!present(cx, s.win, "icon-strip"));
    assert!(drawn(cx, &s), "narrowed");
    room(cx, &s, 1280., 800., 1.);
    tab_to(cx, s.win, "strip-requests");
    press(cx, &s, "down");
    s.ws.update(cx, |w, cx| w.close(&s.root, cx));
    for _ in 0..3 {
        frame(cx, s.win);
    }
    assert!(drawn(cx, &s), "closed");
    tab_to(cx, s.win, "strip-cookies");
}

// Between the bars of a 480 px high window at 200% there is less room than the buttons need.
#[gpui_kit::test]
fn a_short_window_scrolls_the_focused_button_into_view(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    room(cx, &s, 1440., 480., 2.);
    let strip = bounds_of(cx, s.win, "icon-strip");
    let inside = |cx: &mut TestAppContext, id: &'static str| {
        let b = bounds_of(cx, s.win, id);
        b.top() >= strip.top() - px(0.5) && b.bottom() <= strip.bottom() + px(0.5)
    };
    assert!(!inside(cx, "strip-theme"), "the case needs an overflow");
    tab_to(cx, s.win, "strip-requests");
    press(cx, &s, "end");
    assert!(inside(cx, "strip-theme"), "End shows the last button");
    press(cx, &s, "home");
    assert!(inside(cx, "strip-requests"), "Home shows the first button");
}

// Whether the focused button's ring is painted with none of it cut off.
fn ring_whole(cx: &mut TestAppContext, s: &Started, id: &'static str) -> bool {
    use gpui_kit::component::ActiveTheme as _;
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let (ring, scale) = (cx.theme().ring, w.scale_factor());
        let b = w.find(id).bounds();
        whole_quads(w).into_iter().any(|q| {
            let (at, shown) = (q.bounds, q.content_mask.bounds);
            q.border_color == ring
                && q.border_widths.left.0 > 0.
                && (at.origin.y.0 - b.top().as_f32() * scale).abs() < 1.
                && (at.size.height.0 - b.size.height.as_f32() * scale).abs() < 1.
                && at.intersect(&shown) == at
        })
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_ring_is_whole_on_every_button_in_a_short_window(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    cx.update(|cx| apinata_app::focus_mode::set(apinata_app::focus_mode::Modality::Keyboard, cx));
    room(cx, &s, 1440., 480., 2.);
    tab_to(cx, s.win, "strip-requests");
    for k in ["down", "up"] {
        for _ in STRIP {
            press(cx, &s, k);
            let id = at(cx, &s).expect("an arrow stays in the strip");
            assert!(ring_whole(cx, &s, id), "{id} after {k}");
        }
    }
}

// The remembered button is locked while focus is elsewhere: the next one that works is the stop
// until it opens again.
#[gpui_kit::test]
fn a_remembered_button_that_gets_locked_is_no_tab_stop(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let stops = |cx: &mut TestAppContext| {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..60 {
            seen.extend(at(cx, &s));
            cx.update_window(s.win, |_, w, cx| w.focus_next(cx))
                .unwrap();
            cx.run_until_parked();
        }
        seen.into_iter().collect::<Vec<_>>()
    };
    tab_to(cx, s.win, "strip-requests");
    for _ in 0..3 {
        press(cx, &s, "down");
    }
    assert_eq!(at(cx, &s), Some("strip-history"));
    press(cx, &s, "tab");
    s.ws.update(cx, |w, cx| w.close(&s.root, cx));
    cx.run_until_parked();
    assert_eq!(stops(cx), ["strip-cookies"]);
    s.ws.update(cx, |w, cx| w.open(s.root.clone(), cx));
    cx.run_until_parked();
    assert_eq!(stops(cx), ["strip-history"]);
}

// The boxes painted in the raised fill, a tooltip's among them.
fn raised(cx: &mut TestAppContext, s: &Started) -> Vec<Bounds<Pixels>> {
    cx.update_window(s.win, |_, w, cx| w.render_frame(cx))
        .unwrap();
    raised_now(cx, s)
}

// The same boxes in the last drawn frame, whatever has changed since.
fn raised_now(cx: &mut TestAppContext, s: &Started) -> Vec<Bounds<Pixels>> {
    use gpui_kit::component::ActiveTheme as _;
    cx.update_window(s.win, |_, w, cx| {
        let fill: gpui_kit::Background = cx.theme().popover.into();
        let scale = w.scale_factor();
        whole_quads(w)
            .into_iter()
            .filter(|q| q.background == fill)
            .map(|q| {
                let (at, of) = (q.bounds.origin, q.bounds.size);
                Bounds::new(
                    point(px(at.x.0 / scale), px(at.y.0 / scale)),
                    size(px(of.width.0 / scale), px(of.height.0 / scale)),
                )
            })
            .collect()
    })
    .unwrap()
}

// The box of the tooltip `id` shows under a resting pointer. The kit's tooltip has no id to
// find it by, so it is the raised box that was not there before.
fn tip_of(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Bounds<Pixels> {
    let rest = |cx: &mut TestAppContext, id: &'static str| {
        let to = bounds_of(cx, s.win, id).center();
        VisualTestContext::from_window(s.win, cx).simulate_mouse_move(
            to,
            None,
            Modifiers::default(),
        );
        for _ in 0..3 {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            frame(cx, s.win);
        }
    };
    rest(cx, "strip-gap");
    let before = raised(cx, s);
    rest(cx, id);
    let mut new = raised(cx, s);
    new.retain(|b| !before.contains(b));
    new.into_iter()
        .max_by(|a, b| f32::from(a.size.width).total_cmp(&f32::from(b.size.width)))
        .unwrap_or_else(|| panic!("{id} shows no tooltip"))
}

#[gpui_kit::test]
fn a_tooltip_opens_right_of_its_button(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    for id in STRIP.iter().copied() {
        let tip = tip_of(cx, &s, id);
        let button = bounds_of(cx, s.win, id);
        assert!(tip.left() >= button.right(), "{id}: {tip:?} {button:?}");
        let middle = button.center().y;
        assert!(
            tip.top() <= middle && middle <= tip.bottom(),
            "{id}: {tip:?} {button:?}"
        );
    }
}

// A kit tooltip's words cannot be read back, but the two reasons differ in width, and the
// tooltip is as wide as its words and its own padding.
#[gpui_kit::test]
fn a_locked_button_says_why_in_its_tooltip(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme as _;
    let s = started_blank(cx, blank_data_dir());
    room(cx, &s, 1280., 800., 1.);
    let mut wide = Vec::new();
    for (id, reason) in [
        ("strip-search", SEARCH_LOCKED_TIP),
        ("strip-history", HISTORY_LOCKED_TIP),
    ] {
        let tip = tip_of(cx, &s, id).size.width;
        let want = cx
            .update_window(s.win, |_, w, cx| {
                let rem = w.rem_size();
                let mut run = w.text_style().to_run(reason.len());
                run.font.family = cx.theme().font_family.clone();
                let size = rems(0.875).to_pixels(rem);
                let words = w
                    .text_system()
                    .shape_line(reason.into(), size, &[run], None)
                    .width;
                // Half a rem of padding and a 1 px border on either side.
                words + rems(1.).to_pixels(rem) + px(2.)
            })
            .unwrap();
        assert!((tip - want).abs() < px(2.), "{id}: {tip:?}, not {want:?}");
        wide.push(want);
    }
    assert!((wide[0] - wide[1]).abs() > px(8.), "told apart: {wide:?}");
}

#[gpui_kit::test]
fn requests_and_environments_are_in_the_strip(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    assert_eq!(label(cx, &s, "strip-requests"), "Requests");
    assert_eq!(label(cx, &s, "strip-environments"), "Manage environments");
    let about = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, _| {
            w.find("strip-requests").description().map(str::to_owned)
        })
        .unwrap()
    };
    assert_eq!(about(cx).as_deref(), Some("Toggle requests"));
    click(cx, &s, "strip-environments");
    assert!(
        present(cx, s.win, "env-editor"),
        "the environments tab opened"
    );
}

fn lit(cx: &mut TestAppContext, s: &Started) -> Vec<&'static str> {
    next_frame(cx, s.win);
    [
        ("strip-requests", "strip-requests-edge"),
        ("strip-environments", "strip-environments-edge"),
    ]
    .into_iter()
    .filter(|(_, edge)| {
        cx.update_window(s.win, |_, w, _| w.try_find(*edge).is_some())
            .unwrap()
    })
    .map(|(id, _)| id)
    .collect()
}

#[gpui_kit::test]
fn requests_is_lit_while_the_sidebar_shows(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let on = ["strip-requests"];
    let off: [&str; 0] = [];
    assert_eq!(lit(cx, &s), on);
    platform_click(cx, s.win, "strip-requests");
    assert_eq!(lit(cx, &s), off, "a click hides the sidebar");
    platform_click(cx, s.win, "strip-requests");
    assert_eq!(lit(cx, &s), on, "and brings it back");
    press_in_shell(cx, &s, &key("b"));
    assert_eq!(lit(cx, &s), off, "the key");
    cx.update_window(s.win, |_, w, cx| {
        s.shell
            .update(cx, |sh, cx| sh.reveal_collection(&s.root, w, cx))
    })
    .unwrap();
    assert_eq!(lit(cx, &s), on, "revealing the collection");
    room(cx, &s, 700., 800., 1.);
    assert!(!present(cx, s.win, "icon-strip"));
    room(cx, &s, 1280., 800., 1.);
    assert_eq!(lit(cx, &s), on, "a narrow window and back");
    press_in_shell(cx, &s, &key("b"));
    room(cx, &s, 700., 800., 1.);
    room(cx, &s, 1280., 800., 1.);
    assert_eq!(lit(cx, &s), off, "hidden by hand stays hidden");
}

#[gpui_kit::test]
fn environments_is_lit_while_its_tab_is_active(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let on = ["strip-requests", "strip-environments"];
    assert_eq!(lit(cx, &s), on[..1]);
    platform_click(cx, s.win, "strip-environments");
    assert_eq!(lit(cx, &s), on);
    let tabs = |cx: &mut TestAppContext| s.ws.read_with(cx, |w, _| w.tabs().entries().len());
    let before = tabs(cx);
    platform_click(cx, s.win, "strip-environments");
    assert_eq!(lit(cx, &s), on, "another click changes nothing");
    assert_eq!(tabs(cx), before, "and never closes the tab");
    open_tab(cx, &s.ws, &s.root, "b.yml");
    assert_eq!(lit(cx, &s), on[..1], "another tab is active");
}

#[gpui_kit::test]
fn a_screen_reader_hears_which_views_are_on(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    let toggled = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        let json = cx
            .update_window(s.win, |_, w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
                w.debug_a11y_tree_json()
            })
            .unwrap()
            .expect("a tree was sent");
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let nodes = tree["nodes"].as_object().unwrap();
        ["Requests", "Manage environments", "Cookies…"].map(|name| {
            nodes
                .values()
                .find(|n| {
                    n["aria"]["label"] == name && n["element_id"].to_string().contains("strip-")
                })
                .unwrap_or_else(|| panic!("no {name}"))["aria"]["toggled"]
                .as_str()
                .map(str::to_owned)
        })
    };
    let some = |s: &str| Some(s.to_owned());
    assert_eq!(toggled(cx), [some("True"), some("False"), None]);
    platform_click(cx, s.win, "strip-requests");
    platform_click(cx, s.win, "strip-environments");
    assert_eq!(toggled(cx), [some("False"), some("True"), None]);
}

// The button that hides the sidebar is still there, so the focus on it stays.
#[gpui_kit::test]
fn enter_on_requests_hides_and_shows_with_the_focus_unmoved(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let shows = |cx: &mut TestAppContext| s.shell.read_with(cx, |sh, _| sh.sidebar_visible());
    tab_to(cx, s.win, "strip-requests");
    for want in [false, true, false] {
        press(cx, &s, "enter");
        assert_eq!(shows(cx), want);
        assert_eq!(at(cx, &s), Some("strip-requests"), "sidebar {want}");
    }
}

// Each button's popup for the keyboard, by the id of its words.
const TIPS: [(&str, &str); 7] = [
    ("strip-requests", "strip-requests-focus-tip"),
    ("strip-search", "strip-search-focus-tip"),
    ("strip-environments", "strip-environments-focus-tip"),
    ("strip-history", "strip-history-focus-tip"),
    ("strip-cookies", "strip-cookies-focus-tip"),
    ("strip-preferences", "strip-preferences-focus-tip"),
    ("strip-theme", "strip-theme-focus-tip"),
];

// The buttons whose keyboard popup the last drawn frame shows. Nothing here draws a frame of
// its own, so a popup the app asked no redraw for is missing.
fn tips(cx: &mut TestAppContext, s: &Started) -> Vec<&'static str> {
    cx.update_window(s.win, |_, w, _| {
        TIPS.into_iter()
            .filter(|(_, tip)| w.try_find(*tip).is_some())
            .map(|(id, _)| id)
            .collect()
    })
    .unwrap()
}

// Where `id` stood in the last drawn frame.
fn stood(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Bounds<Pixels> {
    cx.update_window(s.win, |_, w, _| w.find(id).bounds())
        .unwrap()
}

// The focused strip button in the last drawn frame.
fn ringed(cx: &mut TestAppContext, s: &Started) -> Option<&'static str> {
    STRIP.iter().copied().find(|id| ring_on(cx, s.win, *id))
}

// A key as the platform sends it, then the one frame that follows if the app asked for it.
fn step(cx: &mut TestAppContext, s: &Started, k: &str) {
    platform_press(cx, s.win, k);
    next_frame(cx, s.win);
}

// Tabs into the strip from the title bar with real presses, as a keyboard user arrives.
fn key_into_strip(cx: &mut TestAppContext, s: &Started) -> &'static str {
    tab_to(cx, s.win, "app-menu");
    for _ in 0..40 {
        step(cx, s, "tab");
        if let Some(id) = ringed(cx, s) {
            return id;
        }
    }
    panic!("Tab never reached the strip");
}

// Lets `ms` pass a little at a time, drawing only the frames the app asks for.
fn pass(cx: &mut TestAppContext, s: &Started, ms: u64) {
    for _ in 0..ms.div_ceil(100) {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        next_frame(cx, s.win);
    }
}

fn point_at(cx: &mut TestAppContext, s: &Started, to: Point<Pixels>) {
    VisualTestContext::from_window(s.win, cx).simulate_mouse_move(to, None, Modifiers::default());
    next_frame(cx, s.win);
}

// The raised box around the words of `id`'s keyboard popup.
fn card_of(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Bounds<Pixels> {
    let tip = TIPS.into_iter().find(|(b, _)| *b == id).unwrap().1;
    let words = stood(cx, s, tip);
    raised_now(cx, s)
        .into_iter()
        .filter(|b| b.contains(&words.origin) && b.contains(&words.center()))
        .min_by(|a, b| f32::from(a.size.width).total_cmp(&f32::from(b.size.width)))
        .unwrap_or_else(|| panic!("no card around {words:?}"))
}

#[gpui_kit::test]
fn the_focused_icon_shows_its_name_without_a_forced_redraw(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    assert_eq!(tips(cx, &s), Vec::<&str>::new());
    assert_eq!(key_into_strip(cx, &s), "strip-requests");
    assert_eq!(tips(cx, &s), ["strip-requests"], "Tab shows the first");
    for want in &STRIP[1..] {
        step(cx, &s, "down");
        assert_eq!(tips(cx, &s), [*want], "Down swaps it for the next");
    }
    step(cx, &s, "tab");
    assert_eq!(ringed(cx, &s), None);
    assert_eq!(tips(cx, &s), Vec::<&str>::new(), "Tab out takes it away");
}

// At 200% the last buttons are below the fold, so the popup has to follow a scroll.
#[gpui_kit::test]
fn the_keyboard_popup_stands_beside_its_icon_in_a_short_window(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    room(cx, &s, 1440., 480., 2.);
    key_into_strip(cx, &s);
    for (k, id) in [("end", "strip-theme"), ("home", "strip-requests")] {
        step(cx, &s, k);
        // The strip scrolls to the button in the frame after the one that saw the focus.
        next_frame(cx, s.win);
        assert_eq!(tips(cx, &s), [id]);
        let (button, card) = (stood(cx, &s, id), card_of(cx, &s, id));
        let strip = stood(cx, &s, "icon-strip");
        assert!(
            button.top() >= strip.top() - px(0.5) && button.bottom() <= strip.bottom() + px(0.5),
            "{id} is in view: {button:?} {strip:?}"
        );
        assert!(card.left() >= button.right(), "{id}: {card:?} {button:?}");
        assert!(
            (card.center().y - button.center().y).abs() < px(2.),
            "{id}: {card:?} {button:?}"
        );
        assert!(
            card.top() >= px(0.) && card.bottom() <= px(480.) && card.right() <= px(1440.),
            "{id}: {card:?}"
        );
    }
}

#[gpui_kit::test]
fn the_keyboard_popup_shows_the_shortcut(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    // What the card has beside its words: half a rem of padding and a 1 px border on either
    // side, and the key when the entry has one.
    let beside = |cx: &mut TestAppContext, id: &'static str| {
        let tip = TIPS.into_iter().find(|(b, _)| *b == id).unwrap().1;
        card_of(cx, &s, id).size.width - stood(cx, &s, tip).size.width
    };
    assert_eq!(key_into_strip(cx, &s), "strip-requests");
    let with_key = beside(cx, "strip-requests");
    step(cx, &s, "end");
    let without = beside(cx, "strip-theme");
    let padding = cx
        .update_window(s.win, |_, w, _| rems(1.).to_pixels(w.rem_size()))
        .unwrap();
    assert!(
        near(without, f32::from(padding) + 2.),
        "Theme has no key: {without:?}, padding {padding:?}"
    );
    assert!(with_key > without + px(16.), "{with_key:?} {without:?}");
}

#[gpui_kit::test]
fn escape_hides_the_popup_before_it_cancels_a_request(cx: &mut TestAppContext) {
    let (_server, _col, s, ed) = http_running(cx);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    room(cx, &s, 1280., 800., 1.);
    let sending =
        |cx: &mut TestAppContext| ed.read_with(cx, |e, cx| e.send_model().read(cx).is_sending());
    let id = key_into_strip(cx, &s);
    assert_eq!(tips(cx, &s), [id]);
    step(cx, &s, "escape");
    assert_eq!(tips(cx, &s), Vec::<&str>::new(), "Escape hides it");
    assert_eq!(ringed(cx, &s), Some(id), "the focus stays");
    assert!(sending(cx), "the request runs on");
    step(cx, &s, "down");
    step(cx, &s, "up");
    assert_eq!(tips(cx, &s), [id], "coming back shows it again");
    step(cx, &s, "escape");
    assert_eq!(tips(cx, &s), Vec::<&str>::new());
    assert!(sending(cx));
    step(cx, &s, "escape");
    assert_eq!(ringed(cx, &s), Some(id));
    let model = ed.read_with(cx, |e, _| e.send_model().clone());
    assert_eq!(finished(cx, &model).outcome, Outcome::Cancelled);
}

// Held on, the Escape that hid the popup never goes on to cancel the request.
#[gpui_kit::test]
fn an_escape_held_on_the_strip_cancels_nothing(cx: &mut TestAppContext) {
    let (_server, _col, s, ed) = http_running(cx);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    room(cx, &s, 1280., 800., 1.);
    key_into_strip(cx, &s);
    for held in [false, true, false, true] {
        crate::notices_dialog::key_down(cx, s.win, "escape", held);
    }
    assert_eq!(tips(cx, &s), Vec::<&str>::new());
    assert!(ed.read_with(cx, |e, cx| e.send_model().read(cx).is_sending()));
}

#[gpui_kit::test]
fn a_click_hides_the_popup(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    for on in ["url", "strip-theme"] {
        let id = key_into_strip(cx, &s);
        assert_eq!(tips(cx, &s), [id], "before the click on {on}");
        platform_click(cx, s.win, on);
        next_frame(cx, s.win);
        assert_eq!(tips(cx, &s), Vec::<&str>::new(), "after a click on {on}");
    }
}

// The wheel moves the icon away from under its popup in a low window.
#[gpui_kit::test]
fn a_scroll_over_the_strip_hides_the_popup(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, ScrollDelta, ScrollEvent};
    let (_col, s) = ready(cx);
    room(cx, &s, 1440., 480., 2.);
    let id = key_into_strip(cx, &s);
    next_frame(cx, s.win);
    assert_eq!(tips(cx, &s), [id]);
    let wheel = ScrollEvent {
        position: stood(cx, &s, "icon-strip").center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
        ..Default::default()
    };
    cx.update_window(s.win, |_, w, cx| {
        w.dispatch_event(wheel.to_platform_input(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    next_frame(cx, s.win);
    assert_eq!(tips(cx, &s), Vec::<&str>::new());
}

// The strip's wheel moves nothing outside it, so a name shown elsewhere stays.
#[gpui_kit::test]
fn a_scroll_over_the_strip_leaves_a_name_outside_it(cx: &mut TestAppContext) {
    use crate::icon_names::{key_to, popup};
    use gpui_kit::{InputEvent as _, ScrollDelta, ScrollEvent};
    let (_col, s) = ready(cx);
    room(cx, &s, 1440., 480., 2.);
    key_to(cx, s.win, "toggle-console");
    assert!(popup(cx, s.win, "toggle-console").is_some());
    let before = stood(cx, &s, "strip-requests");
    let wheel = ScrollEvent {
        position: stood(cx, &s, "icon-strip").center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
        ..Default::default()
    };
    cx.update_window(s.win, |_, w, cx| {
        w.dispatch_event(wheel.to_platform_input(), cx)
    })
    .unwrap();
    cx.run_until_parked();
    next_frame(cx, s.win);
    assert!(
        stood(cx, &s, "strip-requests").top() < before.top(),
        "the strip scrolled"
    );
    assert!(popup(cx, s.win, "toggle-console").is_some());
}

#[gpui_kit::test]
fn focus_given_back_after_a_mouse_close_shows_no_popup(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    cx.update(|cx| cx.set_reduce_motion(true));
    key_into_strip(cx, &s);
    step(cx, &s, "end");
    step(cx, &s, "up");
    let open = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    };
    assert_eq!(tips(cx, &s), ["strip-preferences"]);
    for (by_mouse, after) in [(true, &[][..]), (false, &["strip-preferences"][..])] {
        step(cx, &s, "enter");
        pass(cx, &s, 400);
        assert!(open(cx), "Enter opens Preferences");
        assert_eq!(tips(cx, &s), Vec::<&str>::new(), "the dialog hides it");
        match by_mouse {
            true => platform_click(cx, s.win, "close"),
            false => platform_press(cx, s.win, "escape"),
        }
        pass(cx, &s, 800);
        assert!(!open(cx), "closed, by mouse: {by_mouse}");
        assert_eq!(ringed(cx, &s), Some("strip-preferences"), "{by_mouse}");
        assert_eq!(tips(cx, &s), after, "closed by mouse: {by_mouse}");
    }
}

#[gpui_kit::test]
fn the_mouse_and_the_keyboard_never_leave_two_popups(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let before = raised_now(cx, &s);
    let new = |cx: &mut TestAppContext| {
        let mut now = raised_now(cx, &s);
        now.retain(|b| !before.contains(b));
        now.len()
    };
    key_into_strip(cx, &s);
    assert_eq!((tips(cx, &s), new(cx)), (vec!["strip-requests"], 1));
    let history = stood(cx, &s, "strip-history").center();
    point_at(cx, &s, history);
    assert_eq!(tips(cx, &s), Vec::<&str>::new(), "the pointer takes over");
    pass(cx, &s, 1000);
    assert_eq!((tips(cx, &s).len(), new(cx)), (0, 1), "the pointer's own");
    step(cx, &s, "down");
    assert_eq!(tips(cx, &s), ["strip-search"], "the keyboard takes over");
    pass(cx, &s, 1000);
    assert_eq!((tips(cx, &s), new(cx)), (vec!["strip-search"], 1));
}

#[gpui_kit::test]
fn names_in_the_strip_mean_no_popup(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let id = key_into_strip(cx, &s);
    assert_eq!(tips(cx, &s), [id]);
    set_prefs(cx, |p| p.show_strip_names = true);
    next_frame(cx, s.win);
    assert_eq!(tips(cx, &s), Vec::<&str>::new());
    step(cx, &s, "down");
    assert_eq!(ringed(cx, &s), Some("strip-search"));
    assert_eq!(tips(cx, &s), Vec::<&str>::new());
    set_prefs(cx, |p| p.show_strip_names = false);
    next_frame(cx, s.win);
    assert_eq!(tips(cx, &s), ["strip-search"]);
}

#[gpui_kit::test]
fn an_inactive_window_shows_no_popup(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let id = key_into_strip(cx, &s);
    assert_eq!(tips(cx, &s), [id]);
    let away_and_back = |cx: &mut TestAppContext| {
        VisualTestContext::from_window(s.win, cx).deactivate_window();
        next_frame(cx, s.win);
        let away = tips(cx, &s);
        cx.update_window(s.win, |_, w, _| w.activate_window())
            .unwrap();
        cx.run_until_parked();
        next_frame(cx, s.win);
        (away.len(), tips(cx, &s))
    };
    assert_eq!(away_and_back(cx), (0, vec![id]));
    step(cx, &s, "escape");
    assert_eq!(away_and_back(cx), (0, vec![]), "dismissed stays dismissed");
}

#[gpui_kit::test]
fn the_popup_changes_nothing_a_screen_reader_hears(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    key_into_strip(cx, &s);
    step(cx, &s, "down");
    // The Search button as announced, and how many nodes carry its name.
    let heard = |cx: &mut TestAppContext| {
        let json = cx
            .update_window(s.win, |_, w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
                w.debug_a11y_tree_json()
            })
            .unwrap()
            .expect("a tree was sent");
        let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
        let named: Vec<_> = (tree["nodes"].as_object().unwrap().values())
            .filter(|n| n["aria"]["label"] == "Search collection…")
            .map(|n| n["aria"].clone())
            .collect();
        let about = cx
            .update_window(s.win, |_, w, _| {
                let button = w.find("strip-search");
                (
                    button.label().map(str::to_owned),
                    button.description().map(str::to_owned),
                )
            })
            .unwrap();
        (named, about)
    };
    assert_eq!(tips(cx, &s), ["strip-search"]);
    let with = heard(cx);
    assert_eq!(tips(cx, &s), ["strip-search"]);
    assert_eq!(with.0.len(), 1, "only the button has the name: {with:?}");
    step(cx, &s, "escape");
    assert_eq!(tips(cx, &s), Vec::<&str>::new());
    assert_eq!(heard(cx), with);
}
