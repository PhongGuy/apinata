//! A drag in the sidebar: its mark follows the list, the list scrolls near its edges, and
//! everything that ends the drag.

use crate::support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use apinata_app::app::AppState;
use apinata_app::command::Command;
use apinata_app::settings::Density;
use apinata_app::sidebar::Sidebar;
use apinata_app::sidebar::drag::{RowAt, edge_speed, row_at};
use apinata_app::sidebar::drop::DropZone;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, InputEvent as _, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, ScrollHandle,
    SharedString, TestAppContext, VisualTestContext, point, px,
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

fn dragging(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| cx.has_active_drag())
}

// Releases at `at` and checks that no file changed and no step was made.
fn release_moves_nothing(cx: &mut TestAppContext, h: &SidebarHarness, at: Point<Pixels>) {
    let before = files_of(&h.root);
    release_held(cx, h.win, at);
    frame(cx, h.win);
    assert_eq!(files_of(&h.root), before);
    assert!(!h.view.read_with(cx, |s, cx| s.can_undo_in_tree(cx)));
}

#[gpui_kit::test]
fn escape_ends_the_drag_and_keeps_the_filter(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let filter = h.view.read_with(cx, |s, _| s.filter().clone());
    cx.update_window(h.win, |_, w, cx| {
        filter.update(cx, |i, cx| i.focus(w, cx));
        w.input("st", cx);
    })
    .unwrap();
    frame(cx, h.win);
    let at = bounds(cx, h.win, row("status.yml")).center();
    hold_drag(cx, h.win, row("users/list.yml"), at);
    assert!(mark(cx, &h).is_some());
    cx.simulate_keystrokes(h.win, "escape");
    frame(cx, h.win);
    assert!(!dragging(cx));
    assert_eq!(mark(cx, &h), None);
    let text = |cx: &mut TestAppContext| filter.read_with(cx, |f, _| f.value().to_string());
    assert_eq!(text(cx), "st", "Escape ended the drag only");
    release_moves_nothing(cx, &h, at);
    cx.simulate_keystrokes(h.win, "escape");
    assert_eq!(text(cx), "", "with no drag it clears the filter as before");
}

// The button can come up where nothing reports it; the next move then has no button.
#[gpui_kit::test]
fn a_move_without_the_button_ends_the_drag(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let at = bounds(cx, h.win, row("status.yml")).center();
    hold_drag(cx, h.win, row("health.yml"), at);
    cx.update_window(h.win, |_, w, cx| {
        w.dispatch_event(event_move(at, None), cx);
    })
    .unwrap();
    frame(cx, h.win);
    assert!(!dragging(cx));
    assert_eq!(mark(cx, &h), None);
    release_moves_nothing(cx, &h, at);
}

#[gpui_kit::test]
fn losing_the_window_ends_the_drag(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    cx.update_window(h.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, h.win);
    let at = bounds(cx, h.win, row("status.yml")).center();
    hold_drag(cx, h.win, row("health.yml"), at);
    assert!(dragging(cx));
    VisualTestContext::from_window(h.win, cx).deactivate_window();
    frame(cx, h.win);
    assert!(!dragging(cx));
    assert_eq!(mark(cx, &h), None);
    release_moves_nothing(cx, &h, at);
}

fn toggle_sidebar(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.update_window(win, |_, w, cx| {
        w.dispatch_action(Box::new(apinata_app::keymap::ToggleSidebar), cx)
    })
    .unwrap();
    frame(cx, win);
}

// The app with health.yml held over status.yml, and that place.
fn held_in_the_app(
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, Started, Entity<Sidebar>, Point<Pixels>) {
    let files = sidebar_files();
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let col = write_tree(&files);
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, s.win);
    let view = s.shell.read_with(cx, |sh, _| sh.sidebar().clone());
    let at = bounds(cx, s.win, row("status.yml")).center();
    hold_drag(cx, s.win, row("health.yml"), at);
    assert!(view.read_with(cx, |s, _| s.hover()).is_some());
    (col, s, view, at)
}

// Every order of hiding, showing and what comes after, up to a release where the mark was.
#[gpui_kit::test]
fn hiding_the_sidebar_ends_the_drag(cx: &mut TestAppContext) {
    let mut wrong = Vec::new();
    for steps in [
        &["show", "escape"][..],
        &["show", "leave"],
        &["show"],
        &["escape", "show"],
        &["leave", "show"],
        &["move", "show"],
        &["release", "show"],
    ] {
        let (_col, s, view, at) = held_in_the_app(cx);
        let before = files_of(&s.root);
        toggle_sidebar(cx, s.win);
        assert!(!present(cx, s.win, "sidebar-view"));
        for step in steps {
            match *step {
                "show" => toggle_sidebar(cx, s.win),
                "escape" => cx.simulate_keystrokes(s.win, "escape"),
                "leave" => VisualTestContext::from_window(s.win, cx).deactivate_window(),
                "move" => move_held(cx, s.win, at),
                _ => release_held(cx, s.win, at),
            }
        }
        assert!(present(cx, s.win, "sidebar-view"));
        move_held(cx, s.win, at);
        let mark = view.read_with(cx, |s, _| s.hover());
        release_held(cx, s.win, at);
        frame(cx, s.win);
        let moved = files_of(&s.root) != before;
        if moved || mark.is_some() {
            wrong.push((steps, moved, mark));
        }
    }
    assert_eq!(wrong, [], "orders that moved a file or left a mark");
}

#[gpui_kit::test]
fn hiding_the_sidebar_takes_the_label_away_at_once(cx: &mut TestAppContext) {
    let (_col, s, _, _) = held_in_the_app(cx);
    toggle_sidebar(cx, s.win);
    assert!(!dragging(cx));
}

// The row's release and the file's arrival fall between two frames, so the sidebar has not yet
// drawn the end of its own drag when it is hidden.
#[gpui_kit::test]
fn hiding_the_sidebar_leaves_a_file_drag_alone(cx: &mut TestAppContext) {
    let (_col, s, view, at) = held_in_the_app(cx);
    cx.update_window(s.win, |_, w, cx| {
        let away = point(at.x + px(600.), at.y);
        w.dispatch_event(event_move(away, Some(MouseButton::Left)), cx);
        w.dispatch_event(event_up(away), cx);
        let entered = gpui_kit::FileDropEvent::Entered {
            position: at,
            paths: gpui_kit::ExternalPaths([std::env::temp_dir()].into_iter().collect()),
        };
        w.dispatch_event(entered.to_platform_input(), cx);
        w.dispatch_action(Box::new(apinata_app::keymap::ToggleSidebar), cx);
    })
    .unwrap();
    frame(cx, s.win);
    assert!(!present(cx, s.win, "sidebar-view"));
    assert!(dragging(cx), "the file is still dragged");
    toggle_sidebar(cx, s.win);
    assert_eq!(view.read_with(cx, |s, _| s.hover()), None, "it is no row");
}

const FRAME: Duration = Duration::from_millis(16);

/// Lets one frame of 16 ms pass, and returns how many frames had been asked for. Only what the
/// view asked to draw is drawn.
pub(crate) fn tick(cx: &mut TestAppContext, win: AnyWindowHandle) -> usize {
    cx.executor().advance_clock(FRAME);
    let asked = cx
        .update_window(win, |_, w, cx| w.simulate_next_frame(cx))
        .unwrap();
    cx.run_until_parked();
    asked
}

pub(crate) fn ticks(cx: &mut TestAppContext, win: AnyWindowHandle, n: usize) {
    for _ in 0..n {
        tick(cx, win);
    }
}

fn row_ids(n: usize) -> Vec<SharedString> {
    (0..n).map(|i| row(&format!("r{i:03}.yml"))).collect()
}

fn offset(cx: &mut TestAppContext, h: &SidebarHarness) -> f32 {
    scroll_handle(cx, &h.view).offset().y.as_f32()
}

// A place `inside` px above the list's lower edge.
fn low_edge(cx: &mut TestAppContext, h: &SidebarHarness, inside: f32) -> Point<Pixels> {
    let list = scroll_handle(cx, &h.view).bounds();
    point(list.center().x, list.bottom() - px(inside))
}

#[test]
fn edge_speed_grows_toward_the_edge_and_is_zero_between() {
    let view = Bounds::new(point(px(0.), px(100.)), gpui_kit::size(px(200.), px(400.)));
    let speed = |y: f32| edge_speed(px(y), view, px(20.));
    for y in [120., 300., 480.] {
        assert_eq!(speed(y), 0., "between the zones, at {y}");
    }
    assert!(
        (speed(480.1) - 3.).abs() < 0.1,
        "slow where the zone starts"
    );
    assert!(
        (speed(119.9) + 3.).abs() < 0.1,
        "the top scrolls the other way"
    );
    let down: Vec<f32> = [481., 485., 490., 495., 500.].map(speed).to_vec();
    assert!(down.is_sorted_by(|a, b| a < b), "{down:?}");
    assert_eq!((speed(500.), speed(100.)), (30., -30.));
    assert_eq!(
        (speed(519.), speed(81.)),
        (30., -30.),
        "one zone past the edge"
    );
    assert_eq!((speed(521.), speed(79.)), (0., 0.), "further out");
    // A list two rows high still has a middle where nothing scrolls.
    let short = Bounds::new(point(px(0.), px(0.)), gpui_kit::size(px(200.), px(40.)));
    let speed = |y: f32| edge_speed(px(y), short, px(20.));
    assert_eq!((speed(11.), speed(20.), speed(29.)), (0., 0., 0.));
    assert!(speed(9.) < 0. && speed(31.) > 0.);
}

#[gpui_kit::test]
fn a_still_pointer_at_the_edge_scrolls_after_the_wait(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(120));
    let at = low_edge(cx, &h, 2.);
    hold_drag(cx, h.win, row("r000.yml"), at);
    ticks(cx, h.win, 14);
    assert_eq!(offset(cx, &h), 0., "still waiting");
    ticks(cx, h.win, 40);
    let near = offset(cx, &h);
    assert!(near < -100., "{near}");
    // Away from the edge it stops at once, and no further frame is asked for.
    let list = scroll_handle(cx, &h.view).bounds();
    move_held(cx, h.win, list.center());
    let stopped = offset(cx, &h);
    ticks(cx, h.win, 30);
    assert_eq!(offset(cx, &h), stopped);
    assert_eq!(tick(cx, h.win), 0);
    let high = point(list.center().x, list.top() + px(2.));
    move_held(cx, h.win, high);
    ticks(cx, h.win, 40);
    assert!(offset(cx, &h) > stopped, "the top edge scrolls back");
}

#[gpui_kit::test]
fn a_drag_begun_on_the_last_row_does_not_scroll_at_once(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(120));
    let at = low_edge(cx, &h, 3.);
    let ids = row_ids(120);
    frame(cx, h.win);
    let (last, b) = painted_at(cx, h.win, &ids, at).unwrap();
    // A press takes the row's middle, and the pointer passes the zone on its way up.
    let from = point(b.center().x, b.center().y.min(at.y));
    hold_drag(cx, h.win, last, from + point(px(9.), px(0.)));
    ticks(cx, h.win, 8);
    let up = scroll_handle(cx, &h.view).bounds().center();
    move_held(cx, h.win, up);
    ticks(cx, h.win, 40);
    assert_eq!(offset(cx, &h), 0.);
}

#[gpui_kit::test]
fn the_mark_is_on_the_row_under_the_pointer_in_every_frame(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(120));
    let ids = row_ids(120);
    let at = low_edge(cx, &h, 9.);
    hold_drag(cx, h.win, row("r000.yml"), at);
    let mut marks = std::collections::HashSet::new();
    for _ in 0..120 {
        tick(cx, h.win);
        mark_is_on_the_row_at(cx, &h, &ids, at);
        marks.insert(mark(cx, &h).unwrap().0);
    }
    assert!(marks.len() > 5, "it scrolled: {marks:?}");
}

// The top-level requests in the order their files' own numbers give.
fn order_on_disk(root: &Path) -> Vec<String> {
    let mut found: Vec<(u32, String)> = (files_of(root).into_iter())
        .filter(|(p, _)| p.file_name().unwrap() != "opencollection.yml")
        .map(|(p, text)| {
            let text = String::from_utf8(text).unwrap();
            let line = text.lines().find(|l| l.starts_with("  seq: ")).unwrap();
            let seq = line["  seq: ".len()..].parse().unwrap();
            (seq, p.file_name().unwrap().to_string_lossy().into_owned())
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, name)| name).collect()
}

#[gpui_kit::test]
fn a_release_while_scrolling_lands_where_the_mark_was(cx: &mut TestAppContext) {
    let mut files = requests(90);
    for (i, (_, text)) in files.iter_mut().enumerate().skip(1) {
        *text = text.replace("seq: 1\n", &format!("seq: {i}\n"));
    }
    let h = open_sidebar_with(cx, files);
    for (moved, after) in [("r000.yml", 31), ("r001.yml", 40), ("r002.yml", 47)] {
        scroll_handle(cx, &h.view).set_offset(point(px(0.), px(0.)));
        frame(cx, h.win);
        let at = low_edge(cx, &h, 6.);
        hold_drag(cx, h.win, row(moved), at);
        ticks(cx, h.win, after);
        let before = offset(cx, &h);
        assert!(before < 0., "it is scrolling");
        let (onto, zone) = mark(cx, &h).unwrap();
        release_held(cx, h.win, at);
        frame(cx, h.win);
        let order = order_on_disk(&h.root);
        let place = |name: &str| order.iter().position(|n| n == name).unwrap();
        let onto = onto.strip_prefix("0:").unwrap();
        let want = match zone {
            DropZone::Before => place(moved) + 1 == place(onto),
            _ => place(onto) + 1 == place(moved),
        };
        assert!(want, "{moved} {zone:?} {onto}: {order:?}");
        assert_eq!(order.len(), 90);
    }
}

#[gpui_kit::test]
fn scrolling_asks_for_no_frame_at_either_end(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(80));
    let list = scroll_handle(cx, &h.view).bounds();
    let high = point(list.center().x, list.top() + px(2.));
    hold_drag(cx, h.win, row("r009.yml"), high);
    ticks(cx, h.win, 3);
    assert_eq!(tick(cx, h.win), 0, "already at the top");
    let low = low_edge(cx, &h, 1.);
    move_held(cx, h.win, low);
    let mut count = 0;
    while tick(cx, h.win) > 0 {
        count += 1;
        assert!(count < 1000, "it never stops");
    }
    let handle = scroll_handle(cx, &h.view);
    assert!(handle.max_offset().y > px(0.));
    assert_eq!(handle.offset().y, -handle.max_offset().y);
}

#[gpui_kit::test]
fn a_release_outside_the_list_moves_nothing_and_stops(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, requests(120));
    let handle = scroll_handle(cx, &h.view);
    handle.set_offset(point(px(0.), px(-1500.)));
    frame(cx, h.win);
    let list = handle.bounds();
    let from = row_ids(120);
    let (from, _) = painted_at(cx, h.win, &from, list.center()).unwrap();
    let above = point(list.center().x, list.top() - px(5.));
    hold_drag(cx, h.win, from, above);
    ticks(cx, h.win, 30);
    assert!(
        handle.offset().y > px(-1500.),
        "it scrolls from just outside"
    );
    assert_eq!(mark(cx, &h), None, "but marks nothing there");
    release_moves_nothing(cx, &h, above);
    let stopped = handle.offset().y;
    ticks(cx, h.win, 30);
    assert_eq!(handle.offset().y, stopped);
}

// A key press makes gpui treat nothing as hovered until the pointer moves again.
#[gpui_kit::test]
fn a_release_after_a_key_press_lands_on_the_mark(cx: &mut TestAppContext) {
    for onto in ["users", "space"] {
        let h = open_sidebar(cx);
        let at = match onto {
            "space" => bounds(cx, h.win, "sidebar-drop-space").center(),
            _ => bounds(cx, h.win, row("users")).center(),
        };
        hold_drag(cx, h.win, row("health.yml"), at);
        let marks =
            |cx: &mut TestAppContext| h.view.read_with(cx, |s, _| (s.hover(), s.drop_space()));
        let shown = marks(cx);
        assert_ne!(shown, (None, None));
        cx.simulate_keystrokes(h.win, "a");
        assert!(dragging(cx));
        assert_eq!(marks(cx), shown);
        release_held(cx, h.win, at);
        frame(cx, h.win);
        let order = crate::sidebar_drop::top_level(cx, &h);
        match onto {
            "space" => assert_eq!(order.last().unwrap(), "health.yml"),
            _ => assert!(h.root.join("users/health.yml").exists()),
        }
    }
}

// At a fractional display scale the list's exact end and the rounded one it is laid out at differ
// for some heights.
#[gpui_kit::test]
fn scrolling_stops_at_the_end_at_a_fractional_scale(cx: &mut TestAppContext) {
    for scale in [1.5, 1.75] {
        for height in 700..706 {
            let h = open_sidebar_with(cx, requests(80));
            cx.simulate_window_scale_factor_change(h.win, scale);
            cx.simulate_window_resize(h.win, gpui_kit::size(px(800.), px(height as f32)));
            frame(cx, h.win);
            let handle = scroll_handle(cx, &h.view);
            handle.set_offset(point(px(0.), -handle.max_offset().y + px(60.)));
            frame(cx, h.win);
            let low = low_edge(cx, &h, 1.);
            let from = painted_at(cx, h.win, &row_ids(80), handle.bounds().center());
            hold_drag(cx, h.win, from.unwrap().0, low);
            ticks(cx, h.win, 60);
            let short = handle.offset().y + handle.max_offset().y;
            assert!(
                short.abs() < px(0.02),
                "it stopped {short:?} before the end"
            );
            for _ in 0..30 {
                assert_eq!(tick(cx, h.win), 0, "at {scale}, {height} px high");
            }
            release_held(cx, h.win, low);
        }
    }
}

// Presses on `id` and makes the one move that starts its drag, with no frame drawn after it.
fn begin_drag(w: &mut gpui_kit::Window, cx: &mut gpui_kit::App, id: SharedString) {
    let at = w.find(id).bounds().center();
    w.dispatch_event(event_move(at, None), cx);
    let down = gpui_kit::MouseDownEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    };
    w.dispatch_event(down.to_platform_input(), cx);
    let moved = point(at.x + px(5.), at.y);
    w.dispatch_event(event_move(moved, Some(MouseButton::Left)), cx);
}

#[gpui_kit::test]
fn escape_right_after_a_drag_starts_ends_it(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        begin_drag(w, cx, row("health.yml"));
    })
    .unwrap();
    assert!(dragging(cx));
    cx.simulate_keystrokes(h.win, "escape");
    assert!(!dragging(cx));
}

// Without a frame between two drags, the second must not be taken for the first.
#[gpui_kit::test]
fn a_second_drag_before_a_frame_has_its_own_marks(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let users = bounds(cx, h.win, row("users")).center();
    let into = point(users.x + px(20.), users.y);
    hold_drag(cx, h.win, row("users"), into);
    assert!(dragging(cx));
    assert_eq!(mark(cx, &h), None, "a folder can't go into itself");
    cx.update_window(h.win, |_, w, cx| {
        w.dispatch_event(event_up(into), cx);
        begin_drag(w, cx, row("health.yml"));
        w.dispatch_event(event_move(into, Some(MouseButton::Left)), cx);
    })
    .unwrap();
    assert_eq!(mark(cx, &h), Some((row("users"), DropZone::Inside)));
}
