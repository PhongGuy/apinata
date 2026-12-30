//! The New and Import menus at the sidebar's top: how the two buttons fit the row, where each
//! menu row lands, which rows grey out and where the focus goes.

use crate::support;

use apinata_app::app_menu::{APP_MENU_REASON_TIP, NO_COLLECTION_TIP};
use apinata_app::sidebar::menu::NEW_FOLDER_NAME;
use apinata_app::sidebar::{IMPORT_TIP, NEW_TIP};
use apinata_app::style::{SIDEBAR_WIDTH, STRIP_ALLOWANCE, at_zoom, sidebar_min_at};
use apinata_core::{ItemPath, RequestKind};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size,
};
use support::*;

const ROW: [&str; 4] = [
    "sidebar-new",
    "sidebar-import",
    "sidebar-collapse-all",
    "sidebar-expand-all",
];

// A sidebar alone in a window at `zoom`; see `lay_out` for its width.
fn zoomed(cx: &mut TestAppContext, zoom: f32) -> SidebarHarness {
    let h = open_sidebar(cx);
    let settings = apinata_app::settings::Settings {
        zoom,
        ..Default::default()
    };
    cx.update_window(h.win, |_, w, cx| {
        apinata_app::theme::apply(&settings, w, cx);
        w.set_rem_size(apinata_app::zoom::ui_font_size(zoom));
    })
    .unwrap();
    cx.run_until_parked();
    h
}

// The left and right edge of each button of the row in a sidebar `width` wide, and whether New
// and Import show their names.
fn lay_out(cx: &mut TestAppContext, h: &SidebarHarness, width: Pixels) -> ([(f32, f32); 4], bool) {
    VisualTestContext::from_window(h.win, cx).simulate_resize(size(width, px(700.)));
    for _ in 0..3 {
        frame(cx, h.win);
    }
    let boxes = ROW.map(|id| bounds_of(cx, h.win, id));
    let named = [0, 1].map(|ix| boxes[ix].size.width > boxes[ix].size.height * 1.3);
    assert_eq!(named[0], named[1], "both or neither: {boxes:?}");
    (boxes.map(|b| (b.left().into(), b.right().into())), named[0])
}

fn default_panel(zoom: f32) -> Pixels {
    (at_zoom(SIDEBAR_WIDTH, zoom) - at_zoom(STRIP_ALLOWANCE, zoom)).max(sidebar_min_at(zoom))
}

#[gpui_kit::test]
fn the_buttons_show_names_at_the_default_width_and_icons_at_the_minimum(cx: &mut TestAppContext) {
    for zoom in [1., 1.5, 2.] {
        let h = zoomed(cx, zoom);
        let (at, named) = lay_out(cx, &h, default_panel(zoom));
        println!("{zoom}: default {:?} {at:?}", default_panel(zoom));
        assert!(named, "{zoom}: {at:?}");
        let (at, named) = lay_out(cx, &h, sidebar_min_at(zoom));
        println!("{zoom}: minimum {:?} {at:?}", sidebar_min_at(zoom));
        assert!(!named, "{zoom}: {at:?}");
        let (_, named) = lay_out(cx, &h, default_panel(zoom));
        assert!(named, "{zoom}: the names come back");
    }
}

#[gpui_kit::test]
fn the_buttons_never_overlap_or_leave_the_row(cx: &mut TestAppContext) {
    let mut bad = Vec::new();
    for zoom in [0.5, 1., 2.] {
        let h = zoomed(cx, zoom);
        let mut width = sidebar_min_at(zoom) - px(20.);
        while width <= at_zoom(SIDEBAR_WIDTH, zoom) + px(20.) {
            let (at, named) = lay_out(cx, &h, width);
            let apart = at.windows(2).all(|w| w[0].1 <= w[1].0 + 0.5);
            if !apart || at[3].1 > f32::from(width) + 0.5 {
                bad.push(format!("z={zoom} w={width:?} named={named}: {at:?}"));
            }
            width += px(3.);
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[gpui_kit::test]
fn both_buttons_keep_their_name_and_tooltip_as_icons(cx: &mut TestAppContext) {
    let h = zoomed(cx, 1.);
    for width in [sidebar_min_at(1.), default_panel(1.)] {
        lay_out(cx, &h, width);
        for (id, tip) in [("sidebar-new", NEW_TIP), ("sidebar-import", IMPORT_TIP)] {
            let label = cx
                .update_window(h.win, |_, w, _| w.find(id).label().map(str::to_owned))
                .unwrap();
            assert_eq!(label.as_deref(), Some(tip), "{id} at {width:?}");
        }
    }
}

fn in_folder() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/a")),
        ("f/folder.yml", &folder("f")),
        ("f/r.yml", &request("r", "http://x/r")),
    ])
}

fn select(cx: &mut TestAppContext, s: &Started, path: &str) {
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    cx.update_window(s.win, |_, w, cx| {
        sidebar.update(cx, |v, cx| {
            v.expand_all(&apinata_app::sidebar::ExpandAll, w, cx)
        })
    })
    .unwrap();
    frame(cx, s.win);
    let tree = sidebar.read_with(cx, |v, _| v.tree().clone());
    tree.update(cx, |t, cx| {
        let ix = t.index_of(&row(path));
        assert!(ix.is_some(), "{path} is a row");
        t.set_selected_index(ix, cx)
    });
    frame(cx, s.win);
}

// Opens the menu of button `id` with the mouse.
fn open_menu(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    platform_click(cx, s.win, id);
    frame(cx, s.win);
    assert!(present(cx, s.win, "popup-menu"), "{id} opens a menu");
}

fn choose(cx: &mut TestAppContext, s: &Started, id: &'static str, label: &str) {
    open_menu(cx, s, id);
    click_menu(cx, s.win, label);
    frame(cx, s.win);
}

fn labels(cx: &mut TestAppContext, s: &Started) -> Vec<Option<String>> {
    cx.update_window(s.win, |_, w, _| menu_labels(w)).unwrap()
}

#[gpui_kit::test]
fn the_menus_list_what_can_be_made_and_imported(cx: &mut TestAppContext) {
    let col = in_folder();
    let s = started(cx, &col);
    let some = |s: &str| Some(s.to_owned());
    open_menu(cx, &s, "sidebar-new");
    assert_eq!(
        labels(cx, &s),
        [
            some("HTTP"),
            some("GraphQL"),
            some("WebSocket"),
            some("Socket.IO"),
            some("gRPC"),
            some("MCP"),
            None,
            some("Folder"),
            some("Collection…"),
        ]
    );
    let keys = cx
        .update_window(s.win, |_, w, _| menu_row_keys(w, "HTTP"))
        .unwrap();
    assert!(!keys.is_empty(), "HTTP shows its key");
    platform_press(cx, s.win, "escape");
    frame(cx, s.win);
    open_menu(cx, &s, "sidebar-import");
    assert_eq!(
        labels(cx, &s),
        [
            some("Collection…"),
            some("curl command…"),
            some("Environment…"),
        ]
    );
}

#[gpui_kit::test]
fn each_kind_lands_in_the_selected_folder(cx: &mut TestAppContext) {
    let col = in_folder();
    let s = started(cx, &col);
    for (label, kind) in [
        ("HTTP", RequestKind::Http),
        ("GraphQL", RequestKind::Graphql),
        ("WebSocket", RequestKind::Websocket),
        ("Socket.IO", RequestKind::SocketIo),
        ("gRPC", RequestKind::Grpc),
        ("MCP", RequestKind::Mcp),
    ] {
        select(cx, &s, "f");
        choose(cx, &s, "sidebar-new", label);
        let (root, item) = active_draft(cx, &s.ws);
        assert_eq!((root, item.parent()), (s.root.clone(), Some(ip("f"))));
        let made = s.ws.read_with(cx, |w, cx| {
            w.snapshot(&s.root, cx).unwrap().content.requests[&item].kind
        });
        assert_eq!(made, kind, "{label}");
    }
}

#[gpui_kit::test]
fn a_selected_request_names_its_folder_and_no_selection_the_root(cx: &mut TestAppContext) {
    let col = in_folder();
    let s = started(cx, &col);
    choose(cx, &s, "sidebar-new", "HTTP");
    let (root, item) = active_draft(cx, &s.ws);
    assert_eq!(
        (root, item.parent()),
        (s.root.clone(), Some(ItemPath::root())),
        "nothing selected"
    );
    select(cx, &s, "f/r.yml");
    choose(cx, &s, "sidebar-new", "HTTP");
    let (_, item) = active_draft(cx, &s.ws);
    assert_eq!(item.parent(), Some(ip("f")), "a request in f selected");
}

#[gpui_kit::test]
fn a_new_folder_lands_in_the_selected_one_and_asks_its_name(cx: &mut TestAppContext) {
    let col = in_folder();
    let s = started(cx, &col);
    select(cx, &s, "f/r.yml");
    choose(cx, &s, "sidebar-new", "Folder");
    wait_real(cx, |_| s.root.join("f").join(NEW_FOLDER_NAME).is_dir());
    for _ in 0..3 {
        frame(cx, s.win);
    }
    cx.update_window(s.win, |_, w, cx| w.input("mine", cx))
        .unwrap();
    platform_press(cx, s.win, "enter");
    wait_real(cx, |_| s.root.join("f/mine").is_dir());
}

fn dialog(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

#[gpui_kit::test]
fn the_dialog_rows_open_their_dialogs(cx: &mut TestAppContext) {
    let col = in_folder();
    let s = started(cx, &col);
    for (id, label, shows) in [
        ("sidebar-new", "Collection…", "new-collection-name"),
        ("sidebar-import", "Collection…", "import-link-dialog"),
        ("sidebar-import", "curl command…", "import-curl-dialog"),
    ] {
        choose(cx, &s, id, label);
        assert!(present(cx, s.win, shows), "{id} {label} opens {shows}");
        cx.update_window(s.win, |_, w, cx| w.close_dialog(cx))
            .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        frame(cx, s.win);
        assert!(!dialog(cx, &s));
    }
    choose(cx, &s, "sidebar-import", "Environment…");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
}

// The reason the greyed row `label` of the open menu gives on hover.
fn reason(cx: &mut TestAppContext, s: &Started, label: &'static str) -> Option<String> {
    let to = bounds_of(cx, s.win, label).center();
    VisualTestContext::from_window(s.win, cx).simulate_mouse_move(to, None, Modifiers::default());
    for _ in 0..3 {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        frame(cx, s.win);
    }
    cx.update_window(s.win, |_, w, _| {
        w.try_find(APP_MENU_REASON_TIP)?.label().map(str::to_owned)
    })
    .unwrap()
}

#[gpui_kit::test]
fn with_nothing_open_the_rows_without_a_place_say_why(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1280.), px(800.)));
    frame(cx, s.win);
    for (id, off) in [
        ("sidebar-new", "Folder"),
        ("sidebar-import", "Environment…"),
    ] {
        let disabled = cx
            .update_window(s.win, |_, w, _| w.find(id).disabled())
            .unwrap();
        assert_ne!(disabled, Some(true), "{id} works with nothing open");
        open_menu(cx, &s, id);
        assert_eq!(reason(cx, &s, off).as_deref(), Some(NO_COLLECTION_TIP));
        platform_press(cx, s.win, "escape");
        frame(cx, s.win);
    }
    choose(cx, &s, "sidebar-new", "GraphQL");
    let (root, item) = active_draft(cx, &s.ws);
    let scratch = s.ws.read_with(cx, |w, _| w.is_scratch(&root));
    assert!(scratch, "{root:?}");
    let kind = s.ws.read_with(cx, |w, cx| {
        w.snapshot(&root, cx).unwrap().content.requests[&item].kind
    });
    assert_eq!(kind, RequestKind::Graphql);
}

#[gpui_kit::test]
fn curl_opens_with_nothing_open(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    choose(cx, &s, "sidebar-import", "curl command…");
    assert!(present(cx, s.win, "import-curl-dialog"));
}

fn ready(cx: &mut TestAppContext) -> (tempfile::TempDir, Started) {
    let col = in_folder();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    (col, s)
}

#[gpui_kit::test]
fn escape_returns_the_focus_to_where_it_was(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    for id in ["sidebar-new", "sidebar-import"] {
        platform_click(cx, s.win, "url");
        assert!(holds_focus(cx, s.win, "url"));
        open_menu(cx, &s, id);
        platform_press(cx, s.win, "escape");
        for _ in 0..3 {
            frame(cx, s.win);
        }
        assert!(!present(cx, s.win, "popup-menu"));
        assert!(holds_focus(cx, s.win, "url"), "{id} opened by mouse");
        for open in ["enter", "space"] {
            tab_to(cx, s.win, id);
            platform_press(cx, s.win, open);
            frame(cx, s.win);
            assert!(present(cx, s.win, "popup-menu"), "{open} opens {id}");
            platform_press(cx, s.win, "escape");
            for _ in 0..3 {
                frame(cx, s.win);
            }
            assert!(holds_focus(cx, s.win, id), "{id} opened by {open}");
        }
    }
}

#[gpui_kit::test]
fn tab_goes_from_new_through_import_and_the_filter_to_the_tree(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    let filter = sidebar.read_with(cx, |v, _| v.filter().clone());
    let on_filter = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| filter.focus_handle(cx).is_focused(w))
            .unwrap()
    };
    tab_to(cx, s.win, "sidebar-new");
    platform_press(cx, s.win, "tab");
    assert!(holds_focus(cx, s.win, "sidebar-import"));
    platform_press(cx, s.win, "tab");
    assert!(on_filter(cx));
    platform_press(cx, s.win, "tab");
    let in_tree = cx
        .update_window(s.win, |_, w, cx| {
            let tree = sidebar.read(cx).tree().clone();
            tree.focus_handle(cx).contains_focused(w, cx)
        })
        .unwrap();
    assert!(in_tree, "past the two buttons without a stop");
}

// The buttons stand outside the filter's keys: Escape there clears no filter and Down stays.
#[gpui_kit::test]
fn a_key_on_a_button_leaves_the_filter_alone(cx: &mut TestAppContext) {
    let (_col, s) = ready(cx);
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    let filter = sidebar.read_with(cx, |v, _| v.filter().clone());
    cx.update_window(s.win, |_, w, cx| {
        filter.update(cx, |i, cx| i.set_value("a", w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    tab_to(cx, s.win, "sidebar-new");
    for k in ["escape", "down"] {
        platform_press(cx, s.win, k);
        assert_eq!(filter.read_with(cx, |i, _| i.value().to_string()), "a");
        assert!(holds_focus(cx, s.win, "sidebar-new"), "{k}");
    }
}

// Hiding the sidebar takes an open menu with it, unannounced. The record of what held the focus
// goes on from there, so the app menu later returns it to where it was, not to the old place.
#[gpui_kit::test]
fn a_menu_hidden_with_the_sidebar_leaves_no_old_focus_behind(cx: &mut TestAppContext) {
    for id in ["sidebar-new", "sidebar-import"] {
        let (_col, s) = ready(cx);
        platform_click(cx, s.win, "url");
        open_menu(cx, &s, id);
        platform_press(cx, s.win, &key("b"));
        frame(cx, s.win);
        assert!(!s.shell.read_with(cx, |v, _| v.sidebar_visible()));
        assert!(!present(cx, s.win, "popup-menu"));
        tab_to(cx, s.win, "toggle-console");
        platform_click(cx, s.win, "app-menu");
        frame(cx, s.win);
        assert!(present(cx, s.win, "popup-menu"));
        platform_press(cx, s.win, "escape");
        for _ in 0..3 {
            frame(cx, s.win);
        }
        assert!(holds_focus(cx, s.win, "toggle-console"), "{id}");
    }
}
