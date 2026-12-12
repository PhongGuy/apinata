//! Opening a recent collection: by the tab keys on the empty screen, from the palette's
//! picker, and from the app menu's submenu; removing one, clearing all, and marking a gone folder.

use crate::support;

use std::path::{Path, PathBuf};

use apinata_app::app_menu::{
    MORE_RECENTS as MORE, NO_RECENTS, RECENT_MENU, app_menu_disabled_reasons, app_menu_index,
};
use apinata_app::commands;
use apinata_app::palette::{
    ClearRecentCollections, OpenRecent, OpenRecentCollection, RemoveRecent,
};
use apinata_app::persist::{Paths, load_json, save_json};
use apinata_app::persisted::SAVE_DELAY;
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

// Opens the app menu's Open recent submenu and reads its rows' labels in order.
fn submenu_labels(cx: &mut TestAppContext, s: &Started) -> Vec<String> {
    open_app_menu(cx, s);
    let ix = app_menu_index(&OpenRecent).expect("in the app menu");
    cx.update_window(s.win, |_, w, cx| w.within("popup-menu").click(ix, cx))
        .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let sub = w.within("submenu");
        (0..12usize)
            .filter_map(|ix| sub.try_find(ix).and_then(|e| e.label().map(str::to_owned)))
            .collect()
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_open_recent_submenu_lists_closed_recents_and_opens_one(cx: &mut TestAppContext) {
    let (a, b) = (named("alpha"), named("beta"));
    let s = blank_with_recents(cx, &[a.path(), b.path()]);
    open_recent(cx, &s, a.path());
    assert_eq!(
        app_menu_index(&OpenRecent),
        Some(1),
        "right after Open collection"
    );
    let shown = submenu_labels(cx, &s);
    assert_eq!(shown[0], "beta");
    assert_eq!(
        shown[1..],
        [MORE, commands::label("collection.clear_recent")]
    );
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

fn recents(cx: &mut TestAppContext, s: &Started) -> Vec<PathBuf> {
    s.ws.read_with(cx, |w, cx| w.session().read(cx).get().recent.clone())
}

// The recents as session.json holds them once the delayed save has run.
fn saved_recents(cx: &mut TestAppContext, s: &Started) -> Vec<PathBuf> {
    cx.executor().advance_clock(SAVE_DELAY * 4);
    cx.run_until_parked();
    load_json::<Session>(&Paths::in_dir(s.files.path()).session)
        .value
        .recent
}

fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

// The welcome list's names, in order.
fn welcome_names(cx: &mut TestAppContext, s: &Started) -> Vec<String> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        if w.try_find("no-collection").is_none() {
            return Vec::new();
        }
        let welcome = w.within("no-collection");
        (0..12usize)
            .filter_map(|i| welcome.try_find(("recent", i)))
            .filter_map(|e| e.label().map(str::to_owned))
            .collect()
    })
    .unwrap()
}

// Shift+Delete from the picker's query input, which the kit binds to Delete, removes the
// highlighted row while the typed filter stays.
#[gpui_kit::test]
fn shift_delete_in_the_picker_query_removes_the_highlighted_row(cx: &mut TestAppContext) {
    let (a, b, d) = (named("alpha"), named("beta"), named("delta"));
    let s = blank_with_recents(cx, &[a.path(), b.path(), d.path()]);
    dispatch(cx, &s, OpenRecent);
    cx.update_window(s.win, |_, w, cx| w.input("e", cx))
        .unwrap();
    frame(cx, s.win);
    assert_eq!(picker_rows(cx, &s), ["beta", "delta"]);
    cx.simulate_keystrokes(s.win, "shift-delete");
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(picker_rows(cx, &s), ["delta"], "the filter still applies");
    assert_eq!(
        recents(cx, &s),
        [a.path().to_path_buf(), d.path().to_path_buf()]
    );
}

// Removing moves the highlight to the next row, or the previous one after the last row, and
// removing the only row left closes the picker.
#[gpui_kit::test]
fn shift_delete_moves_the_highlight_and_the_last_removal_closes_the_picker(
    cx: &mut TestAppContext,
) {
    let (a, b, c) = (named("alpha"), named("beta"), named("gamma"));
    let s = blank_with_recents(cx, &[a.path(), b.path(), c.path()]);
    dispatch(cx, &s, OpenRecent);
    let press = |cx: &mut TestAppContext, keys: &str| {
        cx.simulate_keystrokes(s.win, keys);
        cx.run_until_parked();
        frame(cx, s.win);
    };
    press(cx, "shift-delete");
    assert_eq!(picker_rows(cx, &s), ["beta", "gamma"]);
    press(cx, "down");
    press(cx, "shift-delete");
    assert_eq!(picker_rows(cx, &s), ["beta"], "gamma was highlighted");
    assert_eq!(recents(cx, &s), [b.path().to_path_buf()]);
    press(cx, "shift-delete");
    assert!(!dialog_open(cx, &s), "an empty picker closes");
    assert!(recents(cx, &s).is_empty());
}

// A row's remove button takes it out of every list, and the change outlives a restart.
#[gpui_kit::test]
fn the_picker_remove_button_drops_the_recent_everywhere(cx: &mut TestAppContext) {
    let (a, b) = (named("alpha"), named("beta"));
    let s = blank_with_recents(cx, &[a.path(), b.path()]);
    dispatch(cx, &s, OpenRecent);
    let name = cx
        .update_window(s.win, |_, w, _| {
            (w.within("recent-picker")
                .find(("recent-pick-remove", 0usize)))
            .label()
            .map(str::to_owned)
        })
        .unwrap();
    assert_eq!(name.as_deref(), Some("Remove alpha from recent"));
    cx.update_window(s.win, |_, w, cx| {
        w.within("recent-picker")
            .click(("recent-pick-remove", 0usize), cx)
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(
        dialog_open(cx, &s),
        "removing does not open or close anything"
    );
    assert_eq!(picker_rows(cx, &s), ["beta"]);
    assert!(open_roots(cx, &s).is_empty());
    cx.simulate_keystrokes(s.win, "escape");
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(welcome_names(cx, &s), ["beta"]);
    assert_eq!(submenu_labels(cx, &s)[0], "beta");
    assert_eq!(saved_recents(cx, &s), [b.path().to_path_buf()]);
}

#[gpui_kit::test]
fn the_welcome_remove_button_takes_tab_after_its_row_and_enter(cx: &mut TestAppContext) {
    let (a, b) = (named("alpha"), named("beta"));
    let s = blank_with_recents(cx, &[a.path(), b.path()]);
    tab_to(cx, s.win, ("recent", 0usize));
    cx.update_window(s.win, |_, w, cx| w.focus_next(cx))
        .unwrap();
    cx.run_until_parked();
    let (focused, name) = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            let remove = w.within("no-collection").find(("recent-remove", 0usize));
            (remove.focused(), remove.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(
        focused,
        Some(true),
        "Tab goes from a row to its remove button"
    );
    assert_eq!(name.as_deref(), Some("Remove alpha from recent"));
    cx.update_window(s.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(recents(cx, &s), [b.path().to_path_buf()]);
    assert_eq!(welcome_names(cx, &s), ["beta"]);
    assert!(open_roots(cx, &s).is_empty());
}

#[gpui_kit::test]
fn remove_recent_keeps_an_open_collection_open(cx: &mut TestAppContext) {
    let a = named("alpha");
    let s = blank_with_recents(cx, &[a.path()]);
    open_recent(cx, &s, a.path());
    dispatch(
        cx,
        &s,
        RemoveRecent {
            root: a.path().to_path_buf(),
        },
    );
    assert!(recents(cx, &s).is_empty());
    assert_eq!(open_roots(cx, &s), [a.path().to_path_buf()]);
}

// The text of an element inside `scope`, if it is there.
fn label_in(
    cx: &mut TestAppContext,
    s: &Started,
    scope: &'static str,
    id: (&'static str, usize),
) -> Option<String> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(scope)?;
        (w.within(scope).try_find(id)).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// A recent whose folder is gone says so in words in both lists, and its row stays.
#[gpui_kit::test]
fn a_recent_whose_folder_is_gone_is_marked_folder_not_found(cx: &mut TestAppContext) {
    let a = named("alpha");
    let gone = tempfile::tempdir().unwrap().path().join("gone");
    let s = blank_with_recents(cx, &[a.path(), &gone]);
    let tag = |cx: &mut TestAppContext, scope, id, ix| label_in(cx, &s, scope, (id, ix));
    assert_eq!(tag(cx, "no-collection", "recent-missing", 0), None);
    assert_eq!(
        tag(cx, "no-collection", "recent-missing", 1).as_deref(),
        Some("Folder not found")
    );
    dispatch(cx, &s, OpenRecent);
    assert_eq!(tag(cx, "recent-picker", "recent-pick-missing", 0), None);
    assert_eq!(
        tag(cx, "recent-picker", "recent-pick-missing", 1).as_deref(),
        Some("Folder not found")
    );
    let described = cx
        .update_window(s.win, |_, w, _| {
            (w.within("recent-picker").find(("recent-pick", 1usize)))
                .description()
                .map(str::to_owned)
        })
        .unwrap();
    assert_eq!(described.as_deref(), Some("Folder not found"));
}

// The welcome row's button is what a screen reader lands on, so it carries the mark too.
#[gpui_kit::test]
fn a_gone_folder_is_announced_on_the_welcome_row_button(cx: &mut TestAppContext) {
    let a = named("alpha");
    let gone = tempfile::tempdir().unwrap().path().join("gone");
    let s = blank_with_recents(cx, &[a.path(), &gone]);
    let described = |cx: &mut TestAppContext, ix: usize| {
        cx.update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            (w.within("no-collection").find(("recent", ix)))
                .description()
                .map(str::to_owned)
        })
        .unwrap()
    };
    assert_eq!(described(cx, 0), None);
    assert_eq!(described(cx, 1).as_deref(), Some("Folder not found"));
}

// Render never checks the disk; a failed open re-checks the folder and marks the row.
#[gpui_kit::test]
fn a_failed_open_marks_a_recent_whose_folder_went_away(cx: &mut TestAppContext) {
    let a = named("alpha");
    let s = blank_with_recents(cx, &[a.path()]);
    std::fs::remove_dir_all(a.path()).unwrap();
    frame(cx, s.win);
    assert_eq!(
        label_in(cx, &s, "no-collection", ("recent-missing", 0)),
        None
    );
    press_in_shell(cx, &s, &secondary("1"));
    frame(cx, s.win);
    assert!(dialog_open(cx, &s), "the open still runs and fails");
    assert_eq!(
        label_in(cx, &s, "no-collection", ("recent-missing", 0)).as_deref(),
        Some("Folder not found")
    );
}

// Clearing asks first with Cancel as the default, then empties the picker, the menu and the
// welcome list.
// Whether the welcome list's remove button `ix` holds focus.
fn remove_focused(cx: &mut TestAppContext, s: &Started, ix: usize) -> bool {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        (w.within("no-collection").try_find(("recent-remove", ix))).and_then(|e| e.focused())
    })
    .unwrap()
        == Some(true)
}

fn press_enter(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
}

// Removing from the welcome list keeps the keyboard in the list: focus goes to the next row's
// remove button, the previous one after the last row, and the shell once the list is empty.
#[gpui_kit::test]
fn a_welcome_removal_moves_focus_to_a_neighbouring_remove_button(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    let (a, b, c) = (named("alpha"), named("beta"), named("gamma"));
    let s = blank_with_recents(cx, &[a.path(), b.path(), c.path()]);
    tab_to(cx, s.win, ("recent-remove", 0usize));
    press_enter(cx, &s);
    assert_eq!(welcome_names(cx, &s), ["beta", "gamma"]);
    assert!(
        remove_focused(cx, &s, 0),
        "the next row's button, now first"
    );
    tab_to(cx, s.win, ("recent-remove", 1usize));
    press_enter(cx, &s);
    assert_eq!(welcome_names(cx, &s), ["beta"]);
    assert!(
        remove_focused(cx, &s, 0),
        "the previous row's button after the last"
    );
    press_enter(cx, &s);
    assert!(welcome_names(cx, &s).is_empty());
    let shell = s.shell.clone();
    let on_shell = cx
        .update_window(s.win, |_, w, cx| {
            shell.read(cx).focus_handle(cx).is_focused(w)
        })
        .unwrap();
    assert!(on_shell, "an empty list leaves focus on the shell");
}

// Clear forgets only what the lists show; an open collection stays recent.
#[gpui_kit::test]
fn clear_keeps_an_open_collection_in_the_recents(cx: &mut TestAppContext) {
    let (a, b) = (named("alpha"), named("beta"));
    let s = blank_with_recents(cx, &[a.path(), b.path()]);
    open_recent(cx, &s, a.path());
    dispatch(cx, &s, ClearRecentCollections);
    cx.update_window(s.win, |_, w, cx| w.click("confirm-clear", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(recents(cx, &s), [a.path().to_path_buf()]);
    assert_eq!(open_roots(cx, &s), [a.path().to_path_buf()]);
}

#[gpui_kit::test]
fn clear_recent_collections_asks_then_empties_every_list(cx: &mut TestAppContext) {
    let (a, b) = (named("alpha"), named("beta"));
    let s = blank_with_recents(cx, &[a.path(), b.path()]);
    dispatch(cx, &s, ClearRecentCollections);
    assert!(dialog_open(cx, &s), "clearing asks first");
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(recents(cx, &s).len(), 2, "Enter answers Cancel");
    dispatch(cx, &s, ClearRecentCollections);
    cx.update_window(s.win, |_, w, cx| w.click("confirm-clear", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(recents(cx, &s).is_empty());
    assert!(welcome_names(cx, &s).is_empty());
    assert!(!present(cx, s.win, "recent-heading"));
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
    cx.simulate_keystrokes(s.win, "escape");
    cx.run_until_parked();
    dispatch(cx, &s, OpenRecent);
    assert!(picker_rows(cx, &s).is_empty());
    assert!(saved_recents(cx, &s).is_empty());
}

// Clicks the open submenu's row labelled `label`.
fn click_submenu_row(cx: &mut TestAppContext, s: &Started, label: &str) {
    let ix = cx
        .update_window(s.win, |_, w, _| {
            let sub = w.within("submenu");
            (0..12usize).find(|ix| {
                (sub.try_find(*ix))
                    .and_then(|e| e.label().map(str::to_owned))
                    .as_deref()
                    == Some(label)
            })
        })
        .unwrap()
        .unwrap_or_else(|| panic!("no {label} row"));
    cx.update_window(s.win, |_, w, cx| w.within("submenu").click(ix, cx))
        .unwrap();
}

// The submenu's last row clears too, behind the same question.
#[gpui_kit::test]
fn the_submenu_clear_row_asks_before_clearing(cx: &mut TestAppContext) {
    let a = named("alpha");
    let s = blank_with_recents(cx, &[a.path()]);
    submenu_labels(cx, &s);
    click_submenu_row(cx, &s, commands::label("collection.clear_recent"));
    cx.run_until_parked();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("confirm-clear", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(recents(cx, &s).is_empty());
}

#[gpui_kit::test]
fn the_submenu_more_row_opens_the_picker(cx: &mut TestAppContext) {
    let a = named("alpha");
    let s = blank_with_recents(cx, &[a.path()]);
    submenu_labels(cx, &s);
    click_submenu_row(cx, &s, MORE);
    cx.run_until_parked();
    frame(cx, s.win);
    assert_eq!(picker_rows(cx, &s), ["alpha"]);
}
