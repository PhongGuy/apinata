//! A drag in the sidebar: its mark follows the list, the list scrolls near its edges, and
//! everything that ends the drag.

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use apinata_app::app::AppState;
use apinata_app::command::Command;
use apinata_app::settings::Density;
use apinata_app::sidebar::Sidebar;
use apinata_app::sidebar::drag::{RowAt, row_at};
use apinata_app::sidebar::drop::DropZone;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, InputEvent as _, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, ScrollHandle,
    SharedString, TestAppContext, point, px,
};
use support::*;

pub(crate) fn bounds(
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

// `n` requests at the top level, r000.yml and on.
pub(crate) fn requests(n: usize) -> Vec<(&'static str, String)> {
    let mut files = vec![("opencollection.yml", ROOT.to_string())];
    files.extend((0..n).map(|i| {
        let path: &'static str = Box::leak(format!("r{i:03}.yml").into_boxed_str());
        (path, request(&path[..4], "http://x/0"))
    }));
    files
}

pub(crate) fn scroll_handle(cx: &mut TestAppContext, view: &Entity<Sidebar>) -> ScrollHandle {
    view.read_with(cx, |s, cx| {
        let handle = s.tree().read(cx).scroll_handle();
        handle.0.borrow().base_handle.clone()
    })
}

pub(crate) fn mark(
    cx: &mut TestAppContext,
    h: &SidebarHarness,
) -> Option<(SharedString, DropZone)> {
    h.view.read_with(cx, |s, _| s.hover())
}

/// Every file under `root` with its bytes.
pub(crate) fn files_of(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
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

// The row painted at `at`, topmost last as the list stacks them.
fn painted_at(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    ids: &[SharedString],
    at: Point<Pixels>,
) -> Option<(SharedString, Bounds<Pixels>)> {
    cx.update_window(win, |_, w, _| {
        (ids.iter().rev())
            .filter_map(|id| Some((id.clone(), w.try_find(id.clone())?.bounds())))
            .find(|(_, b)| b.contains(&at))
    })
    .unwrap()
}

#[gpui_kit::test]
fn row_at_matches_the_painted_rows(cx: &mut TestAppContext) {
    let col = long_collection(80);
    let s = started(cx, &col);
    let view = s.shell.read_with(cx, |sh, _| sh.sidebar().clone());
    let mut ids = vec![row("")];
    ids.extend((0..80).map(|i| row(&format!("r{i:02}.yml"))));
    for zoom in [0.5, 1.1, 2.0] {
        for density in [Density::Compact, Density::Default, Density::Comfortable] {
            cx.update(|cx| {
                let settings = cx.global::<AppState>().settings.clone();
                settings.update(cx, |p, cx| {
                    p.update(cx, |st| {
                        st.zoom = zoom;
                        st.density = density;
                    })
                });
            });
            frame(cx, s.win);
            let handle = scroll_handle(cx, &view);
            handle.set_offset(point(px(0.), px(-37.)));
            frame(cx, s.win);
            let height = bounds(cx, s.win, row("r10.yml")).size.height;
            let list = handle.bounds();
            let mut y = list.top() + px(0.25);
            let mut seen = 0;
            while y < list.bottom() {
                let at = point(list.center().x, y);
                let painted = painted_at(cx, s.win, &ids, at);
                match row_at(y, list, handle.offset().y, height, ids.len()) {
                    RowAt::Row(ix, b) => {
                        let (id, p) = painted.expect("a painted row");
                        assert_eq!(id, ids[ix], "{zoom} {density:?} at {y:?}");
                        assert!((p.top() - b.top()).abs() < px(0.51), "{p:?} {b:?}");
                        assert!((p.bottom() - b.bottom()).abs() < px(0.51), "{p:?} {b:?}");
                        seen += 1;
                    }
                    other => assert_eq!(painted, None, "{other:?}"),
                }
                y += px(3.);
            }
            assert!(seen > 20, "{zoom} {density:?}: {seen}");
        }
    }
}

#[test]
fn row_at_tells_the_space_and_the_outside_apart() {
    let view = Bounds::new(point(px(10.), px(100.)), gpui_kit::size(px(200.), px(300.)));
    let at = |y: f32| row_at(px(y), view, px(0.), px(20.), 3);
    assert!(matches!(at(100.), RowAt::Row(0, _)));
    assert!(matches!(at(159.), RowAt::Row(2, _)));
    assert_eq!(at(160.), RowAt::Space);
    assert_eq!(at(399.), RowAt::Space);
    assert_eq!(at(400.), RowAt::Outside);
    assert_eq!(at(99.), RowAt::Outside);
}

// The mark of a drag held still over the row painted at `at`.
fn mark_is_on_the_row_at(
    cx: &mut TestAppContext,
    h: &SidebarHarness,
    ids: &[SharedString],
    at: Point<Pixels>,
) {
    let under = painted_at(cx, h.win, ids, at).map(|(id, _)| id);
    let marked = mark(cx, h).map(|(id, _)| id);
    assert!(marked.is_some() && marked == under, "{marked:?} {under:?}");
}

#[gpui_kit::test]
fn a_reload_under_a_still_pointer_moves_the_mark(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(6));
    let at = bounds(cx, h.win, row("r003.yml")).center();
    hold_drag(cx, h.win, row("r000.yml"), at);
    assert_eq!(mark(cx, &h), Some((row("r003.yml"), DropZone::After)));
    let gone = h.root.join("r001.yml");
    std::fs::remove_file(&gone).unwrap();
    h.ws.update(cx, |w, cx| {
        w.send(&h.root, Command::Reload(vec![gone]), cx);
    });
    frame(cx, h.win);
    assert_eq!(mark(cx, &h), Some((row("r004.yml"), DropZone::After)));
    release_held(cx, h.win, at);
    frame(cx, h.win);
    assert_eq!(
        crate::sidebar_drop::top_level(cx, &h),
        ["r002.yml", "r003.yml", "r004.yml", "r000.yml", "r005.yml"]
    );
}

pub(crate) fn wheel(cx: &mut TestAppContext, win: AnyWindowHandle, at: Point<Pixels>, dy: f32) {
    cx.update_window(win, |_, w, cx| {
        let event = ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        };
        w.dispatch_event(event.to_platform_input(), cx);
    })
    .unwrap();
    frame(cx, win);
}

#[gpui_kit::test]
fn a_wheel_during_a_drag_moves_the_mark(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(120));
    let ids: Vec<_> = (0..120).map(|i| row(&format!("r{i:03}.yml"))).collect();
    let list = scroll_handle(cx, &h.view).bounds();
    let at = list.center();
    hold_drag(cx, h.win, row("r000.yml"), at);
    let before = mark(cx, &h);
    mark_is_on_the_row_at(cx, &h, &ids, at);
    wheel(cx, h.win, at, -95.);
    assert_ne!(mark(cx, &h), before);
    mark_is_on_the_row_at(cx, &h, &ids, at);
}

fn event_move(at: Point<Pixels>, button: Option<MouseButton>) -> gpui_kit::PlatformInput {
    MouseMoveEvent {
        position: at,
        pressed_button: button,
        modifiers: Default::default(),
    }
    .to_platform_input()
}

fn event_up(at: Point<Pixels>) -> gpui_kit::PlatformInput {
    MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
    }
    .to_platform_input()
}

// No frame between the last move and the release: what was on the screen is still the old mark.
#[gpui_kit::test]
fn a_release_before_its_mark_is_drawn_moves_nothing(cx: &mut TestAppContext) {
    let mut files = sidebar_files();
    files.push(("zoo/folder.yml", folder("Zoo")));
    let h = open_sidebar_with(cx, files);
    let before = files_of(&h.root);
    let target = bounds(cx, h.win, row("zoo"));
    let spot = |down: f32| point(target.center().x, target.top() + target.size.height * down);
    let space = bounds(cx, h.win, "sidebar-drop-space").center();
    for (shown, released) in [
        (spot(0.1), spot(0.5)),
        (space, spot(0.5)),
        (spot(0.5), space),
    ] {
        hold_drag(cx, h.win, row("users"), shown);
        cx.update_window(h.win, |_, w, cx| {
            w.dispatch_event(event_move(released, Some(MouseButton::Left)), cx);
            w.dispatch_event(event_up(released), cx);
        })
        .unwrap();
        frame(cx, h.win);
        assert_eq!(files_of(&h.root), before, "{shown:?} to {released:?}");
        assert!(!h.view.read_with(cx, |s, cx| s.can_undo_in_tree(cx)));
    }
}

// The list applies such a scroll while it lays out, after the mark was set for that frame.
#[gpui_kit::test]
fn a_scroll_the_list_makes_itself_moves_the_mark(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(120));
    let ids: Vec<_> = (0..120).map(|i| row(&format!("r{i:03}.yml"))).collect();
    let at = scroll_handle(cx, &h.view).bounds().center();
    hold_drag(cx, h.win, row("r000.yml"), at);
    let before = mark(cx, &h);
    let tree = h.view.read_with(cx, |s, _| s.tree().clone());
    tree.update(cx, |t, cx| {
        t.scroll_to_item(60, gpui_kit::ScrollStrategy::Top);
        cx.notify();
    });
    assert_ne!(mark(cx, &h), before);
    mark_is_on_the_row_at(cx, &h, &ids, at);
}
