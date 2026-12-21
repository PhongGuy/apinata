//! A change of layout (a narrow or short window, a zoom) moves focus only out of what it hides:
//! an open dialog or menu keeps the keyboard, and once it closes focus lands on something drawn.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::notices_dialog::OpenNotices;
use apinata_app::palette::OpenCommandPalette;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Action, AppContext as _, Focusable as _, TestAppContext, VisualTestContext, px, size,
};
use support::*;

fn wide(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    resize(cx, &s, 1000., 800.);
    assert!(sidebar_shown(cx, &s));
    (col, s)
}

fn resize(cx: &mut TestAppContext, s: &Started, w: f32, h: f32) {
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(w), px(h)));
    settle(cx, s);
}

fn zoom(cx: &mut TestAppContext, s: &Started, z: f32) {
    cx.update(|cx| {
        let p = cx.global::<AppState>().settings.clone();
        p.update(cx, |p, cx| p.update(cx, |st| st.zoom = z));
    });
    settle(cx, s);
}

fn settle(cx: &mut TestAppContext, s: &Started) {
    for _ in 0..3 {
        frame(cx, s.win);
    }
}

fn sidebar_shown(cx: &mut TestAppContext, s: &Started) -> bool {
    s.shell.read_with(cx, |sh, _| sh.sidebar_visible())
}

// The ways a window stops having room for the sidebar.
#[derive(Clone, Copy, Debug)]
enum Hide {
    Narrow,
    Zoom,
}

const HIDES: [Hide; 2] = [Hide::Narrow, Hide::Zoom];

fn hide(cx: &mut TestAppContext, s: &Started, how: Hide) {
    match how {
        Hide::Narrow => resize(cx, s, 700., 800.),
        Hide::Zoom => zoom(cx, s, 2.),
    }
    assert!(!sidebar_shown(cx, s), "{how:?} hides the sidebar");
}

fn focus_tree(cx: &mut TestAppContext, s: &Started) {
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    let tree = sidebar.read_with(cx, |v, _| v.tree().clone());
    cx.update_window(s.win, |_, w, cx| tree.update(cx, |t, cx| t.focus(w, cx)))
        .unwrap();
    frame(cx, s.win);
    assert!(holds_focus(cx, s.win, "sidebar-tree"));
}

// Focuses the tree with the request a.yml selected.
fn select_request(cx: &mut TestAppContext, s: &Started) {
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    let tree = sidebar.read_with(cx, |v, _| v.tree().clone());
    tree.update(cx, |t, cx| {
        let ix = t.index_of(&row("a.yml")).expect("a row");
        t.set_selected_index(Some(ix), cx);
    });
    focus_tree(cx, s);
}

fn focus_url(cx: &mut TestAppContext, s: &Started) {
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    platform_click(cx, s.win, "url");
    frame(cx, s.win);
    assert!(holds_focus(cx, s.win, "url"));
}

fn focus_dock(cx: &mut TestAppContext, s: &Started) {
    press_in_shell(cx, s, "ctrl-`");
    settle(cx, s);
    cx.update_window(s.win, |_, w, cx| w.click("dock-console-search", cx))
        .unwrap();
    frame(cx, s.win);
    assert!(dock_focused(cx, s), "the dock's search holds focus");
}

fn dock_focused(cx: &mut TestAppContext, s: &Started) -> bool {
    let dock = s.shell.read_with(cx, |sh, _| sh.dock().clone());
    cx.update_window(s.win, |_, w, cx| {
        dock.read(cx).focus_handle(cx).contains_focused(w, cx)
    })
    .unwrap()
}

fn act(cx: &mut TestAppContext, s: &Started, action: impl Action) {
    cx.update_window(s.win, |_, w, cx| w.dispatch_action(Box::new(action), cx))
        .unwrap();
    settle(cx, s);
}

fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

// Keys as the platform sends them, to whatever holds focus.
fn keys(cx: &mut TestAppContext, s: &Started, keys: &str) {
    for k in keys.split(' ') {
        platform_press(cx, s.win, k);
    }
    settle(cx, s);
}

// Escape reaches the open dialog, and once it is gone focus is on something drawn.
fn escape_closes(cx: &mut TestAppContext, s: &Started, what: &str) {
    keys(cx, s, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    settle(cx, s);
    assert!(!dialog_open(cx, s), "{what}: Escape reaches the dialog");
    lands(cx, s, what);
}

// Focus is on a drawn element below the shell, so the app's keys work.
fn lands(cx: &mut TestAppContext, s: &Started, what: &str) {
    let (drawn, reachable) = cx
        .update_window(s.win, |_, w, cx| {
            let drawn = w.focused(cx).is_some_and(|f| f.is_rendered(w));
            (drawn, w.is_action_available(&OpenCommandPalette, cx))
        })
        .unwrap();
    assert!(drawn, "{what}: focus is on something drawn");
    assert!(reachable, "{what}: the shell's keys work");
}

// Types a command's name into the open palette and runs it with Enter.
fn toggle_theme_by_typing(cx: &mut TestAppContext, s: &Started, what: &str) {
    let before = dark(cx);
    cx.update_window(s.win, |_, w, cx| w.input("toggle theme", cx))
        .unwrap();
    settle(cx, s);
    keys(cx, s, "enter");
    assert!(!dialog_open(cx, s), "{what}: Enter reaches the palette");
    assert_ne!(dark(cx), before, "{what}: the typed command ran");
    lands(cx, s, what);
}

fn dark(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| gpui_kit::component::Theme::global(cx).mode.is_dark())
}

fn holds(cx: &mut TestAppContext, s: &Started, id: &'static str) -> bool {
    holds_focus(cx, s.win, id)
}

// Puts focus where a dialog is opened from.
type From = fn(&mut TestAppContext, &Started);

const FROM: [(&str, From); 3] = [
    ("from the tree", focus_tree),
    ("from a tab", focus_url),
    ("from the dock", focus_dock),
];

fn each_hide(cx: &mut TestAppContext, open: impl Fn(&mut TestAppContext, &Started)) {
    for how in HIDES {
        for (from, focus) in FROM {
            let (_col, s) = wide(cx);
            focus(cx, &s);
            open(cx, &s);
            assert!(dialog_open(cx, &s));
            hide(cx, &s, how);
            escape_closes(cx, &s, &format!("{how:?}, {from}"));
            zoom(cx, &s, 1.);
        }
    }
}

#[gpui_kit::test]
fn the_palette_keeps_the_keyboard_as_the_sidebar_hides(cx: &mut TestAppContext) {
    each_hide(cx, |cx, s| act(cx, s, OpenCommandPalette));
}

#[gpui_kit::test]
fn the_notices_dialog_keeps_the_keyboard_as_the_sidebar_hides(cx: &mut TestAppContext) {
    each_hide(cx, |cx, s| act(cx, s, OpenNotices));
}

#[gpui_kit::test]
fn a_delete_prompt_keeps_the_keyboard_as_the_sidebar_hides(cx: &mut TestAppContext) {
    for how in HIDES {
        let (_col, s) = wide(cx);
        select_request(cx, &s);
        keys(cx, &s, "delete");
        assert!(present(cx, s.win, "confirm-dialog"), "Delete asks first");
        hide(cx, &s, how);
        escape_closes(cx, &s, &format!("{how:?}"));
        assert!(s.root.join("a.yml").exists(), "nothing deleted");
        zoom(cx, &s, 1.);
    }
}

#[gpui_kit::test]
fn a_command_typed_after_the_sidebar_hid_still_runs(cx: &mut TestAppContext) {
    for (from, focus) in FROM {
        let (_col, s) = wide(cx);
        focus(cx, &s);
        act(cx, &s, OpenCommandPalette);
        hide(cx, &s, Hide::Narrow);
        toggle_theme_by_typing(cx, &s, from);
    }
}

// What held focus went with the sidebar, so the open tab takes it however the dialog ends.
#[gpui_kit::test]
fn a_dialog_opened_over_a_tree_since_hidden_returns_to_the_open_tab(cx: &mut TestAppContext) {
    for (run, still) in [(false, true), (true, true), (false, false), (true, false)] {
        let (_col, s) = wide(cx);
        cx.update(|cx| cx.set_reduce_motion(still));
        focus_url(cx, &s);
        focus_tree(cx, &s);
        keys(cx, &s, &key("shift-p"));
        assert!(dialog_open(cx, &s));
        entered(cx, &s);
        hide(cx, &s, Hide::Narrow);
        if run {
            toggle_theme_by_typing(cx, &s, "run");
        } else {
            escape_closes(cx, &s, "escape");
        }
        assert!(holds(cx, &s, "url"), "run {run}, still {still}");
    }
}

// Lets an opening dialog finish its entrance on the test clock, so its close plays an exit.
fn entered(cx: &mut TestAppContext, s: &Started) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    settle(cx, s);
}

// Lets a closing dialog play its exit and the kit's later focus restore run.
fn after_exit(cx: &mut TestAppContext, s: &Started) {
    for _ in 0..8 {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(100));
        settle(cx, s);
    }
    assert!(!dialog_open(cx, s));
}

// Enter in a form closes through the kit's animated close, which restores focus only later.
#[gpui_kit::test]
fn a_form_entered_after_the_sidebar_hid_hands_focus_on(cx: &mut TestAppContext) {
    for hidden in [true, false] {
        let (_col, s) = wide(cx);
        cx.update(|cx| cx.set_reduce_motion(false));
        new_draft_at(cx, &s, apinata_core::ItemPath::root());
        settle(cx, &s);
        focus_tree(cx, &s);
        keys(cx, &s, &key("s"));
        assert!(present(cx, s.win, "save-draft-dialog"));
        entered(cx, &s);
        if hidden {
            hide(cx, &s, Hide::Narrow);
        }
        cx.update_window(s.win, |_, w, cx| w.input("named", cx))
            .unwrap();
        keys(cx, &s, "enter");
        after_exit(cx, &s);
        lands(cx, &s, &format!("hidden {hidden}"));
        assert_eq!(
            holds(cx, &s, "sidebar-tree"),
            !hidden,
            "a drawn opener wins"
        );
    }
}

// A button's own handle goes with the button, so the closing dialog has nothing to return to.
#[gpui_kit::test]
fn a_dialog_opened_by_a_button_since_hidden_hands_focus_on(cx: &mut TestAppContext) {
    for still in [true, false] {
        let what = format!("still {still}");
        let (_col, s) = wide(cx);
        cx.update(|cx| cx.set_reduce_motion(still));
        focus_url(cx, &s);
        tab_to(cx, s.win, "sidebar-history");
        keys(cx, &s, &key(","));
        assert!(dialog_open(cx, &s), "Preferences opens");
        entered(cx, &s);
        hide(cx, &s, Hide::Narrow);
        keys(cx, &s, "escape");
        after_exit(cx, &s);
        lands(cx, &s, &what);
    }
}

// A dialog with no control holds focus itself, so its loss on Escape has nothing above it to
// return to.
#[gpui_kit::test]
fn a_dialog_holding_focus_itself_hands_focus_on_after_its_exit(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    focus_tree(cx, &s);
    (cx.update_window(s.win, |_, w, cx| {
        use gpui_kit::ParentElement as _;
        apinata_app::ui::open_dialog(w, cx, |d, _, _| d.close_button(false).child("note"));
    }))
    .unwrap();
    settle(cx, &s);
    entered(cx, &s);
    let leaf = cx.update_window(s.win, |_, w, _| {
        w.context_stack().last().map(|c| format!("{c:?}"))
    });
    assert_eq!(
        leaf.unwrap().as_deref(),
        Some("Dialog"),
        "the dialog holds focus"
    );
    hide(cx, &s, Hide::Narrow);
    keys(cx, &s, "escape");
    after_exit(cx, &s);
    lands(cx, &s, "after the exit");
}

#[gpui_kit::test]
fn dialogs_keep_the_keyboard_as_the_dock_collapses(cx: &mut TestAppContext) {
    for prompt in [false, true] {
        for zoomed in [false, true] {
            let what = format!("prompt {prompt}, zoomed {zoomed}");
            let (_col, s) = wide(cx);
            focus_dock(cx, &s);
            if prompt {
                select_request(cx, &s);
                keys(cx, &s, "delete");
            } else {
                act(cx, &s, OpenCommandPalette);
            }
            assert!(dialog_open(cx, &s));
            if zoomed {
                // Wide enough that the zoom collapses the dock alone.
                resize(cx, &s, 1900., 600.);
                zoom(cx, &s, 2.);
            } else {
                resize(cx, &s, 1000., 300.);
            }
            let dock = s.shell.read_with(cx, |sh, _| sh.dock().clone());
            assert!(dock.read_with(cx, |d, _| d.collapsed()), "{what}");
            assert!(sidebar_shown(cx, &s));
            escape_closes(cx, &s, &what);
            zoom(cx, &s, 1.);
        }
    }
}

#[gpui_kit::test]
fn focus_in_a_hidden_sidebar_moves_to_the_open_tab(cx: &mut TestAppContext) {
    for how in HIDES {
        let (_col, s) = wide(cx);
        focus_url(cx, &s);
        focus_tree(cx, &s);
        hide(cx, &s, how);
        assert!(holds(cx, &s, "url"), "{how:?}");
        zoom(cx, &s, 1.);
    }
}

#[gpui_kit::test]
fn focus_in_a_hidden_sidebar_moves_to_the_shell_with_no_tab(cx: &mut TestAppContext) {
    for how in HIDES {
        let (_col, s) = wide(cx);
        act(cx, &s, apinata_app::sidebar::FocusFilter);
        hide(cx, &s, how);
        lands(cx, &s, &format!("{how:?}"));
        zoom(cx, &s, 1.);
    }
}

#[gpui_kit::test]
fn focus_outside_a_hidden_sidebar_stays(cx: &mut TestAppContext) {
    for how in HIDES {
        let (_col, s) = wide(cx);
        focus_url(cx, &s);
        focus_dock(cx, &s);
        // Tall enough that the zoom leaves the dock open.
        resize(cx, &s, 1000., 1400.);
        hide(cx, &s, how);
        assert!(dock_focused(cx, &s), "{how:?}: the dock keeps its focus");
        zoom(cx, &s, 1.);
    }
}

// A menu drawn outside the sidebar keeps its keys through a resize and through the shortcut
// that hides the sidebar.
#[gpui_kit::test]
fn an_open_menu_keeps_the_keyboard_as_the_sidebar_hides(cx: &mut TestAppContext) {
    for shortcut in [false, true] {
        for (from, focus) in [FROM[0], FROM[1]] {
            let what = format!("shortcut {shortcut}, {from}");
            let (_col, s) = wide(cx);
            focus(cx, &s);
            platform_click(cx, s.win, "app-menu");
            settle(cx, &s);
            assert!(present(cx, s.win, "popup-menu"));
            let menu = cx.update_window(s.win, |_, w, cx| w.focused(cx)).unwrap();
            if shortcut {
                keys(cx, &s, &key("b"));
                assert!(!sidebar_shown(cx, &s));
            } else {
                hide(cx, &s, Hide::Narrow);
            }
            assert!(present(cx, s.win, "popup-menu"), "{what}");
            let now = cx.update_window(s.win, |_, w, cx| w.focused(cx)).unwrap();
            assert_eq!(now, menu, "{what}: the menu holds focus");
            keys(cx, &s, "escape");
            assert!(!present(cx, s.win, "popup-menu"), "{what}");
            lands(cx, &s, &what);
        }
    }
}

// The menu of a sidebar row goes with the sidebar.
#[gpui_kit::test]
fn a_row_menu_hidden_with_the_sidebar_hands_focus_on(cx: &mut TestAppContext) {
    for shortcut in [false, true] {
        let (_col, s) = wide(cx);
        select_request(cx, &s);
        keys(cx, &s, "shift-f10");
        let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
        assert!(sidebar.read_with(cx, |v, _| v.key_menu_open()));
        if shortcut {
            keys(cx, &s, &key("b"));
            assert!(!sidebar_shown(cx, &s));
        } else {
            hide(cx, &s, Hide::Narrow);
        }
        lands(cx, &s, &format!("shortcut {shortcut}"));
    }
}

#[gpui_kit::test]
fn the_shortcut_still_moves_focus_to_the_open_tab(cx: &mut TestAppContext) {
    for (from, focus) in FROM {
        let (_col, s) = wide(cx);
        focus_url(cx, &s);
        focus(cx, &s);
        keys(cx, &s, &key("b"));
        assert!(!sidebar_shown(cx, &s));
        assert!(holds(cx, &s, "url"), "{from}");
    }
}

// Focus on the `n`th Tab stop after the shell, held by nothing but the window, since a button
// gone with its handle is the case that leaves no loss to catch. False past the last stop.
fn focus_stop(cx: &mut TestAppContext, s: &Started, n: usize) -> bool {
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        shell.read(cx).focus_handle(cx).focus(w, cx);
        w.focus_next(cx);
        let first = w.focused(cx).map(|f| f.downgrade());
        for _ in 0..n {
            w.focus_next(cx);
            if w.focused(cx).map(|f| f.downgrade()) == first {
                return false;
            }
        }
        true
    })
    .unwrap()
}

// Every control of the window in turn holds focus as the window loses room for some of them.
fn shrink_under_every_stop(cx: &mut TestAppContext, s: &Started) -> Vec<String> {
    let mut lost = Vec::new();
    for (from, to) in [
        ((1000., 800.), (700., 800.)),
        ((700., 800.), (470., 800.)),
        ((470., 800.), (230., 800.)),
        ((1000., 800.), (1000., 300.)),
    ] {
        let mut n = 0;
        loop {
            resize(cx, s, from.0, from.1);
            if !focus_stop(cx, s, n) {
                break;
            }
            frame(cx, s.win);
            resize(cx, s, to.0, to.1);
            let ok = cx
                .update_window(s.win, |_, w, cx| {
                    w.focused(cx).is_some_and(|f| f.is_rendered(w))
                        && w.is_action_available(&OpenCommandPalette, cx)
                })
                .unwrap();
            if !ok {
                lost.push(format!("{from:?} to {to:?}, stop {n}"));
            }
            n += 1;
        }
        assert!(n > 5, "the walk covers the window, not {n} stops");
    }
    lost
}

#[gpui_kit::test]
fn a_shrinking_window_never_leaves_the_keyboard_nowhere(cx: &mut TestAppContext) {
    let (_col, s) = wide(cx);
    focus_url(cx, &s);
    press_in_shell(cx, &s, "ctrl-`");
    settle(cx, &s);
    let lost = shrink_under_every_stop(cx, &s);
    assert!(lost.is_empty(), "nothing drawn holds focus: {lost:?}");
}

#[gpui_kit::test]
fn a_shrinking_empty_window_never_leaves_the_keyboard_nowhere(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    let lost = shrink_under_every_stop(cx, &s);
    assert!(lost.is_empty(), "nothing drawn holds focus: {lost:?}");
}
