//! What a drag paints on the row under it, also on a row that is selected.

use crate::sidebar_trash::press;
use crate::support;

use apinata_app::sidebar::drop::DropZone;
use apinata_app::theme::{DARK, HC_DARK, HC_LIGHT, LIGHT};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, ElementId, Hsla, Pixels, Point, Quad, SharedString, TestAppContext,
    point, px,
};
use support::*;

const LINE: &str = "sidebar-drop-line";

fn bounds(cx: &mut TestAppContext, h: &SidebarHarness, id: impl Into<ElementId>) -> Bounds<Pixels> {
    let id = id.into();
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        w.find(id).bounds()
    })
    .unwrap()
}

fn click_row(cx: &mut TestAppContext, h: &SidebarHarness, id: SharedString) {
    cx.update_window(h.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, h.win);
}

// A place in the row `id`, `down` of its height from its top.
fn spot(cx: &mut TestAppContext, h: &SidebarHarness, id: SharedString, down: f32) -> Point<Pixels> {
    let b = bounds(cx, h, id);
    point(b.center().x, b.top() + b.size.height * down)
}

fn members(cx: &mut TestAppContext, h: &SidebarHarness) -> usize {
    h.view.read_with(cx, |s, _| s.multi_keys().len())
}

// The fill the eye sees at the middle of `id`: the last one painted there, whatever is under it.
fn top_fill(cx: &mut TestAppContext, h: &SidebarHarness, id: SharedString) -> Option<Hsla> {
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        let (at, scale) = (w.find(id).bounds().center(), w.scale_factor());
        let covers = |q: &Quad| {
            let b = q.bounds.intersect(&q.content_mask.bounds);
            let (x, y) = (at.x.as_f32() * scale, at.y.as_f32() * scale);
            (b.left().0..b.right().0).contains(&x) && (b.top().0..b.bottom().0).contains(&y)
        };
        (w.painted_quads().iter().filter(|q| covers(q)))
            .filter_map(|q| q.background.as_solid())
            .rfind(|c| c.a > 0.)
    })
    .unwrap()
}

fn assert_line_on_edge(
    cx: &mut TestAppContext,
    h: &SidebarHarness,
    id: SharedString,
    zone: DropZone,
) {
    let hover = h.view.read_with(cx, |s, _| s.hover());
    assert_eq!(hover, Some((id.clone(), zone)));
    let (line, row) = (bounds(cx, h, LINE), bounds(cx, h, id));
    assert!(
        (line.left() - row.left()).abs() < px(0.5),
        "{line:?} {row:?}"
    );
    assert!(
        (line.right() - row.right()).abs() < px(0.5),
        "{line:?} {row:?}"
    );
    let off = match zone {
        DropZone::Before => line.top() - row.top(),
        _ => line.bottom() - row.bottom(),
    };
    assert!(off.abs() < px(0.5), "{zone:?}: {line:?} {row:?}");
    let (accent, under) = cx.update(|cx| (cx.theme().primary, cx.theme().list_active));
    assert_eq!(top_fill(cx, h, LINE.into()), Some(accent));
    assert!(contrast(accent, under) >= 3.);
}

#[gpui_kit::test]
fn a_selected_folder_shows_that_it_takes_the_drop(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    click_row(cx, &h, row("users"));
    for theme in [DARK, LIGHT, HC_DARK, HC_LIGHT] {
        use_theme(cx, theme);
        let (fill, active) = cx.update(|cx| (cx.theme().drop_target, cx.theme().list_active));
        assert_ne!(fill, active);
        assert_eq!(
            top_fill(cx, &h, row("users")),
            Some(active),
            "{theme}: selected"
        );
        let at = spot(cx, &h, row("users"), 0.5);
        hold_drag(cx, h.win, row("health.yml"), at);
        assert_eq!(
            top_fill(cx, &h, row("users")),
            Some(fill),
            "{theme}: a target"
        );
        let away = bounds(cx, &h, "sidebar-filter").center();
        move_held(cx, h.win, away);
        assert_eq!(
            top_fill(cx, &h, row("users")),
            Some(active),
            "{theme}: left"
        );
        release_held(cx, h.win, away);
    }
}

#[gpui_kit::test]
fn a_selected_rows_line_stands_on_its_edge(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    click_row(cx, &h, row("status.yml"));
    for theme in [DARK, LIGHT, HC_DARK, HC_LIGHT] {
        use_theme(cx, theme);
        for (down, zone) in [(0.1, DropZone::Before), (0.9, DropZone::After)] {
            let at = spot(cx, &h, row("status.yml"), down);
            hold_drag(cx, h.win, row("health.yml"), at);
            assert_line_on_edge(cx, &h, row("status.yml"), zone);
            let away = bounds(cx, &h, "sidebar-filter").center();
            move_held(cx, h.win, away);
            assert!(!present(cx, h.win, LINE));
            release_held(cx, h.win, away);
        }
    }
}

// A row can join the set while a drag is held over it, by the keys that extend the selection.
#[gpui_kit::test]
fn a_member_of_a_set_shows_the_fill_and_the_line(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    for theme in [DARK, LIGHT, HC_DARK, HC_LIGHT] {
        use_theme(cx, theme);
        let fill = cx.update(|cx| cx.theme().drop_target);
        for (target, down) in [("users", 0.5), ("health.yml", 0.1)] {
            click_row(cx, &h, row(target));
            let at = spot(cx, &h, row(target), down);
            hold_drag(cx, h.win, row("ws.yml"), at);
            focus_tree(cx, &h);
            press(cx, &h, "shift-down");
            assert_eq!(members(cx, &h), 2, "{theme}: {target} is a member");
            if target == "users" {
                assert_eq!(top_fill(cx, &h, row(target)), Some(fill), "{theme}");
            } else {
                assert_line_on_edge(cx, &h, row(target), DropZone::Before);
            }
            let away = bounds(cx, &h, "sidebar-filter").center();
            move_held(cx, h.win, away);
            release_held(cx, h.win, away);
            press(cx, &h, "escape");
        }
    }
}

// A nested row's line starts at the row's edge too, not at its indent.
#[gpui_kit::test]
fn a_nested_rows_line_spans_the_row(cx: &mut TestAppContext) {
    let h = open_sidebar_with(cx, range_files());
    click_row(cx, &h, row("f"));
    click_row(cx, &h, row("a.yml"));
    let at = spot(cx, &h, row("f/z.yml"), 0.9);
    hold_drag(cx, h.win, row("f/x.yml"), at);
    assert_line_on_edge(cx, &h, row("f/z.yml"), DropZone::After);
}

#[gpui_kit::test]
fn a_rows_line_does_not_come_back_after_a_hidden_release(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("A", "http://x/a")),
        ("b.yml", &request("B", "http://x/b")),
    ]);
    let s = started(cx, &col);
    let at = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            let b = w.find(row("b.yml")).bounds();
            point(b.center().x, b.top() + b.size.height * 0.9)
        })
        .unwrap();
    hold_drag(cx, s.win, row("a.yml"), at);
    assert!(present(cx, s.win, LINE));
    file_drag_after_a_hidden_release(cx, s.win, at);
    assert!(!present(cx, s.win, LINE));
}

#[gpui_kit::test]
fn a_folders_fill_does_not_come_back_after_a_hidden_release(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("F")),
        ("a.yml", &request("A", "http://x/a")),
    ]);
    let s = started(cx, &col);
    let at = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.find(row("f")).bounds().center()
        })
        .unwrap();
    let fill = cx.update(|cx| cx.theme().drop_target);
    hold_drag(cx, s.win, row("a.yml"), at);
    assert!(filled(cx, s.win, row("f"), fill));
    file_drag_after_a_hidden_release(cx, s.win, at);
    assert!(!filled(cx, s.win, row("f"), fill));
}
