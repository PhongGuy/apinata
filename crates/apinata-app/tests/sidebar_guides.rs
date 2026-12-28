//! The sidebar's guide lines: one per ancestor, under that ancestor's chevron.

use crate::support;

use apinata_app::sidebar::marker_id;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, SharedString, TestAppContext, px};
use support::*;

const DEEP: &str = "users/admins/one.yml";

// Three levels below the collection, all open, with one row at the top level.
fn deep(cx: &mut TestAppContext) -> SidebarHarness {
    let h = open_sidebar_with(
        cx,
        vec![
            ("opencollection.yml", ROOT.to_string()),
            ("users/folder.yml", folder("Users")),
            ("users/admins/folder.yml", folder("Admins")),
            (DEEP, request("One", "http://x/1")),
            ("users/admins/two.yml", request("Two", "http://x/2")),
            ("health.yml", request("Health", "http://x/health")),
        ],
    );
    for path in ["users", "users/admins"] {
        cx.update_window(h.win, |_, w, cx| w.click(row(path), cx))
            .unwrap();
        frame(cx, h.win);
    }
    h
}

fn guide(k: usize, id: &SharedString) -> SharedString {
    marker_id(&format!("guide-{k}"), id)
}

fn guides(cx: &mut TestAppContext, h: &SidebarHarness, id: &SharedString) -> usize {
    (0..6).filter(|k| shown(cx, h.win, guide(*k, id))).count()
}

#[gpui_kit::test]
fn a_row_has_one_guide_per_ancestor(cx: &mut TestAppContext) {
    let h = deep(cx);
    for (path, depth) in [("", 0), ("health.yml", 1), ("users/admins", 2), (DEEP, 3)] {
        assert_eq!(guides(cx, &h, &row(path)), depth, "{path:?}");
    }
}

#[gpui_kit::test]
fn a_guide_runs_the_rows_height_under_its_ancestors_chevron(cx: &mut TestAppContext) {
    let h = deep(cx);
    let id = row(DEEP);
    let r = bounds_of(cx, h.win, id.clone());
    for (k, ancestor) in ["", "users", "users/admins"].into_iter().enumerate() {
        let g = bounds_of(cx, h.win, guide(k, &id));
        let chevron = bounds_of(cx, h.win, marker_id("chevron", &row(ancestor)));
        assert_eq!(g.size.width, px(1.), "guide {k}");
        assert!(
            (g.center().x - chevron.center().x).abs() <= px(1.),
            "guide {k}: {g:?} under {chevron:?}"
        );
        assert_eq!((g.top(), g.bottom()), (r.top(), r.bottom()), "guide {k}");
    }
    let last = bounds_of(cx, h.win, guide(2, &id));
    let method = bounds_of(cx, h.win, marker_id("method", &id));
    assert!(last.right() < method.left(), "guides stay off the content");
}

#[gpui_kit::test]
fn guides_are_drawn_in_the_border_colour(cx: &mut TestAppContext) {
    let h = deep(cx);
    let border = cx.update(|cx| cx.theme().border);
    let (fills, _) = mark_paint(cx, h.win, guide(1, &row(DEEP)));
    assert_eq!(fills, [border]);
}

// The selection, the set and the menu's outline share the guides' slot in the row.
#[gpui_kit::test]
fn marked_rows_keep_their_guides_and_their_mark(cx: &mut TestAppContext) {
    let h = deep(cx);
    let (one, two) = (row(DEEP), row("users/admins/two.yml"));
    let at_rest = bounds_of(cx, h.win, marker_id("method", &one));

    cx.update_window(h.win, |_, w, cx| w.click(one.clone(), cx))
        .unwrap();
    focus_tree(cx, &h);
    assert_eq!(guides(cx, &h, &one), 3, "selected");
    assert!(shown(cx, h.win, marker_id("focus-edge", &one)));
    assert_eq!(
        bounds_of(cx, h.win, marker_id("method", &one)).left(),
        at_rest.left(),
        "selecting moves nothing"
    );

    cx.update_window(h.win, |_, w, cx| w.right_click(two.clone(), cx))
        .unwrap();
    assert_eq!(guides(cx, &h, &two), 3, "the menu's row");
    assert!(shown(cx, h.win, marker_id("menu-target", &two)));
    cx.simulate_keystrokes(h.win, "escape");
    frame(cx, h.win);

    secondary_click(cx, h.win, two.clone());
    for id in [&one, &two] {
        assert_eq!(guides(cx, &h, id), 3, "{id}: in the set");
        assert!(
            shown(cx, h.win, marker_id("edge", id))
                || shown(cx, h.win, marker_id("focus-edge", id)),
            "{id}: keeps its edge"
        );
    }
}
