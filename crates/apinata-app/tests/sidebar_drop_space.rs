//! Dropping sidebar rows on the empty space below the tree.

use crate::sidebar_drop::top_level;
use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use apinata_app::app::AppState;
use apinata_app::settings::Density;
use apinata_app::sidebar::drop::{SpaceDrop, space_drop};
use apinata_app::sidebar::model::node_id;
use apinata_app::sidebar::{RedoInTree, SpaceMark, UndoDelete};
use apinata_app::snapshot::{DiskState, Row, RowKind};
use apinata_core::ItemPath;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementId, ExternalPaths, FileDropEvent,
    InputEvent as _, Pixels, Point, SharedString, TestAppContext, point, px,
};
use support::*;

fn item(path: &str, kind: RowKind) -> Row {
    Row {
        path: ip(path),
        kind,
        name: path.to_owned(),
        depth: path.matches('/').count(),
        dirty: false,
        disk: DiskState::Present,
        unsupported: None,
        orderable: true,
    }
}

fn rows() -> Vec<Row> {
    use RowKind::*;
    vec![
        item("f", Folder),
        item("f/x.yml", Request),
        item("f/z.yml", Request),
        item("g", Folder),
        item("g/deep", Folder),
        item("a.yml", Request),
        item("w.yml", Opaque),
        item("b.yml", Request),
    ]
}

fn without_order(path: &str) -> Vec<Row> {
    let mut rows = rows();
    let row = rows.iter_mut().find(|r| r.path == ip(path)).unwrap();
    row.orderable = false;
    rows
}

fn dropped(items: &[&str], rows: &[Row]) -> Option<SpaceDrop> {
    let items: Vec<_> = items.iter().map(|p| ip(p)).collect();
    space_drop(&items, rows)
}

fn moves(items: &[&str], after: Option<&str>) -> Option<SpaceDrop> {
    Some(SpaceDrop {
        items: items.iter().map(|p| ip(p)).collect(),
        after: after.map(ip),
    })
}

#[test]
fn an_item_lands_after_the_last_of_its_kind() {
    for path in ["f/x.yml", "a.yml", "w.yml"] {
        assert_eq!(dropped(&[path], &rows()), moves(&[path], Some("b.yml")));
    }
    for path in ["g/deep", "f"] {
        assert_eq!(dropped(&[path], &rows()), moves(&[path], Some("g")));
    }
    // With no request at the top level, the first one lands below the folders.
    let folders = &rows()[..5];
    assert_eq!(
        dropped(&["f/x.yml"], folders),
        moves(&["f/x.yml"], Some("g"))
    );
}

#[test]
fn what_is_already_last_goes_nowhere() {
    for items in [&["b.yml"][..], &["g"], &["b.yml", "w.yml"], &["g", "b.yml"]] {
        assert_eq!(dropped(items, &rows()), None, "{items:?}");
    }
    let got = dropped(&["g", "a.yml"], &rows());
    assert_eq!(got, moves(&["a.yml"], Some("b.yml")), "only g is there");
}

#[test]
fn a_set_goes_in_sidebar_order_and_a_mixed_one_has_no_single_place() {
    let got = dropped(&["b.yml", "a.yml", "f/z.yml", "f/x.yml"], &rows());
    let all = ["f/x.yml", "f/z.yml", "a.yml", "b.yml"];
    assert_eq!(got, moves(&all, Some("b.yml")));
    let got = dropped(&["a.yml", "f"], &rows());
    assert_eq!(got, moves(&["f", "a.yml"], None));
}

#[test]
fn a_row_without_an_order_is_no_place_and_does_not_move_at_the_top_level() {
    let last = without_order("b.yml");
    assert_eq!(dropped(&["b.yml"], &last), None);
    assert_eq!(
        dropped(&["w.yml"], &last),
        None,
        "the last that has an order"
    );
    assert_eq!(dropped(&["a.yml"], &last), moves(&["a.yml"], None));
    let middle = without_order("w.yml");
    let got = dropped(&["a.yml"], &middle);
    assert_eq!(got, moves(&["a.yml"], Some("b.yml")));
    let nested = without_order("f/x.yml");
    assert_eq!(dropped(&["f/x.yml"], &nested), moves(&["f/x.yml"], None));
}

#[test]
fn an_item_no_longer_listed_is_left_out() {
    assert_eq!(dropped(&["gone.yml"], &rows()), None);
    let got = dropped(&["f/gone.yml", "f/x.yml"], &rows());
    assert_eq!(got, moves(&["f/x.yml"], Some("b.yml")));
}

const SPACE: &str = "sidebar-drop-space";
const LINE: &str = "sidebar-drop-line";

fn bounds(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Bounds<Pixels> {
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.find(id).bounds()
    })
    .unwrap()
}

fn space(cx: &mut TestAppContext, win: AnyWindowHandle) -> Point<Pixels> {
    bounds(cx, win, SPACE).center()
}

fn click_row(cx: &mut TestAppContext, win: AnyWindowHandle, id: SharedString) {
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, win);
}

fn under(id: SharedString) -> Option<SpaceMark> {
    Some(SpaceMark { under: Some(id) })
}

fn marked(cx: &mut TestAppContext, h: &SidebarHarness) -> Option<SpaceMark> {
    h.view.read_with(cx, |s, _| s.drop_space())
}

// Drags `from` onto the space, lets go, and returns the mark it showed before.
fn drop_below(
    cx: &mut TestAppContext,
    h: &SidebarHarness,
    from: SharedString,
) -> Option<SpaceMark> {
    let at = space(cx, h.win);
    hold_drag(cx, h.win, from, at);
    let after = marked(cx, h);
    release_held(cx, h.win, at);
    frame(cx, h.win);
    assert_eq!(marked(cx, h), None, "no marker after the release");
    after
}

// The window around the sidebar binds the keys, so these call what they run.
fn undo(cx: &mut TestAppContext, h: &SidebarHarness) {
    cx.update_window(h.win, |_, w, cx| {
        h.view.update(cx, |s, cx| s.undo_delete(&UndoDelete, w, cx));
    })
    .unwrap();
    frame(cx, h.win);
}

fn redo(cx: &mut TestAppContext, h: &SidebarHarness) {
    cx.update_window(h.win, |_, w, cx| {
        h.view
            .update(cx, |s, cx| s.redo_in_tree(&RedoInTree, w, cx));
    })
    .unwrap();
    frame(cx, h.win);
}

// Every file under `root` with its bytes.
fn files_of(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let (mut out, mut dirs) = (BTreeMap::new(), vec![root.to_path_buf()]);
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                out.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

#[gpui_kit::test]
fn a_request_in_a_folder_moves_to_the_end_of_the_top_level(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    click_row(cx, h.win, row("users"));
    let after = drop_below(cx, &h, row("users/list.yml"));
    assert_eq!(after, under(row("ws.yml")));
    assert!(!h.root.join("users/list.yml").exists());
    assert_eq!(
        top_level(cx, &h),
        ["users", "health.yml", "status.yml", "ws.yml", "list.yml"]
    );
}

#[gpui_kit::test]
fn a_top_level_request_moves_to_the_end_and_then_stays_there(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let original = files_of(&h.root);
    assert_eq!(drop_below(cx, &h, row("health.yml")), under(row("ws.yml")));
    let order = ["users", "status.yml", "ws.yml", "health.yml"];
    assert_eq!(top_level(cx, &h), order);
    let before = files_of(&h.root);
    assert_eq!(drop_below(cx, &h, row("health.yml")), None, "already last");
    assert_eq!(top_level(cx, &h), order);
    assert_eq!(files_of(&h.root), before, "nothing is written");
    undo(cx, &h);
    assert_eq!(files_of(&h.root), original, "the second drop is no step");
}

// The files' own numbers must not matter: the item lands right below the row the line was under.
#[gpui_kit::test]
fn an_item_lands_where_the_line_was_when_requests_share_a_seq(cx: &mut TestAppContext) {
    let files = vec![
        ("opencollection.yml", ROOT.to_string()),
        ("a.yml", request("Mike", "http://x/a")),
        ("b.yml", request("Zulu", "http://x/b")),
        ("c.yml", request("Alpha", "http://x/c")),
    ];
    let h = open_sidebar_with(cx, files);
    assert_eq!(drop_below(cx, &h, row("a.yml")), under(row("c.yml")));
    assert_eq!(top_level(cx, &h), ["b.yml", "c.yml", "a.yml"]);
    let (above, landed) = (
        bounds(cx, h.win, row("c.yml")),
        bounds(cx, h.win, row("a.yml")),
    );
    assert!((landed.top() - above.bottom()).abs() < px(0.5));
}

#[gpui_kit::test]
fn an_item_lands_where_the_line_was_when_a_request_has_no_seq(cx: &mut TestAppContext) {
    let numbered = |name: &str, line: &str| request(name, "http://x").replace("  seq: 1\n", line);
    let files = vec![
        ("opencollection.yml", ROOT.to_string()),
        ("f/folder.yml", folder("F")),
        ("f/x.yml", request("X", "http://x/x")),
        ("h.yml", numbered("H", "  seq: 1\n")),
        ("s.yml", numbered("S", "  seq: 2\n")),
        ("n.yml", numbered("N", "")),
    ];
    let h = open_sidebar_with(cx, files);
    click_row(cx, h.win, row("f"));
    assert_eq!(top_level(cx, &h), ["f", "h.yml", "s.yml", "n.yml"]);
    assert_eq!(drop_below(cx, &h, row("f/x.yml")), under(row("n.yml")));
    assert_eq!(top_level(cx, &h), ["f", "h.yml", "s.yml", "n.yml", "x.yml"]);
    undo(cx, &h);
    assert_eq!(drop_below(cx, &h, row("h.yml")), under(row("n.yml")));
    assert_eq!(top_level(cx, &h), ["f", "s.yml", "n.yml", "h.yml"]);
    let (above, landed) = (
        bounds(cx, h.win, row("n.yml")),
        bounds(cx, h.win, row("h.yml")),
    );
    assert!((landed.top() - above.bottom()).abs() < px(0.5));
}

#[gpui_kit::test]
fn an_unknown_type_from_a_folder_moves_but_shows_no_line(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    let odd = "info:\n  name: Odd\n  type: soap\n  seq: 1\n";
    files.push(("users/odd.yml", odd.to_owned()));
    let h = open_sidebar_with(cx, files);
    click_row(cx, h.win, row("users"));
    let at = space(cx, h.win);
    hold_drag(cx, h.win, row("users/odd.yml"), at);
    assert_eq!(marked(cx, &h), Some(SpaceMark { under: None }));
    let fill = cx.update(|cx| cx.theme().drop_target);
    assert!(mark_paint(cx, h.win, SPACE).0.contains(&fill));
    assert!(!present(cx, h.win, LINE));
    release_held(cx, h.win, at);
    frame(cx, h.win);
    assert_eq!(
        std::fs::read_to_string(h.root.join("odd.yml")).unwrap(),
        odd
    );
    // At the top level it has no other place to go.
    assert_eq!(drop_below(cx, &h, row("odd.yml")), None);
}

#[gpui_kit::test]
fn a_folder_moves_after_the_last_folder_and_all_it_shows(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("admin/folder.yml", folder("Admin")));
    let h = open_sidebar_with(cx, files);
    click_row(cx, h.win, row("users"));
    let after = drop_below(cx, &h, row("admin"));
    assert_eq!(after, under(row("users/list.yml")));
    assert_eq!(top_level(cx, &h)[..2], ["users", "admin"]);
}

#[gpui_kit::test]
fn each_collections_items_stay_in_it(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let other = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("f/x.yml", &request("X", "http://x/x")),
        ("b.yml", &request("B", "http://x/b")),
    ]);
    h.ws.update(cx, |w, cx| w.open(other.path().to_path_buf(), cx));
    frame(cx, h.win);
    let second = |path: &str| node_id(1, &ip(path));
    click_row(cx, h.win, row("users"));
    click_row(cx, h.win, second("f"));
    let toasts = |cx: &mut TestAppContext| {
        cx.update_window(h.win, |_, w, cx| w.notifications(cx).len())
            .unwrap()
    };
    let before = toasts(cx);

    let others = files_of(other.path());
    let at = space(cx, h.win);
    hold_drag(cx, h.win, row("users/list.yml"), at);
    assert_eq!(marked(cx, &h), under(row("ws.yml")));
    let line = bounds(cx, h.win, LINE);
    let next = bounds(cx, h.win, node_id(1, &ItemPath::root()));
    assert!(
        (line.top() - next.top()).abs() < px(0.5),
        "above the second collection"
    );
    release_held(cx, h.win, at);
    frame(cx, h.win);
    assert!(h.root.join("list.yml").exists());
    assert_eq!(
        files_of(other.path()),
        others,
        "the other collection is untouched"
    );

    let firsts = files_of(&h.root);
    assert_eq!(
        drop_below(cx, &h, second("f/x.yml")),
        under(second("b.yml"))
    );
    assert!(other.path().join("x.yml").exists());
    assert_eq!(files_of(&h.root), firsts);
    assert_eq!(toasts(cx), before, "neither drop needs a notice");
}

#[gpui_kit::test]
fn a_filter_keeps_the_drop_and_its_real_end(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let filter = h.view.read_with(cx, |s, _| s.filter().clone());
    cx.update_window(h.win, |_, w, cx| {
        filter.update(cx, |i, cx| i.focus(w, cx));
        w.input("LIST", cx);
    })
    .unwrap();
    assert!(
        !shown(cx, h.win, row("ws.yml")),
        "the filter hides the last row"
    );
    let after = drop_below(cx, &h, row("users/list.yml"));
    assert_eq!(after, under(row("users/list.yml")), "the last row shown");
    assert_eq!(top_level(cx, &h).last().unwrap(), "list.yml");
}

#[gpui_kit::test]
fn leaving_the_space_clears_the_marker_and_a_release_there_moves_nothing(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    click_row(cx, h.win, row("users"));
    let before = files_of(&h.root);
    let at = space(cx, h.win);
    hold_drag(cx, h.win, row("users/list.yml"), at);
    assert!(marked(cx, &h).is_some() && present(cx, h.win, LINE));
    let over = bounds(cx, h.win, row("health.yml")).center();
    move_held(cx, h.win, over);
    assert_eq!(marked(cx, &h), None, "a row takes over");
    assert!(h.view.read_with(cx, |s, _| s.hover()).is_some());
    move_held(cx, h.win, at);
    assert!(marked(cx, &h).is_some());
    assert_eq!(h.view.read_with(cx, |s, _| s.hover()), None);
    let away = bounds(cx, h.win, "sidebar-filter").center();
    move_held(cx, h.win, away);
    assert_eq!(marked(cx, &h), None);
    assert!(!present(cx, h.win, LINE));
    release_held(cx, h.win, away);
    frame(cx, h.win);
    assert_eq!(files_of(&h.root), before);
}

#[gpui_kit::test]
fn the_marker_fills_the_space_and_both_lines_use_the_accent(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let (fill, accent) = cx.update(|cx| (cx.theme().drop_target, cx.theme().primary));
    assert!(!mark_paint(cx, h.win, SPACE).0.contains(&fill), "at rest");
    let at = space(cx, h.win);
    hold_drag(cx, h.win, row("health.yml"), at);
    assert!(mark_paint(cx, h.win, SPACE).0.contains(&fill));
    assert!(
        mark_paint(cx, h.win, LINE).0.contains(&accent),
        "the space's line"
    );
    let target = bounds(cx, h.win, row("status.yml"));
    let top = point(target.center().x, target.top() + target.size.height * 0.1);
    move_held(cx, h.win, top);
    assert!(!mark_paint(cx, h.win, SPACE).0.contains(&fill));
    assert!(
        mark_paint(cx, h.win, LINE).0.contains(&accent),
        "a row's line"
    );
}

// These tests need the whole window: its settings, its scratch pad or its file drops.
fn mark_in(cx: &mut TestAppContext, s: &Started) -> Option<SpaceMark> {
    let sidebar = s.shell.read_with(cx, |sh, _| sh.sidebar().clone());
    sidebar.read_with(cx, |v, _| v.drop_space())
}

fn tree_of(files: &[(&'static str, String)]) -> tempfile::TempDir {
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    write_tree(&refs)
}

#[gpui_kit::test]
fn undo_puts_the_files_back_and_redo_moves_them_again(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    click_row(cx, h.win, row("users"));
    for from in ["users/list.yml", "health.yml"] {
        let before = files_of(&h.root);
        drop_below(cx, &h, row(from));
        let moved = files_of(&h.root);
        assert_ne!(moved, before, "{from} moved");
        undo(cx, &h);
        assert_eq!(files_of(&h.root), before, "{from} undone");
        redo(cx, &h);
        assert_eq!(files_of(&h.root), moved, "{from} redone");
        undo(cx, &h);
        assert_eq!(files_of(&h.root), before);
    }
}

#[gpui_kit::test]
fn a_set_moves_in_sidebar_order_and_undoes_as_one(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, range_files());
    click_row(cx, h.win, row("e"));
    click_row(cx, h.win, row("f"));
    let before = files_of(&h.root);
    click_row(cx, h.win, row("f/x.yml"));
    for also in ["f/z.yml", "e/y.yml", "a.yml"] {
        secondary_click(cx, h.win, row(also));
    }
    assert_eq!(drop_below(cx, &h, row("f/z.yml")), under(row("a.yml")));
    assert_eq!(
        top_level(cx, &h),
        ["e", "f", "y.yml", "x.yml", "z.yml", "a.yml"]
    );
    undo(cx, &h);
    assert_eq!(files_of(&h.root), before, "one undo takes all four back");
}

// No path changes here, so no command answers with a notice and the set must still finish.
#[gpui_kit::test]
fn a_set_at_the_top_level_moves_to_the_end_once(cx: &mut TestAppContext) {
    let files = ["a.yml", "b.yml", "c.yml", "d.yml"].map(|p| (p, request(p, "http://x")));
    let mut all = vec![("opencollection.yml", ROOT.to_string())];
    all.extend(files);
    let h = open_sidebar_with(cx, all);
    let select = |cx: &mut TestAppContext| {
        click_row(cx, h.win, row("a.yml"));
        secondary_click(cx, h.win, row("b.yml"));
    };
    let original = files_of(&h.root);
    select(cx);
    assert_eq!(drop_below(cx, &h, row("a.yml")), under(row("d.yml")));
    assert_eq!(top_level(cx, &h), ["c.yml", "d.yml", "a.yml", "b.yml"]);
    let open = |cx: &mut TestAppContext| h.view.read_with(cx, |s, _| s.batch_roots().len());
    assert_eq!(open(cx), 0, "the set is done");
    let moved = files_of(&h.root);
    select(cx);
    assert_eq!(drop_below(cx, &h, row("a.yml")), None, "already last");
    assert_eq!(files_of(&h.root), moved);
    undo(cx, &h);
    assert_eq!(files_of(&h.root), original);
    assert_eq!(open(cx), 0);
}

// The space lies over the tree, so a press on it must still reach what is below.
#[gpui_kit::test]
fn a_press_on_the_space_gives_the_tree_the_focus(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let filter = h.view.read_with(cx, |s, _| s.filter().clone());
    for right in [false, true] {
        let focused = |cx: &mut TestAppContext| {
            cx.update_window(h.win, |_, w, cx| h.view.read(cx).tree_holds_focus(w, cx))
                .unwrap()
        };
        cx.update_window(h.win, |_, w, cx| filter.update(cx, |i, cx| i.focus(w, cx)))
            .unwrap();
        frame(cx, h.win);
        assert!(!focused(cx));
        cx.update_window(h.win, |_, w, cx| match right {
            true => w.right_click(SPACE, cx),
            false => w.click(SPACE, cx),
        })
        .unwrap();
        frame(cx, h.win);
        assert!(focused(cx), "right button: {right}");
    }
}

#[gpui_kit::test]
fn the_space_starts_at_the_last_row_at_any_zoom_and_density(cx: &mut TestAppContext) {
    let col = tree_of(&sidebar_files());
    let s = started(cx, &col);
    for (zoom, density) in [
        (1.0, Density::Default),
        (1.1, Density::Compact),
        (2.0, Density::Comfortable),
    ] {
        cx.update(|cx| {
            let settings = cx.global::<AppState>().settings.clone();
            settings.update(cx, |p, cx| {
                p.update(cx, |st| {
                    st.zoom = zoom;
                    st.density = density;
                })
            });
        });
        cx.run_until_parked();
        frame(cx, s.win);
        frame(cx, s.win);
        let (last, room) = (bounds(cx, s.win, row("ws.yml")), bounds(cx, s.win, SPACE));
        assert!(
            (room.top() - last.bottom()).abs() < px(0.5),
            "{zoom}: {room:?} {last:?}"
        );
        assert!(room.size.height > px(0.), "{zoom}");
        hold_drag(cx, s.win, row("health.yml"), room.center());
        let line = bounds(cx, s.win, LINE);
        assert!(
            (line.top() - last.bottom()).abs() < px(0.5),
            "{zoom}: {line:?}"
        );
        let away = bounds(cx, s.win, "sidebar-filter").center();
        move_held(cx, s.win, away);
        release_held(cx, s.win, away);
    }
}

#[gpui_kit::test]
fn a_tree_taller_than_the_sidebar_leaves_no_space(cx: &mut TestAppContext) {
    let col = long_collection(80);
    let s = started(cx, &col);
    let room = bounds(cx, s.win, SPACE);
    assert!(room.size.height <= px(0.), "{room:?}");
}

#[gpui_kit::test]
fn the_listed_scratch_pad_takes_no_part_and_the_space_ends_with_the_panel(cx: &mut TestAppContext) {
    let col = tree_of(&sidebar_files());
    let s = started(cx, &col);
    click_row(cx, s.win, row("users"));
    let scratch = s.ws.update(cx, |w, cx| w.open_scratch(cx)).unwrap();
    cx.run_until_parked();
    s.ws.update(cx, |w, cx| w.new_draft(&scratch, ItemPath::root(), cx));
    cx.run_until_parked();
    frame(cx, s.win);
    assert!(present(cx, s.win, "sidebar-scratch-hint"));
    let (panel, room) = (bounds(cx, s.win, "sidebar-tree"), bounds(cx, s.win, SPACE));
    assert!(
        (room.bottom() - panel.bottom()).abs() < px(0.5),
        "{room:?} {panel:?}"
    );

    let (_, draft) = active_draft(cx, &s.ws);
    hold_drag(cx, s.win, node_id(1, &draft), room.center());
    assert_eq!(mark_in(cx, &s), None, "a draft is not dragged");
    release_held(cx, s.win, room.center());

    hold_drag(cx, s.win, row("users/list.yml"), room.center());
    assert_eq!(mark_in(cx, &s), under(row("ws.yml")));
    release_held(cx, s.win, room.center());
    frame(cx, s.win);
    assert!(s.root.join("list.yml").exists());
}

#[gpui_kit::test]
fn a_folder_from_the_desktop_dropped_there_still_opens(cx: &mut TestAppContext) {
    let col = tree_of(&sidebar_files());
    let s = started(cx, &col);
    let before = files_of(&s.root);
    let other = collection();
    let position = space(cx, s.win);
    let paths = ExternalPaths([other.path().to_path_buf()].into_iter().collect());
    cx.update_window(s.win, |_, w, cx| {
        let entered = FileDropEvent::Entered { position, paths };
        w.dispatch_event(entered.to_platform_input(), cx);
        w.render_frame(cx);
        assert!(w.try_find("drop-overlay").is_some(), "the window takes it");
        assert!(w.try_find(LINE).is_none(), "the tree does not");
        let submit = FileDropEvent::Submit { position };
        w.dispatch_event(submit.to_platform_input(), cx);
        w.dispatch_event(FileDropEvent::Exited.to_platform_input(), cx);
        w.dispatch_event(FileDropEvent::Ended.to_platform_input(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let roots: Vec<PathBuf> = s.ws.read_with(cx, |w, _| {
        w.collections()
            .iter()
            .map(|c| c.root().to_path_buf())
            .collect()
    });
    assert!(roots.contains(&other.path().to_path_buf()), "{roots:?}");
    assert_eq!(files_of(&s.root), before);
}

// The space never hears of this release, so nothing but the end of the drag can clear its mark.
#[gpui_kit::test]
fn a_mark_left_by_a_hidden_release_does_not_come_back_in_a_later_drag(cx: &mut TestAppContext) {
    let col = tree_of(&sidebar_files());
    let s = started(cx, &col);
    let at = space(cx, s.win);
    hold_drag(cx, s.win, row("health.yml"), at);
    assert!(present(cx, s.win, LINE));
    file_drag_after_a_hidden_release(cx, s.win, at);
    let fill = cx.update(|cx| cx.theme().drop_target);
    assert!(!present(cx, s.win, LINE), "no line");
    assert!(!mark_paint(cx, s.win, SPACE).0.contains(&fill), "no fill");
}
