//! The names under the icon strip's icons and the two settings that hide them or the strip:
//! no name is cut, and the request list keeps its width whatever the strip does.

use crate::support;

use apinata_app::keymap::{ToggleIconStrip, ToggleStripNames};
use apinata_app::settings::Settings;
use apinata_app::style::{STRIP_NAME_TEXT, at_zoom};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Pixels, TestAppContext, VisualTestContext, px, size};
use support::*;

/// Each button's id, the id of its name and the name.
const NAMES: [(&str, &str, &str); 7] = [
    ("strip-requests", "strip-requests-name", "Requests"),
    ("strip-search", "strip-search-name", "Search"),
    (
        "strip-environments",
        "strip-environments-name",
        "Environments",
    ),
    ("strip-history", "strip-history-name", "History"),
    ("strip-cookies", "strip-cookies-name", "Cookies"),
    ("strip-preferences", "strip-preferences-name", "Preferences"),
    ("strip-theme", "strip-theme-name", "Theme"),
];

fn room(cx: &mut TestAppContext, s: &Started, w: f32, h: f32, zoom: f32) {
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(w), px(h)));
    set_prefs(cx, |p| p.zoom = zoom);
    settle_frames(cx, s);
}

// The same with the names on, which is not the default.
fn named_room(cx: &mut TestAppContext, s: &Started, w: f32, h: f32, zoom: f32) {
    set_prefs(cx, |p| p.show_strip_names = true);
    room(cx, s, w, h, zoom);
}

fn settle_frames(cx: &mut TestAppContext, s: &Started) {
    for _ in 0..3 {
        frame(cx, s.win);
    }
}

fn near(a: Pixels, b: f32) -> bool {
    (f32::from(a) - b).abs() < 1.
}

// How wide `text` is in the bundled interface font, in ems, read from the font's own tables:
// the test window gives every letter the same width.
fn inter_ems(text: &str) -> f32 {
    let font: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
    let short = |at: usize| usize::from(u16::from_be_bytes([font[at], font[at + 1]]));
    let long = |at: usize| (short(at) << 16) | short(at + 2);
    let table = |tag: &[u8]| {
        let entry = (0..short(4)).map(|ix| 12 + 16 * ix);
        long(entry.clone().find(|at| &font[*at..at + 4] == tag).unwrap() + 8)
    };
    let (head, hhea, hmtx, cmap) = (
        table(b"head"),
        table(b"hhea"),
        table(b"hmtx"),
        table(b"cmap"),
    );
    // The character map in segments, which every font has for the plain letters.
    let map = (0..short(cmap + 2))
        .map(|ix| cmap + long(cmap + 8 + 8 * ix))
        .find(|at| short(*at) == 4)
        .unwrap();
    let span = short(map + 6);
    let glyph = |c: usize| {
        let seg = (0..span / 2)
            .find(|ix| c <= short(map + 14 + 2 * ix))
            .unwrap();
        let part = |nth: usize| map + 16 + nth * span + 2 * seg;
        let (start, delta, offset) = (short(part(1)), short(part(2)), short(part(3)));
        assert!(start <= c, "the font has the letter {c}");
        match offset {
            0 => (c + delta) & 0xffff,
            _ => (short(part(3) + offset + 2 * (c - start)) + delta) & 0xffff,
        }
    };
    let last = short(hhea + 34) - 1;
    let advance = |c: char| short(hmtx + 4 * glyph(c as usize).min(last));
    text.chars().map(advance).sum::<usize>() as f32 / short(head + 18) as f32
}

#[gpui_kit::test]
fn every_button_shows_its_name_whole_at_every_zoom(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let mut cut = Vec::new();
    for (zoom, width) in [(0.5, 1280.), (1., 1280.), (2., 1600.)] {
        named_room(cx, &s, width, 1000., zoom);
        for (button, id, name) in NAMES {
            assert!(present(cx, s.win, id), "{id} at {zoom}");
            let (b, at) = (bounds_of(cx, s.win, button), bounds_of(cx, s.win, id));
            assert!(
                at.left() >= b.left() && at.right() <= b.right() && at.bottom() <= b.bottom(),
                "{name} is inside its button at {zoom}: {at:?} {b:?}"
            );
            let words = at_zoom(STRIP_NAME_TEXT, zoom) * inter_ems(name);
            println!("{name} at {zoom}: {words:?} in {:?}", at.size.width);
            if words > at.size.width {
                cut.push(format!(
                    "{name} at {zoom}: {words:?} in {:?}",
                    at.size.width
                ));
            }
        }
    }
    assert!(cut.is_empty(), "{cut:#?}");
}

#[gpui_kit::test]
fn by_default_the_buttons_are_square_icons_in_a_slim_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    let strip = bounds_of(cx, s.win, "icon-strip");
    assert!(near(strip.size.width, 40.), "{strip:?}");
    for (button, name, _) in NAMES {
        let b = bounds_of(cx, s.win, button);
        assert!(
            near(b.size.width, 32.) && near(b.size.height, 32.),
            "{button} {b:?}"
        );
        assert!(!present(cx, s.win, name), "{name}");
    }
    set_prefs(cx, |p| p.show_strip_names = true);
    settle_frames(cx, &s);
    assert!(present(cx, s.win, "strip-search-name"), "names on request");
}

fn panel(cx: &mut TestAppContext, s: &Started) -> f32 {
    bounds_of(cx, s.win, "sidebar").size.width.into()
}

fn set_both(cx: &mut TestAppContext, s: &Started, strip: bool, names: bool) {
    set_prefs(cx, |p| {
        p.show_icon_strip = strip;
        p.show_strip_names = names;
    });
    settle_frames(cx, s);
}

const COMBINATIONS: [(bool, bool); 5] = [
    (true, false),
    (false, false),
    (false, true),
    (true, true),
    (false, true),
];

#[gpui_kit::test]
fn the_request_list_keeps_its_width_through_every_choice(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    assert!((panel(cx, &s) - 200.).abs() < 1.);
    let saved = |cx: &mut TestAppContext| {
        s.ws.read_with(cx, |w, cx| w.session().read(cx).get().sidebar_width)
    };
    for width in [200., 330.] {
        if width != 200. {
            let split = s.shell.read_with(cx, |sh, _| sh.split().clone());
            cx.update_window(s.win, |_, w, cx| {
                split.update(cx, |sp, cx| sp.resize_panel(0, px(width), w, cx))
            })
            .unwrap();
            settle_frames(cx, &s);
        }
        let kept = saved(cx);
        for (strip, names) in COMBINATIONS {
            set_both(cx, &s, strip, names);
            let now = panel(cx, &s);
            assert!(
                (now - width).abs() < 1.,
                "strip {strip} names {names}: {now}"
            );
            assert_eq!(present(cx, s.win, "icon-strip"), strip);
            assert_eq!(saved(cx), kept, "nothing but a drag saves a width");
        }
        set_both(cx, &s, true, true);
    }
}

// A drag without the strip saves the same number as one with names.
#[gpui_kit::test]
fn a_drag_without_the_strip_holds_once_it_is_back(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    set_both(cx, &s, false, true);
    let split = s.shell.read_with(cx, |sh, _| sh.split().clone());
    cx.update_window(s.win, |_, w, cx| {
        split.update(cx, |sp, cx| sp.resize_panel(0, px(300.), w, cx))
    })
    .unwrap();
    settle_frames(cx, &s);
    let saved =
        s.ws.read_with(cx, |w, cx| w.session().read(cx).get().sidebar_width);
    assert!((saved.unwrap() - 340.).abs() < 1., "{saved:?}");
    set_both(cx, &s, true, true);
    assert!((panel(cx, &s) - 300.).abs() < 1.);
}

// A restart reads the width back beside whichever strip the settings ask for.
#[gpui_kit::test]
fn a_saved_width_restores_the_same_list_beside_any_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started_with(cx, &col, |paths| {
        std::fs::write(
            &paths.settings,
            r#"{"show_icon_strip": true, "show_strip_names": true}"#,
        )
        .unwrap();
    });
    s.ws.update(cx, |w, cx| {
        w.session()
            .update(cx, |p, cx| p.update(cx, |st| st.sidebar_width = Some(340.)))
    });
    room(cx, &s, 1280., 800., 1.);
    let strip = bounds_of(cx, s.win, "icon-strip");
    assert!(near(strip.size.width, 84.), "the file's choice: {strip:?}");
    assert!((panel(cx, &s) - 300.).abs() < 1.);
}

#[test]
fn an_old_settings_file_shows_the_strip_without_names() {
    let old: Settings = serde_json::from_str("{}").unwrap();
    assert!(old.show_icon_strip && !old.show_strip_names);
    let changed = Settings {
        show_icon_strip: false,
        show_strip_names: true,
        ..Settings::default()
    };
    let read: Settings = serde_json::from_str(&serde_json::to_string(&changed).unwrap()).unwrap();
    assert_eq!(read, changed);
}

#[gpui_kit::test]
fn all_seven_named_buttons_fit_the_shortest_window(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    named_room(cx, &s, 1280., 480., 1.);
    let strip = bounds_of(cx, s.win, "icon-strip");
    for (button, ..) in NAMES {
        let b = bounds_of(cx, s.win, button);
        assert!(
            b.top() >= strip.top() && b.bottom() <= strip.bottom() + px(0.5),
            "{button} {b:?} {strip:?}"
        );
    }
}

// The word on screen is part of the button's name, so a screen reader says it once and voice
// control finds it.
#[gpui_kit::test]
fn a_name_is_announced_once(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    named_room(cx, &s, 1280., 800., 1.);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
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
    for (button, name_id, name) in NAMES {
        let said: Vec<_> = nodes
            .values()
            .filter(|n| n["element_id"].to_string().contains(button))
            .collect();
        assert_eq!(said.len(), 1, "{button}: {said:#?}");
        let label = said[0]["aria"]["label"].as_str().unwrap().to_lowercase();
        assert!(label.contains(&name.to_lowercase()), "{name}: {label}");
        assert!(!json.contains(name_id), "{name_id} is no node of its own");
    }
}

// Turning the strip off takes the focused button away, and the keys go on working.
#[gpui_kit::test]
fn hiding_the_strip_strands_no_focus(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    open_tab(cx, &s.ws, &s.root, "a.yml");
    room(cx, &s, 1280., 800., 1.);
    tab_to(cx, s.win, "strip-requests");
    set_both(cx, &s, false, true);
    assert!(!present(cx, s.win, "icon-strip"));
    let drawn = cx
        .update_window(s.win, |_, w, cx| {
            w.focused(cx).is_some_and(|f| f.is_rendered(w))
        })
        .unwrap();
    assert!(drawn, "the focus is on something drawn");
}

fn chosen(cx: &mut TestAppContext) -> (bool, bool) {
    cx.update(|cx| {
        let p = cx.global::<apinata_app::app::AppState>().settings.read(cx);
        (p.get().show_icon_strip, p.get().show_strip_names)
    })
}

#[gpui_kit::test]
fn preferences_switch_both_and_lock_the_names_without_a_strip(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    open_prefs(cx, &s);
    prefs_reveal(cx, &s, "strip-names");
    platform_click(cx, s.win, "strip-names");
    assert_eq!(chosen(cx), (true, true));
    platform_click(cx, s.win, "strip-names");
    assert!(!present(cx, s.win, "prefs-strip-names-note"));
    platform_click(cx, s.win, "show-icon-strip");
    assert_eq!(chosen(cx), (false, false));
    settle_frames(cx, &s);
    let disabled = cx
        .update_window(s.win, |_, w, _| w.find("strip-names").disabled())
        .unwrap();
    assert_eq!(disabled, Some(true));
    assert!(present(cx, s.win, "prefs-strip-names-note"), "it says why");
    platform_click(cx, s.win, "strip-names");
    assert_eq!(chosen(cx), (false, false), "a locked box changes nothing");
}

fn toasts(cx: &mut TestAppContext, s: &Started) -> usize {
    use gpui_kit::component::WindowExt as _;
    cx.update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

#[gpui_kit::test]
fn the_commands_switch_the_strip_and_its_names(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    room(cx, &s, 1280., 800., 1.);
    let vcx = |cx: &mut TestAppContext| VisualTestContext::from_window(s.win, cx);
    vcx(cx).dispatch_action(ToggleStripNames);
    assert_eq!(chosen(cx), (true, true));
    vcx(cx).dispatch_action(ToggleStripNames);
    assert_eq!(chosen(cx), (true, false));
    vcx(cx).dispatch_action(ToggleIconStrip);
    assert_eq!(chosen(cx), (false, false));
    assert_eq!(toasts(cx, &s), 0);
    // Without a strip on screen the names would change unseen, so the command says so instead.
    vcx(cx).dispatch_action(ToggleStripNames);
    assert_eq!(chosen(cx), (false, false));
    assert_eq!(toasts(cx, &s), 1, "hidden by choice");
    vcx(cx).dispatch_action(ToggleIconStrip);
    assert_eq!(chosen(cx), (true, false));
    room(cx, &s, 700., 800., 1.);
    vcx(cx).dispatch_action(ToggleStripNames);
    assert_eq!(chosen(cx), (true, false), "too narrow for the strip");
}

// The way to the environments is in the strip or, without one, in the title bar; never in both.
#[gpui_kit::test]
fn exactly_one_environments_button_shows(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let where_at = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, _| {
            (
                w.try_find("strip-environments").is_some(),
                w.within("title-bar").try_find("environments").is_some(),
            )
        })
        .unwrap()
    };
    let (in_strip, in_title) = ((true, false), (false, true));
    for (width, zoom, want) in [
        (720., 1., in_strip),
        (719., 1., in_title),
        (1440., 2., in_strip),
        (1439., 2., in_title),
        (1280., 1., in_strip),
    ] {
        room(cx, &s, width, 800., zoom);
        assert_eq!(where_at(cx), want, "{width} at {zoom}");
    }
    set_prefs(cx, |p| p.show_icon_strip = false);
    next_frame(cx, s.win);
    assert_eq!(where_at(cx), in_title, "swapped in the same frame");
    cx.update_window(s.win, |_, w, cx| click_environments(w, cx))
        .unwrap();
    assert!(present(cx, s.win, "env-editor"));
    set_prefs(cx, |p| p.show_icon_strip = true);
    next_frame(cx, s.win);
    assert_eq!(where_at(cx), in_strip);
}
