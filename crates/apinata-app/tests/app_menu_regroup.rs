//! The app menu is short enough for a small window: families fold into submenus, and the
//! commands that left it keep a control on screen and their place in the palette.

use crate::git_support::{Sandbox, write};
use crate::support::*;

use apinata_app::app_menu::{APP_MENU_REASON_TIP, app_menu_items, app_menu_rows};
use apinata_app::commands::registry;
use apinata_app::sidebar::model::NodeKind;
use apinata_core::RequestKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext, VisualTestContext, px, size};

const NEW_REQUEST: &str = "New request";
const IMPORT: &str = "Import";
const HELP: &str = "Help";
const KINDS: [&str; 6] = ["HTTP", "GraphQL", "WebSocket", "Socket.IO", "gRPC", "MCP"];

// Every command the flat menu held before it was regrouped.
const OLD_MENU: [&str; 36] = [
    "collection.open",
    "collection.open_recent",
    "collection.close",
    "collection.new",
    "collection.import",
    "collection.import_curl",
    "collection.export",
    "collection.export_keep_scripts",
    "collection.export_openapi",
    "collection.export_html",
    "collection.run",
    "collection.settings",
    "collection.clone",
    "collection.switch_branch",
    "collection.show_changes",
    "collection.new_request",
    "collection.new_graphql_request",
    "collection.new_mcp_request",
    "collection.new_grpc_request",
    "collection.new_websocket_request",
    "collection.new_socketio_request",
    "request.save",
    "request.save_all",
    "request.generate_code",
    "environment.open",
    "environment.manage_globals",
    "environment.import",
    "environment.cookies",
    "environment.runtime_variables",
    "view.history",
    "view.preferences",
    "view.check_for_updates",
    "view.command_palette",
    "view.open_logs_folder",
    "view.copy_diagnostic_info",
    "view.about",
];

// Where a moved-out control is drawn: in the title bar, in the environment picker's open
// menu, in the branch dialog the title bar's git chevron opens, or in the active request's bar.
#[derive(Clone, Copy, Debug)]
enum Place {
    TitleBar,
    EnvPicker,
    BranchDialog,
    RequestBar,
}

// The commands that left the menu, each with the control that still offers it by mouse.
const MOVED_OUT: [(&str, &str, Place); 5] = [
    ("environment.open", "env-manage", Place::EnvPicker),
    (
        "environment.manage_globals",
        "global-env-manage",
        Place::EnvPicker,
    ),
    (
        "collection.switch_branch",
        "git-branch-chevron",
        Place::TitleBar,
    ),
    (
        "collection.show_changes",
        "branch-open-changes",
        Place::BranchDialog,
    ),
    (
        "request.generate_code",
        "generate-code-button",
        Place::RequestBar,
    ),
];

fn open_app_menu(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.within("title-bar").click("app-menu", cx)
    })
    .unwrap();
    frame(cx, win);
}

fn open_row_menu(cx: &mut TestAppContext, win: AnyWindowHandle, path: &str) {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.right_click(row(path), cx)
    })
    .unwrap();
    frame(cx, win);
}

// The open submenu's rows, after drawing a frame; empty when none is open.
fn sub_rows(cx: &mut TestAppContext, win: AnyWindowHandle) -> Vec<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        submenu_labels(w)
    })
    .unwrap()
}

// Clicks the open menu's `top` row and returns the rows of the submenu it opens.
fn open_sub(cx: &mut TestAppContext, win: AnyWindowHandle, top: &str) -> Vec<String> {
    click_menu(cx, win, top);
    sub_rows(cx, win)
}

fn click_sub(cx: &mut TestAppContext, win: AnyWindowHandle, label: &str) {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let ix = submenu_index(w, label).unwrap_or_else(|| panic!("{label:?} is in the submenu"));
        w.within("submenu").click(ix, cx)
    })
    .unwrap();
    cx.run_until_parked();
}

fn escape(cx: &mut TestAppContext, win: AnyWindowHandle) {
    for _ in 0..2 {
        cx.simulate_keystrokes(win, "escape");
        cx.run_until_parked();
        frame(cx, win);
    }
}

fn press(cx: &mut TestAppContext, win: AnyWindowHandle, key: &str) {
    cx.simulate_keystrokes(win, key);
    cx.run_until_parked();
    frame(cx, win);
}

// Presses Down until the submenu that starts with `first` shows, so its parent row is selected.
fn down_to_submenu(cx: &mut TestAppContext, win: AnyWindowHandle, first: &str) {
    for _ in 0..30 {
        press(cx, win, "down");
        if sub_rows(cx, win).first().map(String::as_str) == Some(first) {
            return;
        }
    }
    panic!("Down never reached the submenu that starts with {first:?}");
}

// The arrow keys that enter and leave the open submenu: it opens on the side with room, and
// the key towards it enters.
fn submenu_keys(cx: &mut TestAppContext, win: AnyWindowHandle) -> (&'static str, &'static str) {
    let left = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let menu = top_menu(w).expect("the menu is open").bounds();
            w.find("submenu").bounds().center().x < menu.center().x
        })
        .unwrap();
    if left {
        ("left", "right")
    } else {
        ("right", "left")
    }
}

// The key hints painted at the right end of the open submenu's row `label`.
fn sub_row_keys(cx: &mut TestAppContext, win: AnyWindowHandle, label: &str) -> Vec<String> {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let ix = submenu_index(w, label).expect("in the submenu");
        let row = w.within("submenu").find(ix).bounds();
        gpui_kit::base::test_support::texts(w)
            .into_iter()
            .filter(|t| row.contains(&t.bounds().center()) && t.bounds().origin.x > row.center().x)
            .map(|t| t.text().to_owned())
            .collect()
    })
    .unwrap()
}

fn menu_ids() -> Vec<&'static str> {
    let cmds = registry();
    app_menu_items()
        .iter()
        .map(|(label, _)| cmds.iter().find(|c| c.label == *label).expect(label).id)
        .collect()
}

#[test]
fn the_app_menu_is_eighteen_rows_in_four_groups() {
    assert_eq!(
        app_menu_rows(),
        [
            vec![
                "Open collection…",
                "Open recent",
                "Clone repository…",
                "New collection…",
                IMPORT,
                "Export collection",
                "Run collection",
                "Collection settings",
                "Close collection",
            ],
            vec![NEW_REQUEST, "Save", "Save all"],
            vec!["Cookies…", "Runtime variables…", "History…"],
            vec!["Preferences…", "Command palette…", HELP],
        ]
    );
}

#[gpui_kit::test]
fn each_submenu_lists_its_rows_in_order(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    for (top, want) in [
        (IMPORT, vec!["Collection…", "curl command…", "Environment…"]),
        (
            "Export collection",
            vec![
                "Export collection to Postman, converting scripts…",
                "Export collection to Postman, keeping scripts as written…",
                "Export collection to OpenAPI…",
                "Export collection to HTML documentation…",
            ],
        ),
        (NEW_REQUEST, KINDS.to_vec()),
        (
            HELP,
            vec![
                "Check for updates",
                "Open logs folder",
                "Copy diagnostic info",
                "About Apinata",
            ],
        ),
    ] {
        open_app_menu(cx, s.win);
        assert_eq!(open_sub(cx, s.win, top), want, "{top}");
        escape(cx, s.win);
    }
}

// A submenu's parent row has no room for a key, so New request's shows on HTTP inside.
#[gpui_kit::test]
fn the_new_request_key_shows_on_http_inside_the_submenu(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_app_menu(cx, s.win);
    open_sub(cx, s.win, NEW_REQUEST);
    let keys = sub_row_keys(cx, s.win, "HTTP").join("");
    assert!(keys.to_lowercase().contains('n'), "{keys:?}");
    assert!(sub_row_keys(cx, s.win, "GraphQL").is_empty());
}

#[test]
fn every_old_menu_command_is_still_in_the_menu_or_moved_out() {
    let now = menu_ids();
    let cmds = registry();
    for id in OLD_MENU {
        let moved = MOVED_OUT.iter().any(|(m, ..)| *m == id);
        assert!(
            now.contains(&id) != moved,
            "{id}: in the menu {}, moved out {moved}",
            now.contains(&id)
        );
    }
    for id in &now {
        assert!(OLD_MENU.contains(id), "{id} is new to the menu");
    }
    for (id, ..) in MOVED_OUT {
        let c = cmds.iter().find(|c| c.id == id).expect(id);
        assert!(c.in_palette, "{id} stays in the palette");
    }
}

// In a repository with a change and a request open, each moved-out command has its control.
#[gpui_kit::test]
fn each_moved_out_command_keeps_a_control_on_screen(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let sb = Sandbox::new();
    let col = crate::h::committed(
        &sb,
        &[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", "http://127.0.0.1:9/a")),
        ],
    );
    write(col.path(), "a.yml", &request("a", "http://127.0.0.1:9/b"));
    let s = started(cx, &col);
    let options = sb.options();
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    let root = s.root.clone();
    wait_for(cx, "the first git status", |cx| {
        s.ws.read_with(cx, |w, _| w.git_changes(&root).is_some())
    });
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    for (id, control, place) in MOVED_OUT {
        let found = match place {
            Place::TitleBar => cx.update_window(s.win, |_, w, cx| {
                w.render_frame(cx);
                w.within("title-bar").try_find(control).is_some()
            }),
            Place::RequestBar => cx.update_window(s.win, |_, w, cx| {
                w.render_frame(cx);
                w.try_find(control).is_some()
            }),
            Place::BranchDialog => {
                cx.update_window(s.win, |_, w, cx| {
                    w.render_frame(cx);
                    w.within("title-bar").click("git-branch-chevron", cx)
                })
                .unwrap();
                frame(cx, s.win);
                let found = cx.update_window(s.win, |_, w, cx| {
                    w.render_frame(cx);
                    w.try_find(control).is_some()
                });
                escape(cx, s.win);
                found
            }
            Place::EnvPicker => {
                cx.update_window(s.win, |_, w, cx| {
                    w.render_frame(cx);
                    w.within("title-bar").click("env-select", cx)
                })
                .unwrap();
                frame(cx, s.win);
                let found = cx.update_window(s.win, |_, w, cx| {
                    w.render_frame(cx);
                    w.within("popup-menu").try_find(control).is_some()
                });
                escape(cx, s.win);
                found
            }
        }
        .unwrap();
        assert!(found, "{id}: {control} is drawn ({place:?})");
    }
}

// At 1280 by 500 and 100 percent zoom the whole menu shows: nothing is cut, so nothing scrolls.
#[gpui_kit::test]
fn the_app_menu_fits_a_500_px_window_without_scrolling(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1280.), px(500.)));
    frame(cx, s.win);
    open_app_menu(cx, s.win);
    let groups = app_menu_rows();
    let rows = groups.iter().map(Vec::len).sum::<usize>() + groups.len() - 1;
    assert_eq!(rows, 21, "18 rows and 3 separators");
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let menu = w.find("popup-menu").bounds();
        assert!(
            menu.top() >= px(0.) && menu.bottom() <= px(500.),
            "{menu:?}"
        );
        assert!(
            w.within("popup-menu").try_find(rows).is_none(),
            "no row past {rows}"
        );
        for ix in 0..rows {
            let row = w.within("popup-menu").find(ix);
            assert!(row.visible(), "row {ix} shows");
            let row = row.bounds();
            assert!(
                row.top() >= menu.top() && row.bottom() <= menu.bottom(),
                "row {ix} {row:?} is inside {menu:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_keyboard_opens_a_graphql_draft_from_the_submenu(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let before = tab_names(cx, &s.ws);
    open_app_menu(cx, s.win);
    down_to_submenu(cx, s.win, "HTTP");
    let (enter, _) = submenu_keys(cx, s.win);
    press(cx, s.win, enter);
    press(cx, s.win, "down");
    press(cx, s.win, "enter");
    assert!(
        !present(cx, s.win, "popup-menu"),
        "choosing closes the menu"
    );
    let tabs = tab_names(cx, &s.ws);
    let new: Vec<&String> = tabs.iter().filter(|t| !before.contains(t)).collect();
    let [draft] = new.as_slice() else {
        panic!("{tabs:?}")
    };
    let view = view_of(cx, &s.ws, &s.root, draft);
    assert!(view.draft);
    assert_eq!(view.kind, RequestKind::Graphql);
}

#[gpui_kit::test]
fn the_keyboard_imports_a_collection_from_the_submenu(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let col = two_requests();
    let s = started(cx, &col);
    let dialog = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    };
    open_app_menu(cx, s.win);
    down_to_submenu(cx, s.win, "Collection…");
    let (enter, _) = submenu_keys(cx, s.win);
    press(cx, s.win, enter);
    assert!(!dialog(cx), "entering the submenu runs nothing");
    press(cx, s.win, "enter");
    assert!(dialog(cx), "Import collection opens its dialog");
    assert!(sub_rows(cx, s.win).is_empty(), "choosing closes the menu");
}

#[gpui_kit::test]
fn the_keyboard_opens_about_from_the_help_submenu(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_app_menu(cx, s.win);
    // The test build has no update source, so the greyed first row is stepped over.
    down_to_submenu(cx, s.win, "Check for updates");
    let (enter, _) = submenu_keys(cx, s.win);
    press(cx, s.win, enter);
    press(cx, s.win, "down");
    press(cx, s.win, "down");
    press(cx, s.win, "enter");
    assert!(present(cx, s.win, "about-dialog"));
}

// The key away from a submenu leaves it: the next Down moves on in the menu and closes it.
#[gpui_kit::test]
fn the_key_away_from_a_submenu_leaves_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let before = tab_names(cx, &s.ws);
    open_app_menu(cx, s.win);
    down_to_submenu(cx, s.win, "HTTP");
    let (enter, leave) = submenu_keys(cx, s.win);
    press(cx, s.win, enter);
    press(cx, s.win, leave);
    press(cx, s.win, "down");
    assert!(sub_rows(cx, s.win).is_empty(), "the submenu closed");
    assert!(present(cx, s.win, "popup-menu"), "the menu stays open");
    assert_eq!(tab_names(cx, &s.ws), before, "nothing was created");
}

// The reason a greyed submenu row gives on hover, and whether its tip keeps off the submenu.
fn sub_row_reason(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    top: &str,
    label: &'static str,
) -> Option<String> {
    open_app_menu(cx, win);
    open_sub(cx, win, top);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.within("submenu").hover(label, cx)
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    frame(cx, win);
    let tip = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            let tip = w.try_find(APP_MENU_REASON_TIP)?;
            let (text, tip) = (tip.label().map(str::to_owned), tip.bounds());
            let sub = w.find("submenu").bounds();
            assert!(!tip.intersects(&sub), "{tip:?} covers the submenu {sub:?}");
            text
        })
        .unwrap();
    escape(cx, win);
    tip
}

// The test build has no update source.
#[gpui_kit::test]
fn a_greyed_help_row_says_why_on_hover(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    assert_eq!(
        sub_row_reason(cx, s.win, HELP, "Check for updates").as_deref(),
        Some("Update checks are not configured for this build")
    );
}

// Import environment acts on the scratch pad too, so its row is never greyed: with a scratch
// request open it asks for files.
#[gpui_kit::test]
fn import_environment_in_the_submenu_acts_on_the_scratch(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    s.ws.update(cx, |w, cx| w.new_scratch_request(cx));
    cx.run_until_parked();
    frame(cx, s.win);
    open_app_menu(cx, s.win);
    assert!(open_sub(cx, s.win, IMPORT).contains(&"Environment…".to_owned()));
    click_sub(cx, s.win, "Environment…");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_collection_and_folder_menus_fold_the_new_requests(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    for path in ["", "users"] {
        open_row_menu(cx, h.win, path);
        let rows = cx.update_window(h.win, |_, w, _| menu_labels(w)).unwrap();
        assert_eq!(
            rows[..3],
            [
                Some(NEW_REQUEST.to_owned()),
                Some("New folder".to_owned()),
                None
            ],
            "{path:?}"
        );
        assert!(
            !rows.contains(&Some("New GraphQL request".to_owned())),
            "{rows:?}"
        );
        assert_eq!(open_sub(cx, h.win, NEW_REQUEST), KINDS, "{path:?}");
        escape(cx, h.win);
    }
}

#[gpui_kit::test]
fn each_kind_in_a_row_menu_creates_its_draft_in_that_folder(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let kinds = [
        RequestKind::Http,
        RequestKind::Graphql,
        RequestKind::Websocket,
        RequestKind::SocketIo,
        RequestKind::Grpc,
        RequestKind::Mcp,
    ];
    for (path, node) in [("", NodeKind::Collection), ("users", NodeKind::Folder)] {
        for (label, kind) in KINDS.iter().zip(kinds) {
            let before = tab_names(cx, &h.ws);
            open_row_menu(cx, h.win, path);
            open_sub(cx, h.win, NEW_REQUEST);
            click_sub(cx, h.win, label);
            frame(cx, h.win);
            let tabs = tab_names(cx, &h.ws);
            let new: Vec<&String> = tabs.iter().filter(|t| !before.contains(t)).collect();
            let [draft] = new.as_slice() else {
                panic!("{node:?} {label}: {tabs:?}")
            };
            assert_eq!(ip(draft).parent(), Some(ip(path)), "{node:?} {label}");
            let view = view_of(cx, &h.ws, &h.root, draft);
            assert!(view.draft, "{node:?} {label}");
            assert_eq!(view.kind, kind, "{node:?} {label}");
        }
    }
}
