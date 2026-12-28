//! The status bar's version, and its way back to an update that was put off.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::palette::OpenCommandPalette;
use apinata_app::updates::{CheckResult, Checker, Offer, Updates};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Task, TestAppContext, VisualTestContext, px, size};
use std::sync::Arc;
use support::*;

const ID: &str = "app-version";

fn about_name() -> String {
    format!("Version {}, about Apinata", env!("CARGO_PKG_VERSION"))
}

fn updates(cx: &mut TestAppContext) -> Entity<Updates> {
    cx.update(|cx| cx.global::<AppState>().updates.clone())
}

fn resize(cx: &mut TestAppContext, s: &Started, width: f32) {
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(width), px(800.)));
    for _ in 0..3 {
        frame(cx, s.win);
    }
}

// The app at 1000 px. The collection directory is returned so it outlives the window.
fn wide(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    resize(cx, &s, 1000.);
    (col, s)
}

// Offers 9.0.0, so the update notice shows.
fn offer(cx: &mut TestAppContext, s: &Started) {
    let checker: Checker = Arc::new(|_| {
        Task::ready(Ok(CheckResult::Available(Offer {
            version: "9.0.0".into(),
            notes: None,
            release_notes: None,
            notes_error: None,
            download_page: "https://example.com/download".into(),
        })))
    });
    updates(cx).update(cx, |u, cx| {
        u.set_checker(Some(checker), cx);
        u.check_now(cx);
    });
    frame(cx, s.win);
    assert!(present(cx, s.win, "update-notice"));
}

fn click(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, s.win);
}

// The button's name in the last drawn frame.
fn name(cx: &mut TestAppContext, s: &Started) -> Option<String> {
    cx.update_window(s.win, |_, w, _| {
        w.within("status-bar")
            .try_find(ID)
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_version_follows_the_sidebar_toggle_and_opens_about(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    assert_eq!(name(cx, &s), Some(about_name()));
    assert!(!present(cx, s.win, "app-version-dot"));
    let toggle = bounds_of(cx, s.win, "toggle-sidebar");
    let version = bounds_of(cx, s.win, ID);
    let gap = f32::from(version.left() - toggle.right());
    assert!((0. ..20.).contains(&gap), "{version:?} after {toggle:?}");
    click(cx, &s, ID);
    assert!(present(cx, s.win, "about-dialog"));
}

#[gpui_kit::test]
fn later_turns_the_version_into_the_way_back(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    offer(cx, &s);
    assert_eq!(name(cx, &s), Some(about_name()), "the notice is on screen");
    click(cx, &s, "update-later");
    assert!(!present(cx, s.win, "update-notice"));
    assert_eq!(name(cx, &s).as_deref(), Some("Update to 9.0.0"));
    let accent = cx.update(|cx| cx.theme().primary);
    let (fills, _) = mark_paint(cx, s.win, "app-version-dot");
    assert_eq!(fills, [accent]);
    click(cx, &s, ID);
    assert!(present(cx, s.win, "update-notice"));
    assert!(!present(cx, s.win, "about-dialog"));
    assert_eq!(name(cx, &s), Some(about_name()));
}

// Only a dirty window is drawn here, so a bar that did not count the update among what it
// shows would keep its old text.
#[gpui_kit::test]
fn the_bar_redraws_by_itself_when_an_update_is_put_off(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    offer(cx, &s);
    updates(cx).update(cx, |u, cx| u.later(cx));
    cx.run_until_parked();
    next_frame(cx, s.win);
    assert_eq!(name(cx, &s).as_deref(), Some("Update to 9.0.0"));
    updates(cx).update(cx, |u, cx| u.show_again(cx));
    cx.run_until_parked();
    next_frame(cx, s.win);
    assert_eq!(name(cx, &s), Some(about_name()));
}

#[gpui_kit::test]
fn a_skipped_update_and_a_build_without_updates_show_the_version(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    offer(cx, &s);
    click(cx, &s, "update-skip");
    assert_eq!(name(cx, &s), Some(about_name()));
    updates(cx).update(cx, |u, cx| u.set_checker(None, cx));
    frame(cx, s.win);
    assert_eq!(name(cx, &s), Some(about_name()));
}

#[gpui_kit::test]
fn the_button_works_from_the_keyboard_in_both_states(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    offer(cx, &s);
    click(cx, &s, "update-later");
    tab_to(cx, s.win, ID);
    press_key(cx, s.win, "enter");
    assert!(present(cx, s.win, "update-notice"));
    assert!(holds_focus(cx, s.win, ID), "focus stays on the button");
    press_key(cx, s.win, "enter");
    assert!(present(cx, s.win, "about-dialog"));
}

#[gpui_kit::test]
fn a_narrow_window_hides_both_states(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    resize(cx, &s, 700.);
    assert!(!present(cx, s.win, ID));
    resize(cx, &s, 1000.);
    assert!(present(cx, s.win, ID));
    offer(cx, &s);
    click(cx, &s, "update-later");
    resize(cx, &s, 700.);
    assert!(!present(cx, s.win, ID));
    resize(cx, &s, 1000.);
    assert_eq!(name(cx, &s).as_deref(), Some("Update to 9.0.0"));
}

// Narrows the window with focus on the button. With the sidebar already hidden, nothing but the
// button leaves the window.
fn narrow_with_focus_on_the_button(cx: &mut TestAppContext, s: &Started) {
    click(cx, s, "toggle-sidebar");
    tab_to(cx, s.win, ID);
    resize(cx, s, 700.);
    assert!(!present(cx, s.win, ID));
    let (drawn, reachable) = cx
        .update_window(s.win, |_, w, cx| {
            let drawn = w.focused(cx).is_some_and(|f| f.is_rendered(w));
            (drawn, w.is_action_available(&OpenCommandPalette, cx))
        })
        .unwrap();
    assert!(drawn, "focus is on something drawn");
    assert!(reachable, "the shell's keys still work");
}

#[gpui_kit::test]
fn focus_on_the_button_moves_on_when_the_window_narrows(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    narrow_with_focus_on_the_button(cx, &s);
}

// No tab's view is there to catch the lost focus here, so the shell has to.
#[gpui_kit::test]
fn focus_on_the_button_moves_on_with_no_tab_open(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    narrow_with_focus_on_the_button(cx, &s);
}
