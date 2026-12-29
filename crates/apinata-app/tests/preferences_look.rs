//! How a Preferences page is laid out: title and description, help under labels, one column of
//! controls and hairlines between rows, at any zoom.

use crate::support;

use std::sync::Arc;

use apinata_app::app::{AppState, VolatileSecrets};
use apinata_app::settings::ProxyMode;
use apinata_app::style::{PREFS_LABEL_WIDTH, PREFS_NAV_WIDTH, at_zoom};
use apinata_app::updates::Checker;
use gpui_kit::base::test_support::snapshots;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, ElementId, Pixels, Size, Task, TestAppContext, px, size};
use support::*;

const NETWORK: [&str; 4] = [
    "pref-verify-tls",
    "pref-body-cap",
    "pref-request-timeout",
    "pref-http-version",
];

fn part(
    cx: &mut TestAppContext,
    s: &Started,
    row: &'static str,
    id: &'static str,
) -> Bounds<Pixels> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| w.within(row).find(id).bounds())
        .unwrap()
}

#[gpui_kit::test]
fn a_page_has_a_title_and_one_line_about_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    for page in PREFS_PAGES {
        prefs_page(cx, &s, page);
        let heading = bounds_of(cx, s.win, format!("{page}-heading"));
        let about = bounds_of(cx, s.win, format!("{page}-about"));
        assert!(about.top() >= heading.bottom(), "{page}");
        assert!(
            about.size.height < heading.size.height * 1.5,
            "{page}: one line"
        );
    }
    replace_input(cx, s.win, None, "prefs-search", "theme");
    frame(cx, s.win);
    assert!(present(cx, s.win, "prefs-appearance-heading"));
    assert!(!present(cx, s.win, "prefs-appearance-about"), "results");
    // What the line says is not a setting, so it finds nothing by itself.
    replace_input(cx, s.win, None, "prefs-search", "how new versions");
    frame(cx, s.win);
    assert!(present(cx, s.win, "prefs-no-match"));
}

#[gpui_kit::test]
fn controls_share_a_column_beside_their_labels(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    for zoom in [1.0, 1.5] {
        resize(cx, &s, 1800., zoom);
        open_prefs(cx, &s);
        prefs_page(cx, &s, "prefs-network");
        let first = part(cx, &s, NETWORK[0], "form-control");
        for row in NETWORK {
            let label = part(cx, &s, row, "form-label");
            let control = part(cx, &s, row, "form-control");
            assert_eq!(control.left(), first.left(), "{row} at {zoom}");
            let gap = control.left() - label.left();
            assert!(gap >= at_zoom(PREFS_LABEL_WIDTH, zoom), "{row}: {gap:?}");
            assert!(
                control.top() < label.bottom(),
                "{row} sits beside its label"
            );
        }
        let list = bounds_of(cx, s.win, "prefs-nav");
        assert_eq!(list.size.width, at_zoom(PREFS_NAV_WIDTH, zoom));
        cx.update_window(s.win, |_, w, cx| w.close_dialog(cx))
            .unwrap();
        cx.run_until_parked();
    }
}

fn resize(cx: &mut TestAppContext, s: &Started, width: f32, zoom: f32) {
    set_prefs(cx, |p| p.zoom = zoom);
    gpui_kit::VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(width), px(1200.)));
    prefs_settle(cx, s);
}

/// The widest thing in each row with a wide control.
const WIDE: [(&str, &str); 12] = [
    ("pref-ui-font-family", "ui-font-family-reset"),
    ("pref-density", "density"),
    ("pref-editor-font-family", "editor-font-family-reset"),
    ("pref-editor-font", "editor-font-reset"),
    ("pref-editor-keymap", "editor-keymap"),
    ("pref-http-version", "http-version"),
    ("pref-proxy-mode", "global-proxy-mode"),
    ("pref-proxy-protocol", "global-proxy-protocol"),
    ("pref-proxy-password", "global-proxy-password-forget"),
    ("pref-ca-file", "ca-file-choose"),
    ("pref-run-scripts", "run-scripts"),
    ("key-view.toggle_sidebar", "key-view.toggle_sidebar-unbind"),
];

/// Whether every wide row stacks, after checking that no control is squeezed or cut.
fn stacked(cx: &mut TestAppContext, s: &Started, width: f32, zoom: f32) -> bool {
    resize(cx, s, width, zoom);
    let mut above = Vec::new();
    for (row, widest) in WIDE {
        prefs_show(cx, s, row);
        let label = part(cx, s, row, "form-label");
        let control = part(cx, s, row, "form-control");
        let widest = part(cx, s, row, widest);
        let at = format!("{row} at {width} px, {zoom}: {widest:?} in {control:?}");
        assert!(widest.right() <= control.right() + px(0.5), "{at}");
        assert!(control.size.width >= px(302. * zoom) - px(1.), "{at}");
        above.push(control.top() >= label.bottom() - px(1.));
    }
    assert!(
        above.iter().all(|a| *a == above[0]),
        "all rows alike at {width}"
    );
    above[0]
}

#[gpui_kit::test]
fn rows_stack_before_a_control_is_squeezed(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::Manual);
    open_prefs(cx, &s);
    for (width, want) in [
        (640., true),
        (710., false),
        (730., true),
        (800., true),
        (860., true),
        (890., false),
        (1000., false),
    ] {
        assert_eq!(stacked(cx, &s, width, 1.0), want, "at {width} px");
    }
}

#[gpui_kit::test]
fn rows_stack_before_a_control_is_squeezed_at_200_percent(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::Manual);
    open_prefs(cx, &s);
    for (width, want) in [
        (1250., true),
        (1400., false),
        (1500., true),
        (1600., true),
        (1800., false),
    ] {
        assert_eq!(stacked(cx, &s, width, 2.0), want, "at {width} px");
    }
}

#[gpui_kit::test]
fn help_sits_under_the_label_left_of_the_control(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    for (row, help) in [
        ("pref-density", "prefs-density-note"),
        ("pref-http-version", "prefs-http-version-hint"),
    ] {
        prefs_reveal(cx, &s, row);
        let label = part(cx, &s, row, "form-label");
        let help = part(cx, &s, row, help);
        let control = part(cx, &s, row, "form-control");
        assert_eq!(help.left(), label.left(), "{row}");
        assert!(help.top() >= label.bottom() - px(1.), "{row}");
        assert!(
            help.right() <= control.left(),
            "{row}: {help:?} {control:?}"
        );
    }
}

#[gpui_kit::test]
fn a_hairline_parts_the_rows_but_not_the_title(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-network");
    assert!(!present(cx, s.win, "pref-verify-tls-rule"));
    let above = bounds_of(cx, s.win, "pref-verify-tls");
    let rule = bounds_of(cx, s.win, "pref-body-cap-rule");
    let below = part(cx, &s, "pref-body-cap", "form-label");
    assert!(rule.size.height <= px(1.) && rule.size.width >= above.size.width - px(1.));
    assert!(rule.top() >= above.bottom() - px(1.) && rule.bottom() <= below.top());
    // A search that leaves one row of the page has nothing to part.
    replace_input(cx, s.win, None, "prefs-search", "largest response");
    frame(cx, s.win);
    assert!(present(cx, s.win, "pref-body-cap"));
    assert!(!present(cx, s.win, "pref-body-cap-rule"));
}

/// Resizes to the narrowest window that has `row`'s control beside its label.
fn narrowest_beside(cx: &mut TestAppContext, s: &Started, row: &'static str, zoom: f32) {
    let at = (600..700).map(|w| w as f32 * zoom).find(|width| {
        resize(cx, s, *width, zoom);
        prefs_show(cx, s, row);
        let label = part(cx, s, row, "form-label");
        part(cx, s, row, "form-control").top() < label.bottom() - px(1.)
    });
    assert!(at.is_some(), "{row} never sits beside its label");
    let room = part(cx, s, row, "form-control").size.width;
    let least = px(302. * zoom);
    assert!(
        room >= least - px(1.) && room <= least + px(2. * zoom),
        "{row}: {room:?}"
    );
}

/// The name and size of everything drawn in `row`'s control, after checking that all of it
/// ends inside the control.
fn whole(
    cx: &mut TestAppContext,
    s: &Started,
    row: &'static str,
    zoom: f32,
) -> Vec<(ElementId, Size<Pixels>)> {
    let room = part(cx, s, row, "form-control");
    let inside: Vec<_> = cx
        .update_window(s.win, |_, w, _| {
            let control = w.within(row).find("form-control").path().to_vec();
            snapshots(w)
                .iter()
                .filter(|e| e.path().len() > control.len() && e.path().starts_with(&control))
                .map(|e| (e.path().last().unwrap().clone(), e.bounds()))
                .collect()
        })
        .unwrap();
    assert!(!inside.is_empty(), "{row} draws nothing");
    for (id, at) in &inside {
        assert!(
            at.left() >= room.left() - px(0.5) && at.right() <= room.right() + px(0.5),
            "{id:?} at {zoom}: {at:?} in {room:?}"
        );
    }
    (inside.into_iter()).map(|(id, at)| (id, at.size)).collect()
}

#[gpui_kit::test]
fn the_connect_command_wraps_in_the_narrowest_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    for zoom in [1.0, 2.0] {
        resize(cx, &s, 1400. * zoom, zoom);
        prefs_show(cx, &s, "pref-mcp-command");
        let one_line = part(cx, &s, "pref-mcp-command", "mcp-command").size;
        narrowest_beside(cx, &s, "pref-mcp-command", zoom);
        whole(cx, &s, "pref-mcp-command", zoom);
        let wrapped = part(cx, &s, "pref-mcp-command", "mcp-command").size;
        assert!(
            wrapped.height >= one_line.height * 2. - px(1.),
            "{zoom}: {wrapped:?} from {one_line:?}"
        );
    }
}

#[gpui_kit::test]
fn a_marked_shortcut_keeps_every_part_whole(cx: &mut TestAppContext) {
    const ROW: &str = "key-view.find_in_response";
    let col = two_requests();
    let s = started(cx, &col);
    // The first entry cannot be read, so its command keeps the key the second one also takes.
    edit_keys(cx, |o| {
        o.insert(
            "view.find_in_response".into(),
            vec!["secondary-shift-[".into()],
        );
        o.insert(
            "view.find_next_in_response".into(),
            vec!["secondary-f".into()],
        );
    });
    open_prefs(cx, &s);
    for zoom in [1.0, 2.0] {
        resize(cx, &s, 1400. * zoom, zoom);
        prefs_show(cx, &s, ROW);
        for mark in ["conflict", "invalid", "scope", "unbind", "reset"] {
            assert!(present(cx, s.win, format!("{ROW}-{mark}")), "{mark}");
        }
        let roomy = whole(cx, &s, ROW, zoom);
        narrowest_beside(cx, &s, ROW, zoom);
        assert_eq!(whole(cx, &s, ROW, zoom), roomy, "nothing is squeezed");
    }
}

#[gpui_kit::test]
fn a_shortcut_with_many_keys_wraps(cx: &mut TestAppContext) {
    const ROW: &str = "key-view.find_in_response";
    let col = two_requests();
    let s = started(cx, &col);
    let keys = ["pageup", "pagedown", "home", "end"].map(|k| format!("secondary-alt-shift-{k}"));
    edit_keys(cx, |o| {
        o.insert("view.find_in_response".into(), keys.to_vec());
        o.insert("view.find_next_in_response".into(), keys[..1].to_vec());
    });
    open_prefs(cx, &s);
    for zoom in [1.0, 2.0] {
        narrowest_beside(cx, &s, ROW, zoom);
        whole(cx, &s, ROW, zoom);
        let many = part(cx, &s, ROW, "key-view.find_in_response-keys").size;
        let one = part(
            cx,
            &s,
            "key-view.toggle_sidebar",
            "key-view.toggle_sidebar-keys",
        )
        .size;
        assert!(many.height >= one.height * 2., "{zoom}: {many:?} {one:?}");
    }
}

#[gpui_kit::test]
fn recording_a_taken_shortcut_keeps_its_answers_whole(cx: &mut TestAppContext) {
    const ROW: &str = "key-view.find_in_response";
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    for zoom in [1.0, 2.0] {
        narrowest_beside(cx, &s, ROW, zoom);
        prefs_click(cx, &s, "key-view.find_in_response-keys");
        whole(cx, &s, ROW, zoom);
        cx.simulate_keystrokes(s.win, &key("w"));
        assert!(present(cx, s.win, format!("{ROW}-swap")));
        whole(cx, &s, ROW, zoom);
        prefs_click(cx, &s, "key-view.find_in_response-cancel");
    }
}

#[gpui_kit::test]
fn the_font_picker_and_its_reset_fit_the_narrowest_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_prefs(cx, &s);
    for zoom in [1.0, 2.0] {
        resize(cx, &s, 1400. * zoom, zoom);
        prefs_show(cx, &s, "pref-ui-font-family");
        let reset = part(cx, &s, "pref-ui-font-family", "ui-font-family-reset").size;
        narrowest_beside(cx, &s, "pref-ui-font-family", zoom);
        whole(cx, &s, "pref-ui-font-family", zoom);
        let now = part(cx, &s, "pref-ui-font-family", "ui-font-family-reset").size;
        assert_eq!(now, reset, "{zoom}");
    }
}

#[gpui_kit::test]
fn the_keychain_note_wraps_under_the_password(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update(|cx| cx.set_global(VolatileSecrets));
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::Manual);
    open_prefs(cx, &s);
    for zoom in [1.0, 2.0] {
        narrowest_beside(cx, &s, "pref-proxy-password", zoom);
        whole(cx, &s, "pref-proxy-password", zoom);
        let field = part(cx, &s, "pref-proxy-password", "global-proxy-password");
        let note = part(
            cx,
            &s,
            "pref-proxy-password",
            "global-proxy-password-volatile",
        );
        assert!(note.top() >= field.bottom(), "{zoom}: {note:?}");
        assert!(note.size.height > px(20. * zoom), "{zoom}: two lines");
    }
}

#[gpui_kit::test]
fn a_failed_update_check_shows_whole(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let failed = "the release list at https://updates.example.com/releases/latest could not be \
                  read: the connection was closed before the answer was complete";
    let checker: Checker = Arc::new(move |_| Task::ready(Err(failed.into())));
    let updates = cx.update(|cx| cx.global::<AppState>().updates.clone());
    updates.update(cx, |u, cx| u.set_checker(Some(checker), cx));
    open_prefs(cx, &s);
    for zoom in [1.0, 2.0] {
        for row in ["pref-auto-check", "pref-check-now"] {
            narrowest_beside(cx, &s, row, zoom);
            whole(cx, &s, row, zoom);
        }
        prefs_click(cx, &s, "check-updates-now");
        cx.run_until_parked();
        let rows = bounds_of(cx, s.win, "preferences-rows");
        let status = bounds_of(cx, s.win, "prefs-status");
        assert!(
            status.right() <= rows.right() + px(1.),
            "{zoom}: {status:?}"
        );
        assert!(status.size.height > px(30. * zoom), "{zoom}: it wraps");
        assert!(status.bottom() <= px(1200.), "{zoom}: {status:?}");
    }
}
