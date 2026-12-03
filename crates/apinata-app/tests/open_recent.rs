//! Opening a recent collection: by the tab keys on the empty screen, from the palette's
//! picker, and from the app menu's submenu.

use crate::support;

use std::path::{Path, PathBuf};

use apinata_app::app_menu::{NO_RECENTS, RECENT_MENU, app_menu_disabled_reasons, app_menu_index};
use apinata_app::palette::{OpenRecent, OpenRecentCollection};
use apinata_app::persist::{Paths, save_json};
use apinata_app::session::Session;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use support::*;

// A collection called `name` in a folder of its own.
fn named(name: &str) -> tempfile::TempDir {
    let root = format!("opencollection: 1.0.0\ninfo:\n  name: {name}\n");
    write_tree(&[
        ("opencollection.yml", &root),
        ("a.yml", &request("a", "http://127.0.0.1:9/a")),
    ])
}

// The real app with nothing open and `roots` as the session's recents, in order.
fn blank_with_recents(cx: &mut TestAppContext, roots: &[&Path]) -> Started {
    let files = blank_data_dir();
    let session = Session {
        recent: roots.iter().map(|r| r.to_path_buf()).collect(),
        ..Session::default()
    };
    save_json(&Paths::in_dir(files.path()).session, &session).unwrap();
    started_blank(cx, files)
}

fn open_roots(cx: &mut TestAppContext, s: &Started) -> Vec<PathBuf> {
    s.ws.read_with(cx, |w, _| {
        (w.user_collections().iter())
            .map(|c| c.root().to_path_buf())
            .collect()
    })
}

fn dispatch(cx: &mut TestAppContext, s: &Started, action: impl gpui_kit::Action) {
    cx.update_window(s.win, |_, w, cx| w.dispatch_action(Box::new(action), cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
}

fn open_recent(cx: &mut TestAppContext, s: &Started, root: &Path) {
    dispatch(
        cx,
        s,
        OpenRecentCollection {
            root: root.to_path_buf(),
        },
    );
}

fn active_tab(cx: &mut TestAppContext, s: &Started) -> Option<apinata_app::tabs::TabId> {
    s.ws.read_with(cx, |w, _| w.tabs().active().map(|t| t.id))
}

#[gpui_kit::test]
fn on_the_empty_screen_the_second_tab_key_opens_the_second_recent(cx: &mut TestAppContext) {
    let (a, b) = (named("alpha"), named("beta"));
    let s = blank_with_recents(cx, &[a.path(), b.path()]);
    assert!(present(cx, s.win, "no-collection"));
    press_in_shell(cx, &s, &secondary("2"));
    frame(cx, s.win);
    assert_eq!(open_roots(cx, &s), [b.path().to_path_buf()]);
}

// Scratch work hides the empty screen, so the tab keys keep switching tabs.
#[gpui_kit::test]
fn with_scratch_work_the_first_tab_key_still_activates_a_tab(cx: &mut TestAppContext) {
    let a = named("alpha");
    let s = blank_with_recents(cx, &[a.path()]);
    s.ws.update(cx, |w, cx| w.new_scratch_request(cx));
    cx.run_until_parked();
    let first = active_tab(cx, &s);
    s.ws.update(cx, |w, cx| w.new_scratch_request(cx));
    cx.run_until_parked();
    frame(cx, s.win);
    assert_ne!(active_tab(cx, &s), first);
    press_in_shell(cx, &s, &secondary("1"));
    frame(cx, s.win);
    assert_eq!(active_tab(cx, &s), first);
    assert!(open_roots(cx, &s).is_empty());
}

// The labels of the picker's shown rows, in display order.
fn picker_rows(cx: &mut TestAppContext, s: &Started) -> Vec<String> {
    cx.update_window(s.win, |_, w, _| {
        let picker = w.within("recent-picker");
        (0..16usize)
            .filter_map(|i| picker.try_find(("recent-pick", i)))
            .filter_map(|e| e.label().map(str::to_owned))
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_picker_lists_only_closed_recents_and_confirming_one_opens_it(cx: &mut TestAppContext) {
    let (a, b, c) = (named("alpha"), named("beta"), named("gamma"));
    let s = blank_with_recents(cx, &[a.path(), b.path(), c.path()]);
    open_recent(cx, &s, a.path());
    assert_eq!(open_roots(cx, &s), [a.path().to_path_buf()]);
    dispatch(cx, &s, OpenRecent);
    assert_eq!(picker_rows(cx, &s), ["beta", "gamma"]);
    let path = cx
        .update_window(s.win, |_, w, _| {
            (w.within("recent-picker").find(("recent-pick-path", 1usize)))
                .label()
                .map(str::to_owned)
        })
        .unwrap();
    assert_eq!(path, Some(c.path().display().to_string()));
    cx.update_window(s.win, |_, w, cx| w.input("gam", cx))
        .unwrap();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(
        !cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    );
    assert_eq!(
        open_roots(cx, &s),
        [a.path().to_path_buf(), c.path().to_path_buf()]
    );
}

// Two recents with one name show the folder that tells them apart.
#[gpui_kit::test]
fn the_picker_tells_two_recents_with_one_name_apart(cx: &mut TestAppContext) {
    let root = "opencollection: 1.0.0\ninfo:\n  name: api\n";
    let tree = write_tree(&[
        ("one/api/opencollection.yml", root),
        ("two/api/opencollection.yml", root),
    ]);
    let (one, two) = (tree.path().join("one/api"), tree.path().join("two/api"));
    let s = blank_with_recents(cx, &[&one, &two]);
    dispatch(cx, &s, OpenRecent);
    let hints: Vec<Option<String>> = cx
        .update_window(s.win, |_, w, _| {
            let picker = w.within("recent-picker");
            (0..2usize)
                .map(|i| {
                    (picker.try_find(("recent-pick-hint", i)))
                        .and_then(|e| e.label().map(str::to_owned))
                })
                .collect()
        })
        .unwrap();
    assert_eq!(hints, [Some("one".to_owned()), Some("two".to_owned())]);
}

// Two "api" collections in folders `one` and `two`, both recents.
fn api_twins() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = "opencollection: 1.0.0\ninfo:\n  name: api\n";
    let tree = write_tree(&[
        ("one/api/opencollection.yml", root),
        ("two/api/opencollection.yml", root),
    ]);
    let (one, two) = (tree.path().join("one/api"), tree.path().join("two/api"));
    (tree, one, two)
}

// An open namesake counts too, so the closed twin keeps its folder hint.
#[gpui_kit::test]
fn the_picker_tells_a_recent_apart_from_an_open_namesake(cx: &mut TestAppContext) {
    let (_tree, one, two) = api_twins();
    let s = blank_with_recents(cx, &[&one, &two]);
    open_recent(cx, &s, &one);
    dispatch(cx, &s, OpenRecent);
    assert_eq!(picker_rows(cx, &s), ["api"]);
    let hint = cx
        .update_window(s.win, |_, w, _| {
            (w.within("recent-picker")
                .try_find(("recent-pick-hint", 0usize)))
            .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(hint.as_deref(), Some("two"));
}

#[gpui_kit::test]
fn the_submenu_tells_a_recent_apart_from_an_open_namesake(cx: &mut TestAppContext) {
    let (_tree, one, two) = api_twins();
    let s = blank_with_recents(cx, &[&one, &two]);
    open_recent(cx, &s, &one);
    open_app_menu(cx, &s);
    let ix = app_menu_index(&OpenRecent).expect("in the app menu");
    cx.update_window(s.win, |_, w, cx| w.within("popup-menu").click(ix, cx))
        .unwrap();
    frame(cx, s.win);
    let shown = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            (w.within("submenu").try_find(0usize)).and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(shown.as_deref(), Some("api (two)"));
}

// The shown path of the picker's first row.
fn picker_path(cx: &mut TestAppContext, s: &Started) -> String {
    cx.update_window(s.win, |_, w, _| {
        (w.within("recent-picker").find(("recent-pick-path", 0usize)))
            .value()
            .map(str::to_owned)
    })
    .unwrap()
    .expect("a shown path")
}

// A long path gives way in the middle, so the folders that tell collections apart stay.
#[gpui_kit::test]
fn the_picker_path_keeps_its_tail(cx: &mut TestAppContext) {
    let deep = "a-rather-long-folder-name/another-rather-long-folder/yet-another-long-folder";
    let root = "opencollection: 1.0.0\ninfo:\n  name: api\n";
    let tree = write_tree(&[(&format!("{deep}/two/api/opencollection.yml"), root)]);
    let api = tree.path().join(deep).join("two/api");
    let s = blank_with_recents(cx, &[&api]);
    dispatch(cx, &s, OpenRecent);
    let shown = picker_path(cx, &s);
    assert!(shown.contains('…'), "{shown}");
    assert!(shown.ends_with("/two/api"), "{shown}");
}

#[gpui_kit::test]
fn the_picker_path_shortens_home_to_a_tilde(cx: &mut TestAppContext) {
    let (tree, one, _two) = api_twins();
    let s = blank_with_recents(cx, &[&one]);
    s.shell
        .update(cx, |sh, _| sh.set_home(Some(tree.path().to_path_buf())));
    dispatch(cx, &s, OpenRecent);
    assert_eq!(picker_path(cx, &s), "~/one/api");
}

fn open_app_menu(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("app-menu", cx)
    })
    .unwrap();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn the_open_recent_submenu_lists_closed_recents_and_opens_one(cx: &mut TestAppContext) {
    let (a, b) = (named("alpha"), named("beta"));
    let s = blank_with_recents(cx, &[a.path(), b.path()]);
    open_recent(cx, &s, a.path());
    open_app_menu(cx, &s);
    let ix = app_menu_index(&OpenRecent).expect("in the app menu");
    assert_eq!(ix, 1, "right after Open collection");
    cx.update_window(s.win, |_, w, cx| w.within("popup-menu").click(ix, cx))
        .unwrap();
    frame(cx, s.win);
    let shown: Vec<String> = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            let sub = w.within("submenu");
            (0..8usize)
                .filter_map(|ix| sub.try_find(ix).and_then(|e| e.label().map(str::to_owned)))
                .collect()
        })
        .unwrap();
    assert_eq!(shown, ["beta"]);
    cx.update_window(s.win, |_, w, cx| w.within("submenu").click(0usize, cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(
        open_roots(cx, &s),
        [a.path().to_path_buf(), b.path().to_path_buf()]
    );
}

#[gpui_kit::test]
fn without_recents_the_open_recent_entry_is_greyed_with_a_reason(cx: &mut TestAppContext) {
    let s = blank_with_recents(cx, &[]);
    open_app_menu(cx, &s);
    let ix = app_menu_index(&OpenRecent).expect("in the app menu");
    let reason = cx
        .update_window(s.win, |_, w, _| {
            (w.within("popup-menu").within(ix).find(RECENT_MENU))
                .description()
                .map(str::to_owned)
        })
        .unwrap();
    assert_eq!(reason.as_deref(), Some(NO_RECENTS));
    let off = app_menu_disabled_reasons(false, true, true, false, true);
    assert!(off.contains(&(RECENT_MENU, NO_RECENTS)), "{off:?}");
    let on = app_menu_disabled_reasons(false, true, true, true, true);
    assert!(!on.iter().any(|(l, _)| *l == RECENT_MENU), "{on:?}");
}

#[gpui_kit::test]
fn the_first_five_recent_rows_show_their_tab_keys(cx: &mut TestAppContext) {
    let dirs: Vec<_> = (0..6).map(|i| named(&format!("c{i}"))).collect();
    let roots: Vec<&Path> = dirs.iter().map(|d| d.path()).collect();
    let s = blank_with_recents(cx, &roots);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let welcome = w.within("no-collection");
        for ix in 0..5usize {
            assert!(welcome.try_find(("recent-kbd", ix)).is_some(), "row {ix}");
        }
        assert!(welcome.try_find(("recent-kbd", 5usize)).is_none());
    })
    .unwrap();
}

// A recent whose folder is gone shows the usual alert and stays listed, since a mount may return.
#[gpui_kit::test]
fn a_missing_recent_shows_the_alert_and_stays_listed(cx: &mut TestAppContext) {
    let gone = tempfile::tempdir().unwrap().path().join("gone");
    let s = blank_with_recents(cx, &[&gone]);
    press_in_shell(cx, &s, &secondary("1"));
    frame(cx, s.win);
    assert!(
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    );
    assert!(open_roots(cx, &s).is_empty());
    let recent =
        s.ws.read_with(cx, |w, cx| w.session().read(cx).get().recent.clone());
    assert_eq!(recent, [gone]);
}
