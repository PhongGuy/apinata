use crate::sidebar_multi_drag_rules::hold_over as hold_at;
use crate::support;

use apinata_app::command::{Command, TreeOp};
use apinata_app::sidebar::drop::{DropRow, DropZone, drop_target, drop_zone};
use apinata_app::sidebar::model::NodeKind;
use apinata_app::sidebar::{CROSS_COLLECTION_DROP, marker_id};
use apinata_core::{DropTarget, ItemPath};
use gpui_kit::AppContext;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    Bounds, Focusable, InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    SharedString, TestAppContext, point, px, size,
};
use support::*;

pub(crate) fn drag_onto(
    cx: &mut TestAppContext,
    h: &SidebarHarness,
    from: gpui_kit::SharedString,
    onto: &str,
    fraction: f32,
) {
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        let start = w.find(from).bounds().center();
        let b = w.find(row(onto)).bounds();
        w.drag(
            start,
            point(b.center().x, b.origin.y + b.size.height * fraction),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
}

pub(crate) fn top_level(cx: &mut TestAppContext, h: &SidebarHarness) -> Vec<String> {
    let s = h.ws.read_with(cx, |w, cx| w.snapshot(&h.root, cx)).unwrap();
    s.content
        .rows
        .iter()
        .filter(|r| r.depth == 0)
        .map(|r| r.path.as_str().to_string())
        .collect()
}

#[test]
fn zones_split_the_row_in_quarters() {
    let b = Bounds::new(point(px(0.), px(100.)), size(px(200.), px(40.)));
    let zones: Vec<DropZone> = [104., 109., 110., 120., 130., 131.]
        .map(|y| drop_zone(px(y), b))
        .to_vec();
    use DropZone::*;
    assert_eq!(zones, [Before, Before, Inside, Inside, Inside, After]);
}

fn at(path: &ItemPath, kind: NodeKind) -> DropRow<'_> {
    DropRow {
        path,
        kind,
        orderable: true,
        open: false,
    }
}

#[test]
fn targets_follow_the_row_kind_and_refuse_loops() {
    use NodeKind::{Collection, Folder, Invalid, Opaque, Request};
    let (a, b, users, nested) = (ip("a.yml"), ip("b.yml"), ip("users"), ip("users/list.yml"));
    let (usersx, admin, bad) = (ip("usersx"), ip("users/admin"), ip("bad"));
    let root = ItemPath::root();
    let inside = |p: &ItemPath| Some(DropTarget::Inside(p.clone()));
    let before = |p: &ItemPath| Some(DropTarget::Before(p.clone()));
    let after = |p: &ItemPath| Some(DropTarget::After(p.clone()));
    let cases = [
        (
            at(&a, Request),
            at(&users, Folder),
            DropZone::Inside,
            inside(&users),
        ),
        (
            at(&usersx, Folder),
            at(&users, Folder),
            DropZone::Before,
            before(&users),
        ),
        (
            at(&a, Request),
            at(&b, Request),
            DropZone::Inside,
            after(&b),
        ),
        (
            at(&a, Request),
            at(&b, Opaque),
            DropZone::Before,
            before(&b),
        ),
        (
            at(&nested, Request),
            at(&root, Collection),
            DropZone::After,
            inside(&root),
        ),
        (
            at(&a, Request),
            at(&root, Collection),
            DropZone::Inside,
            None,
        ),
        (
            at(&nested, Request),
            at(&users, Folder),
            DropZone::Inside,
            None,
        ),
        (
            at(&users, Folder),
            at(&users, Folder),
            DropZone::Before,
            None,
        ),
        (
            at(&users, Folder),
            at(&admin, Folder),
            DropZone::Inside,
            None,
        ),
        (
            at(&users, Folder),
            at(&usersx, Folder),
            DropZone::Inside,
            inside(&usersx),
        ),
        (at(&a, Request), at(&bad, Invalid), DropZone::Inside, None),
    ];
    for (dragged, target, zone, want) in cases {
        let got = drop_target(dragged, target, zone);
        assert_eq!(got, want, "{dragged:?} {target:?} {zone:?}");
    }
}

const ZONES: [DropZone; 3] = [DropZone::Before, DropZone::Inside, DropZone::After];

#[test]
fn any_part_of_a_folder_takes_a_request_into_it() {
    use NodeKind::{Folder, Opaque, Request};
    let (a, users, nested) = (ip("a.yml"), ip("users"), ip("users/list.yml"));
    let elsewhere = ip("admin/get.yml");
    for zone in ZONES {
        let into = Some(DropTarget::Inside(users.clone()));
        for from in [&a, &elsewhere] {
            for kind in [Request, Opaque] {
                assert_eq!(drop_target(at(from, kind), at(&users, Folder), zone), into);
            }
        }
        assert_eq!(
            drop_target(at(&nested, Request), at(&users, Folder), zone),
            None
        );
    }
}

#[test]
fn an_open_folder_takes_a_folder_into_its_lower_part() {
    use NodeKind::Folder;
    let (admin, users) = (ip("admin"), ip("users"));
    let open = DropRow {
        open: true,
        ..at(&users, Folder)
    };
    let target = |zone| drop_target(at(&admin, Folder), open, zone);
    let into = Some(DropTarget::Inside(users.clone()));
    assert_eq!(
        target(DropZone::Before),
        Some(DropTarget::Before(users.clone()))
    );
    assert_eq!(target(DropZone::Inside), into);
    assert_eq!(target(DropZone::After), into);
}

#[test]
fn a_request_row_takes_no_folder() {
    use NodeKind::{Folder, Opaque, Request};
    let (a, users, nested) = (ip("a.yml"), ip("users"), ip("admin/deep"));
    for zone in ZONES {
        for from in [&users, &nested] {
            for kind in [Request, Opaque] {
                assert_eq!(drop_target(at(from, Folder), at(&a, kind), zone), None);
            }
        }
    }
}

// The rows below it are its examples, and the dragged request would land after them.
#[test]
fn a_request_that_shows_its_examples_takes_a_request_above_it_only() {
    use NodeKind::Request;
    let (a, users) = (ip("a.yml"), ip("users.yml"));
    let open = DropRow {
        open: true,
        ..at(&users, Request)
    };
    let target = |zone| drop_target(at(&a, Request), open, zone);
    assert_eq!(
        target(DropZone::Before),
        Some(DropTarget::Before(users.clone()))
    );
    assert_eq!(target(DropZone::Inside), None);
    assert_eq!(target(DropZone::After), None);
}

#[test]
fn any_part_of_the_collection_row_means_the_top_level() {
    use NodeKind::{Collection, Folder, Request};
    let (root, list, deep) = (ItemPath::root(), ip("users/list.yml"), ip("users/deep"));
    for zone in ZONES {
        for (from, kind) in [(&list, Request), (&deep, Folder)] {
            let got = drop_target(at(from, kind), at(&root, Collection), zone);
            assert_eq!(got, Some(DropTarget::Inside(root.clone())), "{zone:?}");
        }
    }
}

#[test]
fn a_row_without_an_order_takes_no_place_beside_a_sibling() {
    use NodeKind::{Folder, Opaque, Request};
    let (a, odd, users) = (ip("a.yml"), ip("odd.yml"), ip("users"));
    let odd = DropRow {
        orderable: false,
        ..at(&odd, Opaque)
    };
    for zone in ZONES {
        assert_eq!(drop_target(at(&a, Request), odd, zone), None);
        assert_eq!(drop_target(odd, at(&a, Request), zone), None);
        assert_eq!(
            drop_target(odd, at(&users, Folder), zone),
            Some(DropTarget::Inside(users.clone()))
        );
    }
}

/// Holds `from` over the top edge, the middle and the bottom edge of each row, and checks which
/// mark each shows.
fn marks(cx: &mut TestAppContext, from: &str, rows: &[(&str, [Option<DropZone>; 3])]) {
    let mut files = sidebar_files();
    let odd = "info:\n  name: Odd\n  type: soap\n  seq: 9\n";
    files.push(("odd.yml", odd.to_owned()));
    files.push(("admin/folder.yml", folder("Admin")));
    files.push(("users/deep/folder.yml", folder("Deep")));
    let h = open_sidebar_with(cx, files);
    cx.update_window(h.win, |_, w, cx| w.click(row("users"), cx))
        .unwrap();
    frame(cx, h.win);
    for (onto, wanted) in rows {
        for (fraction, want) in [0.1, 0.5, 0.9].into_iter().zip(wanted) {
            hold_at(cx, &h, from, onto, fraction);
            let mark = h.view.read_with(cx, |s, _| s.hover());
            let want = want.map(|zone| (row(onto), zone));
            assert_eq!(mark, want, "{from} over {onto} at {fraction}");
        }
    }
}

const NONE: [Option<DropZone>; 3] = [None; 3];
const INTO: [Option<DropZone>; 3] = [Some(DropZone::Inside); 3];
const BESIDE_REQUEST: [Option<DropZone>; 3] = [
    Some(DropZone::Before),
    Some(DropZone::After),
    Some(DropZone::After),
];
const BESIDE_FOLDER: [Option<DropZone>; 3] = [
    Some(DropZone::Before),
    Some(DropZone::Inside),
    Some(DropZone::After),
];

#[gpui_kit::test]
fn a_request_is_marked_only_where_it_lands(cx: &mut TestAppContext) {
    let rows = [
        ("users", INTO),
        ("health.yml", BESIDE_REQUEST),
        ("odd.yml", NONE),
    ];
    marks(cx, "status.yml", &rows);
}

#[gpui_kit::test]
fn a_request_from_a_folder_is_marked_only_where_it_lands(cx: &mut TestAppContext) {
    let rows = [
        ("users", NONE),
        ("admin", INTO),
        ("health.yml", BESIDE_REQUEST),
        ("", INTO),
    ];
    marks(cx, "users/list.yml", &rows);
}

#[gpui_kit::test]
fn a_folder_is_marked_only_where_it_lands(cx: &mut TestAppContext) {
    marks(
        cx,
        "users",
        &[("admin", BESIDE_FOLDER), ("health.yml", NONE)],
    );
}

#[gpui_kit::test]
fn a_folder_from_a_folder_is_marked_only_where_it_lands(cx: &mut TestAppContext) {
    let rows = [("admin", BESIDE_FOLDER), ("health.yml", NONE), ("", INTO)];
    marks(cx, "users/deep", &rows);
}

// Below an open folder's own row are its children, and the dragged folder would land after them.
#[gpui_kit::test]
fn only_a_folder_that_shows_no_children_has_a_place_below_it(cx: &mut TestAppContext) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_string()),
            ("empty/folder.yml", folder("Empty")),
            ("open/folder.yml", folder("Open")),
            ("open/x.yml", request("X", "http://x/x")),
            ("shut/folder.yml", folder("Shut")),
            ("shut/y.yml", request("Y", "http://x/y")),
            ("z/folder.yml", folder("Z")),
        ],
    );
    for path in ["empty", "open"] {
        cx.update_window(h.win, |_, w, cx| w.click(row(path), cx))
            .unwrap();
        frame(cx, h.win);
    }
    let lower_part_goes_in = [
        Some(DropZone::Before),
        Some(DropZone::Inside),
        Some(DropZone::Inside),
    ];
    for (onto, wanted) in [
        ("open", lower_part_goes_in),
        ("empty", BESIDE_FOLDER),
        ("shut", BESIDE_FOLDER),
    ] {
        for (fraction, want) in [0.1, 0.5, 0.9].into_iter().zip(wanted) {
            hold_at(cx, &h, "z", onto, fraction);
            let mark = h.view.read_with(cx, |s, _| s.hover());
            let want = want.map(|zone| (row(onto), zone));
            assert_eq!(mark, want, "over {onto} at {fraction}");
        }
    }
}

/// Holds a request over one with a saved example, whose example row is shown when `open`.
fn marks_with_examples(cx: &mut TestAppContext, open: bool, wanted: [Option<DropZone>; 3]) {
    let mut files = sidebar_files();
    let example = "examples:\n  - name: ok\n    response:\n      status: 200\n";
    files.push(("saved.yml", request("Saved", "http://x/s") + example));
    let h = open_sidebar_with(cx, files);
    if open {
        let toggle = marker_id("examples-toggle", &row("saved.yml"));
        cx.update_window(h.win, |_, w, cx| w.click(toggle, cx))
            .unwrap();
        frame(cx, h.win);
    }
    let expanded = |s: &apinata_app::sidebar::Sidebar| s.row_expanded(&row("saved.yml"));
    assert_eq!(h.view.read_with(cx, |s, _| expanded(s)), Some(open));
    for (fraction, want) in [0.1, 0.5, 0.9].into_iter().zip(wanted) {
        hold_at(cx, &h, "status.yml", "saved.yml", fraction);
        let mark = h.view.read_with(cx, |s, _| s.hover());
        let want = want.map(|zone| (row("saved.yml"), zone));
        assert_eq!(mark, want, "at {fraction}");
    }
}

#[gpui_kit::test]
fn a_request_that_hides_its_examples_is_marked_as_any_other(cx: &mut TestAppContext) {
    marks_with_examples(cx, false, BESIDE_REQUEST);
}

#[gpui_kit::test]
fn a_request_that_shows_its_examples_is_marked_only_above_it(cx: &mut TestAppContext) {
    marks_with_examples(cx, true, [Some(DropZone::Before), None, None]);
}

// The lower edge means "below" an empty folder; once a row is in the folder it means "into", and
// the mark says so without the pointer moving.
#[gpui_kit::test]
fn a_release_after_the_rows_changed_lands_where_the_new_mark_is(cx: &mut TestAppContext) {
    for changed in [false, true] {
        let h = open_sidebar_with(
            cx,
            vec![
                ("opencollection.yml", ROOT.to_string()),
                ("empty/folder.yml", folder("Empty")),
                ("m/folder.yml", folder("M")),
                ("z/folder.yml", folder("Z")),
            ],
        );
        cx.update_window(h.win, |_, w, cx| w.click(row("empty"), cx))
            .unwrap();
        frame(cx, h.win);
        hold_at(cx, &h, "z", "empty", 0.9);
        if changed {
            let new = h.root.join("empty/new.yml");
            std::fs::write(&new, request("New", "http://x/n")).unwrap();
            h.ws.update(cx, |w, cx| {
                w.send(&h.root, Command::Reload(vec![new]), cx);
            });
            frame(cx, h.win);
            assert!(shown(cx, h.win, row("empty/new.yml")));
        }
        let mark = h.view.read_with(cx, |s, _| s.hover());
        let zone = if changed {
            DropZone::Inside
        } else {
            DropZone::After
        };
        assert_eq!(mark, Some((row("empty"), zone)));
        cx.update_window(h.win, |_, w, cx| {
            let b = w.find(row("empty")).bounds();
            let up = MouseUpEvent {
                button: MouseButton::Left,
                position: point(b.center().x, b.origin.y + b.size.height * 0.9),
                modifiers: Default::default(),
                click_count: 1,
            };
            w.dispatch_event(up.to_platform_input(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(h.view.read_with(cx, |s, cx| s.can_undo_in_tree(cx)));
        assert_eq!(h.root.join("z").exists(), !changed);
        assert_eq!(h.root.join("empty/z").exists(), changed);
    }
}

// A file that failed to load is something the folder holds, though its row stands further down.
#[gpui_kit::test]
fn an_open_folder_with_only_a_broken_file_has_no_place_below_it(cx: &mut TestAppContext) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_string()),
            ("f/folder.yml", folder("F")),
            ("f/bad.yml", "info: [".to_owned()),
            ("z/folder.yml", folder("Z")),
        ],
    );
    cx.update_window(h.win, |_, w, cx| w.click(row("f"), cx))
        .unwrap();
    frame(cx, h.win);
    hold_at(cx, &h, "z", "f", 0.9);
    let mark = h.view.read_with(cx, |s, _| s.hover());
    assert_eq!(mark, Some((row("f"), DropZone::Inside)));
}

#[gpui_kit::test]
fn a_folder_dropped_on_the_lower_edge_of_an_open_folder_goes_into_it(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("admin/folder.yml", folder("Admin")));
    let h = open_sidebar_with(cx, files);
    cx.update_window(h.win, |_, w, cx| w.click(row("users"), cx))
        .unwrap();
    frame(cx, h.win);
    drag_onto(cx, &h, row("admin"), "users", 0.9);
    assert!(h.root.join("users/admin/folder.yml").exists());
}

#[gpui_kit::test]
fn an_unknown_type_is_marked_only_on_folders(cx: &mut TestAppContext) {
    marks(cx, "odd.yml", &[("users", INTO), ("health.yml", NONE)]);
}

#[gpui_kit::test]
fn a_request_dropped_on_the_edge_of_a_folder_goes_into_it(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    drag_onto(cx, &h, row("status.yml"), "users", 0.1);
    assert!(h.root.join("users/status.yml").exists());
    drag_onto(cx, &h, row("health.yml"), "users", 0.9);
    assert!(h.root.join("users/health.yml").exists());
}

#[gpui_kit::test]
fn a_folder_dropped_on_a_request_writes_nothing(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("admin/folder.yml", folder("Admin")));
    let h = open_sidebar_with(cx, files);
    let read = |f: &str| std::fs::read_to_string(h.root.join(f)).unwrap();
    let files = [
        "admin/folder.yml",
        "users/folder.yml",
        "health.yml",
        "ws.yml",
    ];
    let before = files.map(read);
    drag_onto(cx, &h, row("admin"), "health.yml", 0.9);
    assert_eq!(files.map(read), before);
    assert!(!h.view.read_with(cx, |s, cx| s.can_undo_in_tree(cx)));
}

// With only folders at the top level, the collection's row is the way there.
#[gpui_kit::test]
fn any_part_of_the_collection_row_moves_an_item_to_the_top_level(cx: &mut TestAppContext) {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_string()),
            ("f/folder.yml", folder("F")),
            ("f/deep/folder.yml", folder("Deep")),
            ("f/x.yml", request("X", "http://x/x")),
            ("f/y.yml", request("Y", "http://x/y")),
        ],
    );
    cx.update_window(h.win, |_, w, cx| w.click(row("f"), cx))
        .unwrap();
    frame(cx, h.win);
    for (from, to, fraction) in [
        ("f/x.yml", "x.yml", 0.1),
        ("f/deep", "deep", 0.5),
        ("f/y.yml", "y.yml", 0.9),
    ] {
        drag_onto(cx, &h, row(from), "", fraction);
        assert!(h.root.join(to).exists(), "{from} at {fraction}");
        assert!(!h.root.join(from).exists());
    }
    assert_eq!(top_level(cx, &h), ["f", "deep", "x.yml", "y.yml"]);
}

#[gpui_kit::test]
fn the_middle_of_a_folder_moves_the_item_inside(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    drag_onto(cx, &h, row("health.yml"), "users", 0.5);
    assert!(h.root.join("users/health.yml").exists());
    assert!(!h.root.join("health.yml").exists());
    assert_eq!(h.view.read_with(cx, |s, _| s.hover()), None);
}

#[gpui_kit::test]
fn a_request_dropped_on_a_folder_takes_a_seq_past_its_highest(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    for (rel, text) in &mut files {
        if *rel == "users/list.yml" {
            *text = text.replace("seq: 1", "seq: 3");
        }
    }
    let h = open_sidebar_with(cx, files);
    drag_onto(cx, &h, row("health.yml"), "users", 0.5);
    let seq = |rel: &str| {
        let text = std::fs::read_to_string(h.root.join(rel)).unwrap();
        let line = text.lines().find(|l| l.starts_with("  seq: ")).unwrap();
        line["  seq: ".len()..].parse::<u64>().unwrap()
    };
    assert_eq!((seq("users/list.yml"), seq("users/health.yml")), (3, 4));
}

#[gpui_kit::test]
fn the_top_quarter_of_a_request_drops_before_it(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    drag_onto(cx, &h, row("status.yml"), "health.yml", 0.1);
    assert_eq!(
        top_level(cx, &h),
        ["users", "status.yml", "health.yml", "ws.yml"]
    );
}

#[gpui_kit::test]
fn the_middle_of_a_request_drops_after_it(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    drag_onto(cx, &h, row("health.yml"), "status.yml", 0.5);
    assert_eq!(
        top_level(cx, &h),
        ["users", "status.yml", "health.yml", "ws.yml"]
    );
}

#[gpui_kit::test]
fn a_moved_expanded_folder_stays_expanded(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("admin/folder.yml", folder("Admin")));
    let h = open_sidebar_with(cx, files);
    cx.update_window(h.win, |_, w, cx| w.click(row("users"), cx))
        .unwrap();
    assert!(shown(cx, h.win, row("users/list.yml")));
    // Sent as a command, so the move is tested apart from the drag gesture.
    let mv = TreeOp::Move {
        item: ip("users"),
        to: DropTarget::Inside(ip("admin")),
    };
    h.ws.update(cx, |w, cx| w.send(&h.root, Command::Tree(mv), cx));
    cx.run_until_parked();
    assert!(h.root.join("admin/users/list.yml").exists());
    // The selected folder follows the move, so its new parent opens to show it.
    assert!(shown(cx, h.win, row("admin/users/list.yml")));
}

#[gpui_kit::test]
fn a_drop_across_collections_does_nothing(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let other = collection();
    h.ws.update(cx, |w, cx| w.open(other.path().to_path_buf(), cx));
    frame(cx, h.win);
    let foreign = apinata_app::sidebar::model::node_id(1, &ip("a.yml"));
    drag_onto(cx, &h, foreign, "users", 0.5);
    assert!(other.path().join("a.yml").exists());
    assert!(!h.root.join("users/a.yml").exists());
}

// Presses on `from` and moves over the middle of `onto`, leaving the button down.
fn hold_over(cx: &mut TestAppContext, h: &SidebarHarness, from: SharedString, onto: &str) {
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        let start = w.find(from).bounds().center();
        let end = w.find(row(onto)).bounds().center();
        let at = |position, pressed_button| {
            MouseMoveEvent {
                position,
                pressed_button,
                modifiers: Default::default(),
            }
            .to_platform_input()
        };
        w.dispatch_event(at(start, None), cx);
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: start,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        };
        w.dispatch_event(down.to_platform_input(), cx);
        for step in 1..=8 {
            let f = step as f32 / 8.;
            let p = point(
                start.x + (end.x - start.x) * f,
                start.y + (end.y - start.y) * f,
            );
            w.dispatch_event(at(p, Some(MouseButton::Left)), cx);
            w.render_frame(cx);
        }
    })
    .unwrap();
    cx.run_until_parked();
}

fn toasts(cx: &mut TestAppContext, h: &SidebarHarness) -> usize {
    cx.update_window(h.win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

#[gpui_kit::test]
fn a_row_from_another_collection_shows_no_drop_marker(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let other = collection();
    h.ws.update(cx, |w, cx| w.open(other.path().to_path_buf(), cx));
    frame(cx, h.win);
    let foreign = apinata_app::sidebar::model::node_id(1, &ip("a.yml"));
    hold_over(cx, &h, foreign.clone(), "users");
    assert_eq!(
        h.view.read_with(cx, |s, _| s.hover()),
        None,
        "over a folder"
    );
    hold_over(cx, &h, foreign.clone(), "health.yml");
    assert_eq!(
        h.view.read_with(cx, |s, _| s.hover()),
        None,
        "over a request"
    );
    hold_over(cx, &h, foreign, "");
    assert_eq!(
        h.view.read_with(cx, |s, _| s.hover()),
        None,
        "over the root"
    );
}

#[gpui_kit::test]
fn a_row_of_the_same_collection_still_shows_its_drop_marker(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let other = collection();
    h.ws.update(cx, |w, cx| w.open(other.path().to_path_buf(), cx));
    frame(cx, h.win);
    hold_over(cx, &h, row("status.yml"), "users");
    assert!(h.view.read_with(cx, |s, _| s.hover()).is_some());
}

#[gpui_kit::test]
fn a_drop_across_collections_says_to_use_copy_and_paste(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let other = collection();
    h.ws.update(cx, |w, cx| w.open(other.path().to_path_buf(), cx));
    frame(cx, h.win);
    let before = toasts(cx, &h);
    let foreign = apinata_app::sidebar::model::node_id(1, &ip("a.yml"));
    drag_onto(cx, &h, foreign, "users", 0.5);
    assert_eq!(
        toasts(cx, &h),
        before + 1,
        "one notice explains the refusal"
    );
    assert_eq!(
        CROSS_COLLECTION_DROP,
        "Use Copy and Paste to copy between collections."
    );
    drag_onto(cx, &h, row("health.yml"), "users", 0.5);
    assert_eq!(
        toasts(cx, &h),
        before + 1,
        "a drop in one collection says nothing"
    );
}

#[gpui_kit::test]
fn dragging_a_folder_does_not_toggle_it(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("admin/folder.yml", folder("Admin")));
    let h = open_sidebar_with(cx, files);
    assert!(
        !shown(cx, h.win, row("users/list.yml")),
        "folders start collapsed"
    );
    cx.update_window(h.win, |_, w, cx| w.drag_to(row("users"), row("admin"), cx))
        .unwrap();
    cx.run_until_parked();
    assert!(
        h.root.join("admin/users/list.yml").exists(),
        "the drag still moves the folder"
    );
    // A folder moved while expanded stays expanded, so open its new parent to look.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.update_window(h.win, |_, w, cx| w.click(row("admin"), cx))
        .unwrap();
    assert!(shown(cx, h.win, row("admin/users")));
    assert!(
        !shown(cx, h.win, row("admin/users/list.yml")),
        "a drag does not expand the folder"
    );
}

#[gpui_kit::test]
fn clicking_a_folder_focuses_the_tree(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let filter = h.view.read_with(cx, |s, _| s.filter().clone());
    cx.update_window(h.win, |_, w, cx| filter.update(cx, |f, cx| f.focus(w, cx)))
        .unwrap();
    cx.update_window(h.win, |_, w, cx| w.click(row("users"), cx))
        .unwrap();
    let filter_focused = cx
        .update_window(h.win, |_, w, cx| filter.focus_handle(cx).is_focused(w))
        .unwrap();
    assert!(!filter_focused, "the click moves focus off the filter");
    // The tree answers arrow keys only while focused.
    cx.simulate_keystrokes(h.win, "down");
    let selected = h.view.read_with(cx, |s, cx| {
        s.tree().read(cx).selected_item().map(|i| i.id.clone())
    });
    assert_eq!(selected, Some(row("users/list.yml")));
}

#[gpui_kit::test]
fn a_click_still_toggles_and_selects_a_folder(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    cx.update_window(h.win, |_, w, cx| w.click(row("users"), cx))
        .unwrap();
    assert!(shown(cx, h.win, row("users/list.yml")));
    let selected = h.view.read_with(cx, |s, cx| {
        s.tree().read(cx).selected_item().map(|i| i.id.clone())
    });
    assert_eq!(selected, Some(row("users")));
    cx.update_window(h.win, |_, w, cx| w.click(row("users"), cx))
        .unwrap();
    assert!(!shown(cx, h.win, row("users/list.yml")));
}
