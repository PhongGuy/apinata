//! The label that follows the pointer while a sidebar row is dragged.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::style::{SPACE_4, TAB_MAX_WIDTH, at_zoom};
use apinata_app::theme::{DARK, HC_DARK, HC_LIGHT, LIGHT};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Bounds, ElementId, Pixels, TestAppContext, px};
use support::*;

const LABEL: &str = "sidebar-drag-label";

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

#[gpui_kit::test]
fn the_label_is_painted_and_readable_in_every_theme(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    for (theme, floor) in [(DARK, 4.5), (LIGHT, 4.5), (HC_DARK, 7.), (HC_LIGHT, 7.)] {
        use_theme(cx, theme);
        assert!(!present(cx, h.win, LABEL), "{theme}: no label at rest");
        let to = bounds(cx, h.win, row("status.yml")).center();
        hold_drag(cx, h.win, row("health.yml"), to);
        let (fills, edges) = mark_paint(cx, h.win, LABEL);
        let (fill, text, edge) = cx.update(|cx| {
            let t = cx.theme();
            (t.popover, t.popover_foreground, t.input)
        });
        assert!(fills.contains(&fill), "{theme}: {fills:?}");
        assert!(edges.contains(&edge), "{theme}: {edges:?}");
        assert!(contrast(text, fill) >= floor, "{theme}: text");
        assert!(contrast(edge, fill) >= 3., "{theme}: border");
        // Released where it cannot drop, so the next round starts from the same tree.
        let away = bounds(cx, h.win, "sidebar-filter").center();
        move_held(cx, h.win, away);
        release_held(cx, h.win, away);
    }
}

#[gpui_kit::test]
fn the_label_sits_just_right_of_and_below_the_pointer(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let at = bounds(cx, h.win, row("status.yml")).center();
    hold_drag(cx, h.win, row("health.yml"), at);
    let label = bounds(cx, h.win, LABEL);
    let near = at_zoom(SPACE_4, 1.0);
    assert!(
        label.left() > at.x && label.left() <= at.x + near,
        "{label:?} at {at:?}"
    );
    assert!(
        label.top() > at.y && label.top() <= at.y + near,
        "{label:?} at {at:?}"
    );
}

#[gpui_kit::test]
fn the_label_is_one_line_cut_at_its_widest(cx: &mut TestAppContext) {
    let long = "long name ".repeat(30);
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("long.yml", &request(long.trim(), "http://x/l")),
        ("short.yml", &request("s", "http://x/s")),
    ]);
    let s = started(cx, &col);
    for zoom in [1.0, 2.0] {
        cx.update(|cx| {
            let settings = cx.global::<AppState>().settings.clone();
            settings.update(cx, |p, cx| p.update(cx, |s| s.zoom = zoom));
        });
        cx.run_until_parked();
        frame(cx, s.win);
        let mut sizes = Vec::new();
        for path in ["long.yml", "short.yml"] {
            let to = bounds(cx, s.win, row("")).center();
            hold_drag(cx, s.win, row(path), to);
            sizes.push(bounds(cx, s.win, LABEL).size);
            let away = bounds(cx, s.win, "sidebar-filter").center();
            move_held(cx, s.win, away);
            release_held(cx, s.win, away);
        }
        let most = at_zoom(TAB_MAX_WIDTH, zoom);
        assert!(
            (sizes[0].width - most).abs() < px(1.),
            "{zoom}: {sizes:?} against {most:?}"
        );
        assert!(
            sizes[1].width < most,
            "{zoom}: a short name is no wider than it needs"
        );
        assert!(
            (sizes[0].height - sizes[1].height).abs() < px(1.),
            "{zoom}: one line, {sizes:?}"
        );
    }
}

// Frames here come from the platform's own cycle, so a label nobody asked to redraw would stay.
#[gpui_kit::test]
fn a_refused_drop_takes_the_label_away(cx: &mut TestAppContext) {
    let h = open_sidebar(cx);
    let filter = bounds(cx, h.win, "sidebar-filter");
    let away = filter.center();
    hold_drag(cx, h.win, row("health.yml"), away);
    let drawn = |cx: &mut TestAppContext| {
        cx.update_window(h.win, |_, w, _| w.try_find(LABEL).is_some())
            .unwrap()
    };
    assert!(drawn(cx), "the label shows while the row is held");
    release_held(cx, h.win, away);
    next_frame(cx, h.win);
    assert!(!drawn(cx), "and is gone in the next frame");
    assert!(h.root.join("health.yml").exists());
}
