//! The command palette: its key, rows with key hints, filtering, and dispatch that reaches
//! the views the actions are bound in.

use crate::support;

use apinata_app::keymap::{ToggleOrientation, ToggleSidebar};
use apinata_app::palette::{index_path, palette_items};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Action, AppContext as _, TestAppContext};
use support::*;

fn ix_of(action: &dyn Action) -> usize {
    palette_items()
        .iter()
        .position(|e| e.action.partial_eq(action))
        .expect("listed")
}

fn open_palette(cx: &mut TestAppContext, s: &Started) {
    cx.simulate_keystrokes(s.win, &key("shift-p"));
    frame(cx, s.win);
}

fn type_query(cx: &mut TestAppContext, s: &Started, text: &str) {
    cx.update_window(s.win, |_, w, cx| w.input(text, cx))
        .unwrap();
    frame(cx, s.win);
}

fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

#[gpui_kit::test]
fn the_key_opens_the_palette(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    assert!(dialog_open(cx, &s));
    assert!(present(cx, s.win, "command-palette"));
    let first = index_path(&palette_items(), 0);
    let found = cx
        .update_window(s.win, |_, w, _| {
            w.within("command-palette").try_find(first).is_some()
        })
        .unwrap();
    assert!(found, "the first row renders");
}

#[gpui_kit::test]
fn typing_filters_and_rows_show_their_keys(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    type_query(cx, &s, "toggle sidebar");
    let items = palette_items();
    let ix = ix_of(&ToggleSidebar);
    let (row, other) = (
        index_path(&items, ix),
        index_path(&items, ix_of(&ToggleOrientation)),
    );
    cx.update_window(s.win, |_, w, _| {
        let palette = w.within("command-palette");
        assert!(palette.try_find(row).is_some(), "Toggle sidebar matches");
        let hint = palette.find(("palette-kbd", ix));
        assert_eq!(
            hint.label(),
            Some(secondary("b").as_str()),
            "its secondary-b key shows"
        );
        assert!(
            palette.try_find(other).is_none(),
            "Toggle layout is filtered out"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_redo_row_shows_the_shift_chord(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    // Redo is listed only with a tab open.
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    open_palette(cx, &s);
    type_query(cx, &s, "redo edit");
    let ix = ix_of(&apinata_app::keymap::RedoActive);
    cx.update_window(s.win, |_, w, _| {
        let hint = w.within("command-palette").find(("palette-kbd", ix));
        assert_eq!(hint.label(), Some(secondary("shift-z").as_str()));
    })
    .unwrap();
}

// The hint reads the plain chord, not the shifted one Linux delivers for the same key.
#[gpui_kit::test]
fn the_zoom_in_row_shows_the_plain_equals_chord(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    type_query(cx, &s, "zoom in");
    let ix = ix_of(&apinata_app::keymap::ZoomIn);
    cx.update_window(s.win, |_, w, _| {
        let hint = w.within("command-palette").find(("palette-kbd", ix));
        assert_eq!(hint.label(), Some(secondary("=").as_str()));
    })
    .unwrap();
}

// The kit's 16 px scrollbar overlays the list's right edge, past the row's own 4 px inset, so
// a key hint needs at least that much room at the row's right end.
#[gpui_kit::test]
fn palette_key_hints_stay_clear_of_the_scrollbar(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    type_query(cx, &s, "toggle sidebar");
    let items = palette_items();
    let ix = ix_of(&ToggleSidebar);
    cx.update_window(s.win, |_, w, _| {
        let palette = w.within("command-palette");
        let row = palette.find(index_path(&items, ix)).bounds();
        let hint = palette.find(("palette-kbd", ix)).bounds();
        let room = row.right() - hint.right();
        assert!(
            room >= gpui_kit::px(16.),
            "hint ends {room:?} from the row edge"
        );
    })
    .unwrap();
}

use apinata_app::app::AppState;
use apinata_app::settings::Orientation;
use gpui_kit::Focusable as _;

fn orientation(cx: &mut TestAppContext) -> Orientation {
    cx.update(|cx| {
        cx.global::<AppState>()
            .settings
            .read(cx)
            .get()
            .response_orientation
    })
}

#[gpui_kit::test]
fn confirming_with_enter_reaches_the_shell(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    type_query(cx, &s, "toggle sidebar");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s));
    assert!(!s.shell.read_with(cx, |v, _| v.sidebar_visible()));
}

#[gpui_kit::test]
fn a_clicked_row_runs_from_the_focus_it_was_opened_over(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("url", cx))
        .unwrap();
    frame(cx, s.win);
    let url_focused = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, _| w.find("url").focused())
            .unwrap()
    };
    assert_eq!(url_focused(cx), Some(true));
    open_palette(cx, &s);
    type_query(cx, &s, "toggle layout");
    let row = index_path(&palette_items(), ix_of(&ToggleOrientation));
    cx.update_window(s.win, |_, w, cx| w.within("command-palette").click(row, cx))
        .unwrap();
    frame(cx, s.win);
    assert_eq!(orientation(cx), Orientation::Horizontal);
    assert_eq!(
        url_focused(cx),
        Some(true),
        "focus is back in the URL input"
    );
}

#[gpui_kit::test]
fn with_nothing_focused_the_shell_takes_the_action(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        let fallback = shell.read(cx).focus_handle(cx);
        w.blur(cx);
        apinata_app::palette::open(fallback, w, cx);
    })
    .unwrap();
    frame(cx, s.win);
    type_query(cx, &s, "toggle sidebar");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!s.shell.read_with(cx, |v, _| v.sidebar_visible()));
}

#[gpui_kit::test]
fn an_action_nothing_handles_is_harmless(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    // With a request tab open but no caret in a response, the JSON command has no target.
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    open_palette(cx, &s);
    type_query(cx, &s, "copy json path");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s), "the palette closed");
    assert!(
        s.shell.read_with(cx, |v, _| v.sidebar_visible()),
        "nothing else changed"
    );
}

use apinata_app::app_menu::app_menu_index;
use apinata_app::palette::OpenCommandPalette;

#[gpui_kit::test]
fn the_app_menu_opens_the_palette(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let ix = app_menu_index(&OpenCommandPalette).expect("the menu lists the palette");
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("app-menu", cx)
    })
    .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.within("popup-menu").click(ix, cx))
        .unwrap();
    frame(cx, s.win);
    assert!(present(cx, s.win, "command-palette"));
}

#[gpui_kit::test]
fn the_empty_tab_area_opens_the_palette(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let hinted = cx
        .update_window(s.win, |_, w, _| {
            w.within("tab-empty")
                .try_find(("empty-kbd", 3usize))
                .is_some()
        })
        .unwrap();
    assert!(hinted, "secondary-shift-p shows beside Command palette");
    cx.update_window(s.win, |_, w, cx| {
        w.within("tab-empty").click(("empty-action", 3usize), cx)
    })
    .unwrap();
    frame(cx, s.win);
    assert!(present(cx, s.win, "command-palette"));
}

#[gpui_kit::test]
fn the_palette_list_ends_on_a_whole_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    cx.update_window(s.win, |_, w, _| {
        let bottom = w.find("command-palette").bounds().bottom();
        let items = palette_items();
        let mut visible = 0;
        for ix in 0..items.len() {
            if let Some(row) = w.within("command-palette").try_find(index_path(&items, ix)) {
                let b = row.bounds();
                if b.top() < bottom - gpui_kit::px(1.) {
                    assert!(
                        b.bottom() <= bottom + gpui_kit::px(1.),
                        "row {ix} cut: {b:?} past {bottom:?}"
                    );
                    visible += 1;
                }
            }
        }
        assert!(visible >= 5, "only {visible} rows shown");
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_palette_toggles_the_theme(cx: &mut TestAppContext) {
    use apinata_app::settings::ThemeChoice;
    let col = two_requests();
    let s = started(cx, &col);
    let dark = |cx: &mut TestAppContext| {
        cx.update(|cx| gpui_kit::component::Theme::global(cx).mode.is_dark())
    };
    let before = dark(cx);
    open_palette(cx, &s);
    type_query(cx, &s, "toggle theme");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    cx.run_until_parked();
    assert!(!dialog_open(cx, &s));
    assert_ne!(dark(cx), before);
    let choice = cx.update(|cx| cx.global::<AppState>().settings.read(cx).get().theme);
    assert_eq!(
        choice,
        if before {
            ThemeChoice::Light
        } else {
            ThemeChoice::Dark
        }
    );
}

#[gpui_kit::test]
fn a_filtered_palette_list_ends_on_a_whole_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    for query in ["t", "o", "a", "s", "r", "l", "e"] {
        type_query(cx, &s, query);
        cx.update_window(s.win, |_, w, _| {
            let bottom = w.find("command-palette").bounds().bottom();
            let items = palette_items();
            let mut visible = 0;
            for ix in 0..items.len() {
                if let Some(row) = w.within("command-palette").try_find(index_path(&items, ix)) {
                    let b = row.bounds();
                    if b.top() < bottom - gpui_kit::px(1.) {
                        assert!(
                            b.bottom() <= bottom + gpui_kit::px(1.),
                            "query {query:?}: row {ix} cut: {b:?} past {bottom:?}"
                        );
                        visible += 1;
                    }
                }
            }
            assert!(visible >= 1, "query {query:?}: nothing shown");
        })
        .unwrap();
        cx.simulate_keystrokes(s.win, "backspace");
        frame(cx, s.win);
    }
}

// Rows found by a keyword count toward the list's height, so none is cut at its bottom edge.
#[gpui_kit::test]
fn a_keyword_matched_list_ends_on_a_whole_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    type_query(cx, &s, "environment");
    cx.update_window(s.win, |_, w, _| {
        let bottom = w.find("command-palette").bounds().bottom();
        let items = palette_items();
        let found_by_keyword = (0..items.len())
            .filter(|&ix| !items[ix].label.to_lowercase().contains("environment"))
            .filter_map(|ix| w.within("command-palette").try_find(index_path(&items, ix)))
            .count();
        assert!(found_by_keyword > 0, "a keyword match is listed");
        for ix in 0..items.len() {
            if let Some(row) = w.within("command-palette").try_find(index_path(&items, ix)) {
                let b = row.bounds();
                if b.top() < bottom - gpui_kit::px(1.) {
                    assert!(b.bottom() <= bottom + gpui_kit::px(1.), "row {ix} cut");
                }
            }
        }
    })
    .unwrap();
}

// Scrolls the palette list by `dy` px and returns where `row` lands.
fn scrolled(
    cx: &mut TestAppContext,
    s: &Started,
    row: gpui_kit::component::IndexPath,
    dy: f32,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    cx.update_window(s.win, |_, w, cx| {
        w.scroll(
            "command-palette",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(dy))),
            cx,
        );
        w.within("command-palette").find(row).bounds()
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_single_match_has_nothing_to_scroll(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    type_query(cx, &s, "toggle sidebar");
    let row = index_path(&palette_items(), ix_of(&ToggleSidebar));
    let before = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.within("command-palette").find(row).bounds()
        })
        .unwrap();
    // Nothing is scrolled away above the row, and below it only the kit's half-pixel
    // rounding of the list's edge remains.
    assert_eq!(scrolled(cx, &s, row, 100.), before, "scrolled up");
    let down = scrolled(cx, &s, row, -100.);
    assert!(
        before.top() - down.top() <= gpui_kit::px(0.5),
        "the list has nothing to scroll: {before:?} -> {down:?}"
    );
}

// One Escape closes the palette even with a query typed; the kit's own Cancel would only
// clear the query first.
#[gpui_kit::test]
fn escape_closes_the_palette_with_a_query_typed(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_palette(cx, &s);
    type_query(cx, &s, "toggle");
    assert!(dialog_open(cx, &s));
    cx.simulate_keystrokes(s.win, "escape");
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s), "one Escape closed the palette");
    assert!(!present(cx, s.win, "command-palette"));
}

// The palette names the one area a pane command works in, beside its key. Undo in sidebar
// is listed only once the tree has a step to undo.
#[gpui_kit::test]
fn a_pane_command_row_names_its_area(cx: &mut TestAppContext) {
    let (h, bin) = crate::sidebar_trash::shell_with_trash(cx);
    open_tab(cx, &h.ws, &h.root, "a.yml");
    frame(cx, h.win);
    crate::sidebar_trash::select_and_delete(cx, &h, "b.yml");
    assert_eq!(bin.len(), 1, "b went to the trash");
    cx.simulate_keystrokes(h.win, &key("shift-p"));
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| w.input("undo", cx))
        .unwrap();
    frame(cx, h.win);
    let pane = ix_of(&apinata_app::sidebar::UndoDelete);
    let global = ix_of(&apinata_app::keymap::UndoActive);
    cx.update_window(h.win, |_, w, _| {
        let palette = w.within("command-palette");
        assert!(palette.try_find(("palette-kbd", global)).is_some());
        assert!(palette.try_find(("palette-scope", global)).is_none());
        let scope = palette.find(("palette-scope", pane));
        assert_eq!(scope.label(), Some("Sidebar"));
    })
    .unwrap();
}

use apinata_app::palette::SwitchTab;

fn open_switcher(cx: &mut TestAppContext, s: &Started) {
    cx.update_window(s.win, |_, w, cx| w.dispatch_action(Box::new(SwitchTab), cx))
        .unwrap();
    frame(cx, s.win);
}

// The labels of one switcher group's shown rows, in display order.
fn switcher_rows(cx: &mut TestAppContext, s: &Started, group: &'static str) -> Vec<String> {
    cx.update_window(s.win, |_, w, _| {
        let switcher = w.within("tab-switcher");
        (0..16usize)
            .filter_map(|i| switcher.try_find((group, i)))
            .filter_map(|e| e.label().map(str::to_owned))
            .collect()
    })
    .unwrap()
}

fn close_tab(cx: &mut TestAppContext, s: &Started, id: apinata_app::tabs::TabId) {
    s.ws.update(cx, |w, cx| w.update_tabs(cx, |t| t.close(id)));
    frame(cx, s.win);
}

fn five_requests() -> tempfile::TempDir {
    let files: Vec<(String, String)> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|n| (format!("{n}.yml"), request(n, &format!("http://x/{n}"))))
        .collect();
    let mut tree: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    tree.extend(files.iter().map(|(f, b)| (f.as_str(), b.as_str())));
    write_tree(&tree)
}

// Open tabs come newest visit first, whatever their strip order, then the closed tabs newest
// first.
#[gpui_kit::test]
fn the_tab_switcher_lists_open_tabs_by_visit_then_closed_ones(cx: &mut TestAppContext) {
    let col = five_requests();
    let s = started(cx, &col);
    let d = open_tab(cx, &s.ws, &s.root, "d.yml");
    let e = open_tab(cx, &s.ws, &s.root, "e.yml");
    close_tab(cx, &s, d);
    close_tab(cx, &s, e);
    let c = open_tab(cx, &s.ws, &s.root, "c.yml");
    open_tab(cx, &s.ws, &s.root, "a.yml");
    open_tab(cx, &s.ws, &s.root, "b.yml");
    s.ws.update(cx, |w, cx| w.update_tabs(cx, |t| t.activate(c)));
    frame(cx, s.win);
    open_switcher(cx, &s);
    assert!(dialog_open(cx, &s));
    assert_eq!(switcher_rows(cx, &s, "tab-switch-open"), ["c", "b", "a"]);
    assert_eq!(switcher_rows(cx, &s, "tab-switch-closed"), ["e", "d"]);
}

#[gpui_kit::test]
fn the_tab_switcher_filters_by_name(cx: &mut TestAppContext) {
    let col = five_requests();
    let s = started(cx, &col);
    let d = open_tab(cx, &s.ws, &s.root, "d.yml");
    close_tab(cx, &s, d);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    open_tab(cx, &s.ws, &s.root, "b.yml");
    open_switcher(cx, &s);
    type_query(cx, &s, "a");
    assert_eq!(switcher_rows(cx, &s, "tab-switch-open"), ["a"]);
    assert!(switcher_rows(cx, &s, "tab-switch-closed").is_empty());
}

#[gpui_kit::test]
fn enter_in_the_tab_switcher_activates_an_open_tab(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let a = open_tab(cx, &s.ws, &s.root, "a.yml");
    open_tab(cx, &s.ws, &s.root, "b.yml");
    open_switcher(cx, &s);
    type_query(cx, &s, "a");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s));
    let active = s.ws.read_with(cx, |w, _| w.tabs().active().map(|e| e.id));
    assert_eq!(active, Some(a));
}

#[gpui_kit::test]
fn the_tab_switcher_reopens_a_closed_tab_and_drops_it_from_the_stack(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    let b = open_tab(cx, &s.ws, &s.root, "b.yml");
    close_tab(cx, &s, b);
    open_switcher(cx, &s);
    type_query(cx, &s, "b");
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
    assert!(!dialog_open(cx, &s));
    let (active, closed) = s.ws.read_with(cx, |w, _| {
        let active = (w.tabs().active())
            .and_then(|e| e.item())
            .map(|p| p.as_str().to_owned());
        (active, w.tabs().closed().len())
    });
    assert_eq!(active.as_deref(), Some("b.yml"));
    assert_eq!(closed, 0, "the reopened tab left the closed stack");
    open_switcher(cx, &s);
    assert!(switcher_rows(cx, &s, "tab-switch-closed").is_empty());
}

use apinata_app::keymap::ToggleConsole;
use apinata_app::palette::{RECENT_SECTION, split_recent};
use apinata_app::session::{RECENT_COMMANDS_LIMIT, Session};
use gpui_kit::component::IndexPath;

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn remember_command_puts_the_newest_first_without_duplicates() {
    let mut s = Session::default();
    s.remember_command("a.x");
    s.remember_command("b.y");
    s.remember_command("a.x");
    assert_eq!(s.recent_commands, ids(&["a.x", "b.y"]));
}

#[test]
fn remember_command_keeps_only_the_newest_few() {
    let mut s = Session::default();
    for i in 0..RECENT_COMMANDS_LIMIT + 2 {
        s.remember_command(&format!("c.{i}"));
    }
    assert_eq!(s.recent_commands.len(), RECENT_COMMANDS_LIMIT);
    let newest = format!("c.{}", RECENT_COMMANDS_LIMIT + 1);
    assert_eq!(s.recent_commands[0], newest);
}

#[test]
fn recent_commands_of_an_unknown_shape_load_empty() {
    let s: Session = serde_json::from_str(r#"{"recent_commands": 3, "open": ["/c"]}"#)
        .expect("the session loads");
    assert!(s.recent_commands.is_empty());
    assert_eq!(s.open, [std::path::Path::new("/c")]);
}

#[test]
fn a_recent_command_leaves_its_home_group() {
    let recent = ids(&[
        "view.toggle_console",
        "no.such_command",
        "view.toggle_sidebar",
    ]);
    let (first, rest) = split_recent(palette_items(), &recent);
    let firsts: Vec<&str> = first.iter().map(|e| e.id).collect();
    assert_eq!(firsts, ["view.toggle_console", "view.toggle_sidebar"]);
    assert!(rest.iter().all(|e| !firsts.contains(&e.id)));
    assert_eq!(rest.len() + 2, palette_items().len());
}

fn confirm_query(cx: &mut TestAppContext, s: &Started, query: &str) {
    open_palette(cx, s);
    type_query(cx, s, query);
    cx.simulate_keystrokes(s.win, "enter");
    frame(cx, s.win);
}

fn recent_commands(cx: &mut TestAppContext, s: &Started) -> Vec<String> {
    s.ws.read_with(cx, |w, cx| {
        w.session().read(cx).get().recent_commands.clone()
    })
}

// Whether the key hint of `action`'s row sits inside the Recently used row `row`.
fn in_recent_row(cx: &mut TestAppContext, s: &Started, row: usize, action: &dyn Action) -> bool {
    let ix = ix_of(action);
    cx.update_window(s.win, |_, w, _| {
        let palette = w.within("command-palette");
        let Some(row) = palette.try_find(IndexPath::new(row).section(RECENT_SECTION)) else {
            return false;
        };
        let (row, hint) = (row.bounds(), palette.find(("palette-kbd", ix)).bounds());
        row.top() <= hint.top() && hint.bottom() <= row.bottom()
    })
    .unwrap()
}

#[gpui_kit::test]
fn confirmed_commands_lead_the_palette_newest_first(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    confirm_query(cx, &s, "toggle sidebar");
    confirm_query(cx, &s, "toggle console");
    assert_eq!(
        recent_commands(cx, &s),
        ids(&["view.toggle_console", "view.toggle_sidebar"])
    );
    open_palette(cx, &s);
    assert!(in_recent_row(cx, &s, 0, &ToggleConsole), "console first");
    assert!(in_recent_row(cx, &s, 1, &ToggleSidebar), "sidebar second");
}

// The kit keeps model order, so a recent match comes before every other match of the query.
#[gpui_kit::test]
fn a_recent_command_comes_first_among_matches(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    confirm_query(cx, &s, "toggle console");
    open_palette(cx, &s);
    type_query(cx, &s, "toggle");
    let (console, sidebar) = (ix_of(&ToggleConsole), ix_of(&ToggleSidebar));
    cx.update_window(s.win, |_, w, _| {
        let palette = w.within("command-palette");
        let top = |ix: usize| palette.find(("palette-kbd", ix)).bounds().top();
        assert!(top(console) < top(sidebar), "the recent console row leads");
    })
    .unwrap();
}

// The list is saved in session.json, so a fresh start shows it.
#[gpui_kit::test]
fn recent_commands_survive_a_restart(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started_with_saved_session(cx, &col, |session| {
        session.recent_commands = ids(&["view.toggle_sidebar"]);
    });
    open_palette(cx, &s);
    assert!(in_recent_row(cx, &s, 0, &ToggleSidebar));
}

// A recent command with nothing to do now is not shown, yet stays remembered.
#[gpui_kit::test]
fn a_recent_command_that_does_not_apply_is_hidden(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started_with_saved_session(cx, &col, |session| {
        session.recent_commands = ids(&["tabs.close", "view.toggle_sidebar"]);
    });
    open_palette(cx, &s);
    assert!(
        in_recent_row(cx, &s, 0, &ToggleSidebar),
        "Close tab is skipped"
    );
    let second = cx
        .update_window(s.win, |_, w, _| {
            (w.within("command-palette"))
                .try_find(IndexPath::new(1).section(RECENT_SECTION))
                .is_some()
        })
        .unwrap();
    assert!(!second, "no tab is open, so Close tab is not listed");
    assert_eq!(
        recent_commands(cx, &s),
        ids(&["tabs.close", "view.toggle_sidebar"])
    );
}
