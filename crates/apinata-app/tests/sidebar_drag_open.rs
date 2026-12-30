//! Holding a drag over a closed folder opens it, for the drag only unless something lands inside.

use crate::sidebar_drag_scroll::{bounds, files_of, mark, tick, ticks};
use crate::sidebar_drop::top_level;
use crate::support;

use apinata_app::command::Command;
use apinata_app::sidebar::CollapseAll;
use apinata_app::sidebar::drop::DropZone;
use apinata_app::sidebar::model::node_id;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Pixels, Point, SharedString, TestAppContext, point,
};
use support::*;

// one > two > three, each with a request, a second folder, and requests below them.
fn nested() -> Vec<(&'static str, String)> {
    vec![
        ("opencollection.yml", ROOT.to_string()),
        ("one/folder.yml", folder("One")),
        ("one/a.yml", request("A", "http://x/a")),
        ("one/two/folder.yml", folder("Two")),
        ("one/two/b.yml", request("B", "http://x/b")),
        ("one/two/three/folder.yml", folder("Three")),
        ("one/two/three/c.yml", request("C", "http://x/c")),
        ("other/folder.yml", folder("Other")),
        ("other/d.yml", request("D", "http://x/d")),
        ("x.yml", request("X", "http://x/x")),
        ("y.yml", request("Y", "http://x/y")),
        ("z.yml", request("Z", "http://x/z")),
    ]
}

fn middle(cx: &mut TestAppContext, win: AnyWindowHandle, id: SharedString) -> Point<Pixels> {
    bounds(cx, win, id).center()
}

fn open(cx: &mut TestAppContext, h: &SidebarHarness, path: &str) -> bool {
    let id = row(path);
    h.view.read_with(cx, |s, _| s.row_expanded(&id)) == Some(true)
}

// The folders the session has saved as open, without the collection row.
fn saved(cx: &mut TestAppContext, h: &SidebarHarness) -> Vec<String> {
    h.ws.read_with(cx, |w, cx| {
        let session = w.session().read(cx).get();
        let kept = session.collections.get(&h.root);
        let all = kept.and_then(|c| c.expanded.clone()).unwrap_or_default();
        all.into_iter().filter(|p| !p.is_empty()).collect()
    })
}

// Drags `from` onto the middle of `onto` and rests there until it has opened.
fn hold_open(cx: &mut TestAppContext, h: &SidebarHarness, from: &str, onto: &str) -> Point<Pixels> {
    let at = middle(cx, h.win, row(onto));
    hold_drag(cx, h.win, row(from), at);
    rest_open(cx, h, onto, at)
}

fn rest_open(
    cx: &mut TestAppContext,
    h: &SidebarHarness,
    onto: &str,
    at: Point<Pixels>,
) -> Point<Pixels> {
    ticks(cx, h.win, 33);
    assert!(open(cx, h, onto), "{onto} opened");
    at
}

fn select(cx: &mut TestAppContext, h: &SidebarHarness, id: SharedString) {
    cx.update_window(h.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, h.win);
}

#[gpui_kit::test]
fn holding_opens_a_closed_folder_and_leaving_sooner_does_not(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    let one = middle(cx, h.win, row("one"));
    let x = middle(cx, h.win, row("x.yml"));
    hold_drag(cx, h.win, row("z.yml"), one);
    ticks(cx, h.win, 28);
    assert!(!open(cx, &h, "one"), "not before half a second");
    move_held(cx, h.win, x);
    ticks(cx, h.win, 60);
    assert!(!open(cx, &h, "one"), "it was left sooner");
    // The wait starts over, however long the pointer was there before.
    move_held(cx, h.win, one);
    ticks(cx, h.win, 28);
    assert!(!open(cx, &h, "one"));
    ticks(cx, h.win, 5);
    assert!(open(cx, &h, "one"));
    assert!(shown(cx, h.win, row("one/a.yml")));
    assert_eq!(mark(cx, &h), Some((row("one"), DropZone::Inside)));
}

// A folder dragged over the top of another lands beside it, so nothing needs opening.
#[gpui_kit::test]
fn a_folder_opens_only_where_a_release_would_go_inside(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    let b = bounds(cx, h.win, row("one"));
    let top = point(b.center().x, b.top() + b.size.height * 0.1);
    hold_drag(cx, h.win, row("other"), top);
    assert_eq!(mark(cx, &h), Some((row("one"), DropZone::Before)));
    ticks(cx, h.win, 60);
    assert!(!open(cx, &h, "one"));
    move_held(cx, h.win, b.center());
    rest_open(cx, &h, "one", b.center());
}

#[gpui_kit::test]
fn a_drop_before_it_opens_leaves_it_closed(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    let at = middle(cx, h.win, row("one"));
    hold_drag(cx, h.win, row("z.yml"), at);
    ticks(cx, h.win, 10);
    release_held(cx, h.win, at);
    ticks(cx, h.win, 60);
    assert!(h.root.join("one/z.yml").exists());
    assert!(!open(cx, &h, "one"));
}

#[gpui_kit::test]
fn a_drop_inside_keeps_it_and_its_parents_open(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    hold_open(cx, &h, "z.yml", "one");
    let two = middle(cx, h.win, row("one/two"));
    move_held(cx, h.win, two);
    rest_open(cx, &h, "one/two", two);
    let b = middle(cx, h.win, row("one/two/b.yml"));
    move_held(cx, h.win, b);
    assert_eq!(mark(cx, &h), Some((row("one/two/b.yml"), DropZone::After)));
    release_held(cx, h.win, b);
    frame(cx, h.win);
    assert!(h.root.join("one/two/z.yml").exists());
    ticks(cx, h.win, 5);
    assert!(open(cx, &h, "one") && open(cx, &h, "one/two"));
    assert!(!open(cx, &h, "one/two/three"));
    assert_eq!(saved(cx, &h), ["one", "one/two"]);
}

#[gpui_kit::test]
fn a_drop_on_the_opened_folder_itself_keeps_it_open(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    let at = hold_open(cx, &h, "z.yml", "one");
    release_held(cx, h.win, at);
    frame(cx, h.win);
    assert!(h.root.join("one/z.yml").exists());
    assert!(open(cx, &h, "one"));
    assert_eq!(saved(cx, &h), ["one"]);
}

#[gpui_kit::test]
fn cancel_or_a_drop_elsewhere_closes_only_what_the_hold_opened(cx: &mut TestAppContext) {
    for cancel in [true, false] {
        let h = open_sidebar_with(cx, nested());
        select(cx, &h, row("other"));
        assert!(open(cx, &h, "other"));
        hold_open(cx, &h, "z.yml", "one");
        let two = middle(cx, h.win, row("one/two"));
        move_held(cx, h.win, two);
        rest_open(cx, &h, "one/two", two);
        if cancel {
            let before = files_of(&h.root);
            cx.simulate_keystrokes(h.win, "escape");
            frame(cx, h.win);
            assert_eq!(files_of(&h.root), before);
        } else {
            let x = middle(cx, h.win, row("x.yml"));
            move_held(cx, h.win, x);
            assert!(open(cx, &h, "one"), "below it, it waits for the end");
            release_held(cx, h.win, x);
            frame(cx, h.win);
            assert_eq!(
                top_level(cx, &h),
                ["one", "other", "x.yml", "z.yml", "y.yml"]
            );
        }
        ticks(cx, h.win, 5);
        assert!(!open(cx, &h, "one") && !open(cx, &h, "one/two"));
        assert!(open(cx, &h, "other"), "opened by hand");
        assert_eq!(saved(cx, &h), ["other"]);
    }
}

#[gpui_kit::test]
fn nothing_is_saved_while_a_folder_is_held_open(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    select(cx, &h, row("other"));
    hold_open(cx, &h, "z.yml", "one");
    // Any change rebuilds the list and saves what is open.
    let new = h.root.join("one/new.yml");
    std::fs::write(&new, request("New", "http://x/n")).unwrap();
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, Command::Reload(vec![new]), cx);
    });
    frame(cx, h.win);
    assert!(shown(cx, h.win, row("one/new.yml")));
    assert_eq!(saved(cx, &h), ["other"]);
    assert_eq!(
        h.view.read_with(cx, |s, _| s.expanded_paths(&h.root)).len(),
        2
    );
}

#[gpui_kit::test]
fn moving_up_closes_it_and_moving_down_shifts_no_row(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    let other = hold_open(cx, &h, "z.yml", "other");
    let y = middle(cx, h.win, row("y.yml"));
    move_held(cx, h.win, y);
    ticks(cx, h.win, 40);
    assert!(open(cx, &h, "other"));
    assert_eq!(middle(cx, h.win, row("y.yml")), y);
    // Back on its own row it is still the one that was held open.
    move_held(cx, h.win, other);
    ticks(cx, h.win, 5);
    assert!(open(cx, &h, "other"));
    let one = middle(cx, h.win, row("one"));
    move_held(cx, h.win, one);
    tick(cx, h.win);
    assert!(!open(cx, &h, "other"));
    assert_eq!(middle(cx, h.win, row("one")), one);
}

#[gpui_kit::test]
fn leaving_the_list_closes_it(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    hold_open(cx, &h, "z.yml", "other");
    let list = bounds(cx, h.win, "sidebar-tree");
    let above = point(list.center().x, list.top() - list.size.height * 0.3);
    let out = if above.y > gpui_kit::px(0.) {
        above
    } else {
        point(list.center().x, gpui_kit::px(1.))
    };
    move_held(cx, h.win, out);
    tick(cx, h.win);
    assert!(!open(cx, &h, "other"));
}

#[gpui_kit::test]
fn collapsing_everything_closes_a_folder_held_open(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    hold_open(cx, &h, "z.yml", "one");
    cx.update_window(h.win, |_, w, cx| {
        h.view
            .update(cx, |s, cx| s.collapse_all(&CollapseAll, w, cx));
    })
    .unwrap();
    assert!(!open(cx, &h, "one"));
}

// A set's members can be out of sight in a closed folder, with the focus row among them.
#[gpui_kit::test]
fn a_hidden_selection_survives_opening_and_closing(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    select(cx, &h, row("one"));
    select(cx, &h, row("y.yml"));
    secondary_click(cx, h.win, row("one/a.yml"));
    let keys = |cx: &mut TestAppContext| h.view.read_with(cx, |s, _| s.multi_keys());
    let set = keys(cx);
    assert_eq!(set.len(), 2);
    cx.update_window(h.win, |_, w, cx| {
        h.view
            .update(cx, |s, cx| s.collapse_all(&CollapseAll, w, cx));
    })
    .unwrap();
    frame(cx, h.win);
    let selected = |cx: &mut TestAppContext| h.view.read_with(cx, |s, cx| s.selected(cx));
    assert_eq!((selected(cx), keys(cx)), (None, set.clone()));
    // Dragging a member drags the set, which one takes: y goes in and a is there already.
    hold_open(cx, &h, "y.yml", "one");
    assert_eq!((selected(cx), keys(cx)), (None, set.clone()));
    cx.simulate_keystrokes(h.win, "escape");
    frame(cx, h.win);
    assert!(!open(cx, &h, "one"));
    assert_eq!((selected(cx), keys(cx)), (None, set));
    select(cx, &h, row("one"));
    assert!(open(cx, &h, "one"));
}

#[gpui_kit::test]
fn a_row_that_cannot_land_opens_nothing(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, nested());
    select(cx, &h, row("one"));
    let two = middle(cx, h.win, row("one/two"));
    let wobble = point(two.x + gpui_kit::px(20.), two.y);
    hold_drag(cx, h.win, row("one/two"), wobble);
    assert_eq!(mark(cx, &h), None);
    ticks(cx, h.win, 60);
    assert!(!open(cx, &h, "one/two"), "its own row");
    // A folder below the closed row, dragged over the folder it already lies in.
    let own = middle(cx, h.win, row("one/two"));
    cx.simulate_keystrokes(h.win, "escape");
    frame(cx, h.win);
    hold_drag(cx, h.win, row("one"), own);
    ticks(cx, h.win, 60);
    assert!(!open(cx, &h, "one/two"), "inside the dragged folder");
    cx.simulate_keystrokes(h.win, "escape");
    frame(cx, h.win);

    // A set that holds the folder itself is refused there.
    select(cx, &h, row("other"));
    select(cx, &h, row("other"));
    assert!(!open(cx, &h, "other"));
    secondary_click(cx, h.win, row("x.yml"));
    let other = middle(cx, h.win, row("other"));
    hold_drag(cx, h.win, row("x.yml"), other);
    ticks(cx, h.win, 60);
    assert!(!open(cx, &h, "other"), "a refused set");
    cx.simulate_keystrokes(h.win, "escape");
    frame(cx, h.win);

    // A row of another collection.
    let second = collection();
    h.ws.update(cx, |w, cx| w.open(second.path().to_path_buf(), cx));
    frame(cx, h.win);
    let other = middle(cx, h.win, row("other"));
    hold_drag(cx, h.win, node_id(1, &ip("a.yml")), other);
    ticks(cx, h.win, 60);
    assert!(!open(cx, &h, "other"), "a row of another collection");
    let before = cx
        .update_window(h.win, |_, w, cx| w.notifications(cx).len())
        .unwrap();
    release_held(cx, h.win, other);
    frame(cx, h.win);
    let after = cx
        .update_window(h.win, |_, w, cx| w.notifications(cx).len())
        .unwrap();
    assert_eq!(after, before + 1, "the notice stays");
}

// The rows a hold adds can make the list scroll under a pointer that rests near its lower edge.
#[gpui_kit::test]
fn a_folder_opened_on_the_last_row_does_not_scroll_away_at_once(cx: &mut TestAppContext) {
    for (scale, height) in [(2., 1046.), (1.5, 700.), (1.5, 701.), (1.5, 702.)] {
        last_row_opens(cx, scale, height);
    }
}

fn last_row_opens(cx: &mut TestAppContext, scale: f32, height: f32) {
    let mut files = vec![("opencollection.yml", ROOT.to_string())];
    let inside = |name: String| -> &'static str { Box::leak(name.into_boxed_str()) };
    for i in 0..80 {
        files.push((inside(format!("f/r{i:02}.yml")), request("R", "http://x/r")));
    }
    files.push(("f/folder.yml", folder("F")));
    files.push(("g/folder.yml", folder("G")));
    files.push(("g/q.yml", request("Q", "http://x/q")));
    let h = open_sidebar_with(cx, files);
    cx.simulate_window_scale_factor_change(h.win, scale);
    let room = gpui_kit::size(gpui_kit::px(800.), gpui_kit::px(height));
    cx.simulate_window_resize(h.win, room);
    frame(cx, h.win);
    select(cx, &h, row("f"));
    let handle = crate::sidebar_drag_scroll::scroll_handle(cx, &h.view);
    handle.set_offset(point(gpui_kit::px(0.), -handle.max_offset().y));
    frame(cx, h.win);
    let g = middle(cx, h.win, row("g"));
    assert!(
        handle.bounds().bottom() - g.y < gpui_kit::px(20.),
        "the last row"
    );
    let near = cx
        .update_window(h.win, |_, w, _| {
            (40..80).rev().find_map(|i| {
                let id = row(&format!("f/r{i:02}.yml"));
                w.try_find(id.clone()).map(|_| id)
            })
        })
        .unwrap()
        .unwrap();
    let end = handle.offset().y;
    hold_drag(cx, h.win, near, g);
    let mut waited = 0;
    while !open(cx, &h, "g") {
        tick(cx, h.win);
        waited += 1;
        assert!(waited < 40, "it opens at the list's end too");
    }
    ticks(cx, h.win, 12);
    assert_eq!(handle.offset().y, end, "it stays put for the usual wait");
    ticks(cx, h.win, 40);
    assert!(handle.offset().y < end, "and then scrolls to what it holds");
    crate::support::release_held(cx, h.win, g);
}
