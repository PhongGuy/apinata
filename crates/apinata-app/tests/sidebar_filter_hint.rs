//! The filter has a row of its own under the sidebar's buttons, as wide as the sidebar, so its
//! placeholder and its key hint fit at every width; a tooltip keeps the `tag:` and `method:`
//! terms discoverable.

use crate::support;

use apinata_app::sidebar::{FILTER_PLACEHOLDER, FILTER_TOOLTIP};
use gpui_kit::AppContext as _;
use gpui_kit::Focusable as _;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;
use support::*;

#[test]
fn the_texts_are_pinned() {
    assert_eq!(FILTER_PLACEHOLDER, "Filter");
    assert_eq!(
        FILTER_TOOLTIP,
        "Filter by name. Use tag:name or method:get."
    );
}

#[test]
fn the_tooltip_names_both_terms() {
    assert!(FILTER_TOOLTIP.contains("tag:"));
    assert!(FILTER_TOOLTIP.contains("method:"));
}

// At the default sidebar width the placeholder fits in the room left of the key hint.
#[gpui_kit::test]
fn the_placeholder_fits_beside_the_key_hint_at_the_default_width(cx: &mut TestAppContext) {
    use gpui_kit::{px, size};
    let h = open_sidebar(cx);
    gpui_kit::VisualTestContext::from_window(h.win, cx).simulate_resize(size(px(200.), px(700.)));
    frame(cx, h.win);
    frame(cx, h.win);
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        let field = w.find("sidebar-filter-input").bounds();
        let kbd = w.find("sidebar-filter-kbd").bounds();
        // The kit input's medium text is `text_sm`, 0.875 rem.
        let size = gpui_kit::rems(0.875).to_pixels(w.rem_size());
        let run = w.text_style().to_run(FILTER_PLACEHOLDER.len());
        let text = w
            .text_system()
            .shape_line(FILTER_PLACEHOLDER.into(), size, &[run], None)
            .width;
        // Room left of the hint, less the filter icon and the padding before the text.
        let room = kbd.left() - field.left() - gpui_kit::rems(2.).to_pixels(w.rem_size());
        assert!(text <= room, "placeholder {text:?} in {room:?} ({field:?})");
    })
    .unwrap();
}

type B = gpui_kit::Bounds<gpui_kit::Pixels>;

// The filter row's laid-out boxes, the hint's only when shown, plus the placeholder's width
// and the room left of the hint for it (none without the hint).
struct Row {
    field: B,
    icon: B,
    kbd: Option<B>,
    collapse: B,
    expand: B,
    text: gpui_kit::Pixels,
    room: Option<gpui_kit::Pixels>,
    // The box the typed text shows in.
    area: B,
}

// A sidebar alone in a window, at `zoom`.
fn zoomed(cx: &mut TestAppContext, zoom: f32) -> SidebarHarness {
    let h = open_sidebar(cx);
    // The harness has no kit Root to turn the theme's font size into the rem, so the zoom's
    // rem is set on the window directly, as the Root would each frame.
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

// Lays `h` out `width` px wide and measures its filter row.
fn measure(cx: &mut TestAppContext, h: &SidebarHarness, width: gpui_kit::Pixels) -> Row {
    use gpui_kit::{px, size};
    gpui_kit::VisualTestContext::from_window(h.win, cx).simulate_resize(size(width, px(700.)));
    frame(cx, h.win);
    frame(cx, h.win);
    let filter = h.view.read_with(cx, |s, _| s.filter().clone());
    cx.update_window(h.win, |_, w, cx| {
        w.render_frame(cx);
        let area = filter.read(cx).input_bounds();
        let field = w.find("sidebar-filter-input").bounds();
        let icon = w.find("sidebar-filter-icon").bounds();
        let kbd = w.try_find("sidebar-filter-kbd").map(|e| e.bounds());
        let collapse = w.find("sidebar-collapse-all").bounds();
        let expand = w.find("sidebar-expand-all").bounds();
        // The kit input's medium text is `text_sm`, 0.875 rem; it starts a quarter rem past
        // the filter icon.
        let rem = w.rem_size();
        let run = w.text_style().to_run(FILTER_PLACEHOLDER.len());
        let text = w
            .text_system()
            .shape_line(
                FILTER_PLACEHOLDER.into(),
                gpui_kit::rems(0.875).to_pixels(rem),
                &[run],
                None,
            )
            .width;
        let room = kbd.map(|k| k.left() - icon.right() - gpui_kit::rems(0.25).to_pixels(rem));
        Row {
            field,
            icon,
            kbd,
            collapse,
            expand,
            text,
            room,
            area,
        }
    })
    .unwrap()
}

// A fresh sidebar's filter row, `width` px wide at `zoom`.
fn filter_row(cx: &mut TestAppContext, zoom: f32, width: gpui_kit::Pixels) -> Row {
    let h = zoomed(cx, zoom);
    measure(cx, &h, width)
}

// The panel's default width at `zoom`: the default region less the strip's fixed allowance,
// raised to the panel's minimum.
fn default_panel(zoom: f32) -> gpui_kit::Pixels {
    use apinata_app::style::{SIDEBAR_WIDTH, STRIP_ALLOWANCE, at_zoom, sidebar_min_at};
    (at_zoom(SIDEBAR_WIDTH, zoom) - at_zoom(STRIP_ALLOWANCE, zoom)).max(sidebar_min_at(zoom))
}

const ZOOMS: [f32; 3] = [apinata_app::zoom::ZOOM_MIN, 1.0, 2.0];

// The field spans the sidebar under the buttons with its icon and key hint inside, at the
// narrowest and the default sidebar width, at the smallest zoom, 100% and 200%.
#[gpui_kit::test]
fn the_filter_field_stays_below_the_buttons_at_full_width(cx: &mut TestAppContext) {
    use apinata_app::style::{SPACE_1, at_zoom, sidebar_min_at};
    // Every case is measured before any assertion, so one failure reports them all.
    let mut bad = Vec::new();
    for zoom in ZOOMS {
        for (name, width) in [
            ("min", sidebar_min_at(zoom)),
            ("default", default_panel(zoom)),
        ] {
            let Row {
                field,
                icon,
                kbd,
                collapse,
                expand,
                ..
            } = filter_row(cx, zoom, width);
            let inset = at_zoom(SPACE_1, zoom) + gpui_kit::px(1.);
            let fits = field.top() >= collapse.bottom()
                && field.top() >= expand.bottom()
                && field.left() <= inset
                && field.right() >= width - inset
                && expand.right() <= width
                && icon.right() <= field.right()
                && kbd.is_some_and(|k| k.left() >= icon.right() && k.right() <= field.right());
            if !fits {
                bad.push(format!(
                    "z={zoom} {name}: field {field:?} icon {icon:?} kbd {kbd:?} collapse {collapse:?}"
                ));
            }
        }
    }
    assert!(bad.is_empty(), "overlaps:\n{}", bad.join("\n"));
}

// The hint always shows, and the placeholder fits in the room left of it and in the box typed
// text shows in, from the narrowest sidebar to the whole side region's width.
#[gpui_kit::test]
fn the_placeholder_fits_beside_the_hint_at_every_width(cx: &mut TestAppContext) {
    use apinata_app::style::{SIDEBAR_WIDTH, at_zoom, sidebar_min_at};
    let mut bad = Vec::new();
    for zoom in ZOOMS {
        let h = zoomed(cx, zoom);
        let (lo, hi) = (sidebar_min_at(zoom), at_zoom(SIDEBAR_WIDTH, zoom));
        let mut width = lo;
        while width <= hi {
            let row = measure(cx, &h, width);
            let fits = |room| row.text <= room && row.text <= row.area.size.width;
            if !row.room.is_some_and(fits) {
                bad.push(format!(
                    "z={zoom} w={width:?}: text {:?} room {:?} area {:?} field {:?}",
                    row.text, row.room, row.area.size.width, row.field
                ));
            }
            width += gpui_kit::px(1.);
        }
    }
    assert!(bad.is_empty(), "squeezed or not shown:\n{}", bad.join("\n"));
}

// The narrowest a window of the least size makes the sidebar still has room for the hint.
#[gpui_kit::test]
fn the_hint_shows_in_the_smallest_window_at_the_largest_zoom(cx: &mut TestAppContext) {
    use apinata_app::session::WINDOW_MIN_WIDTH;
    use apinata_app::style::SIDEBAR_MAX_SHARE;
    let cap = gpui_kit::px(WINDOW_MIN_WIDTH * SIDEBAR_MAX_SHARE);
    let row = filter_row(cx, apinata_app::zoom::ZOOM_MAX, cap);
    assert!(
        row.room.is_some_and(|room| row.text <= room),
        "{:?}",
        row.room
    );
    assert!(row.expand.right() <= cap, "{:?}", row.expand);
}

// At the narrowest sidebar, the text area beside the filter icon holds the six-letter
// placeholder whole, so typed text shows too, at the smallest zoom, 100% and 200%.
#[gpui_kit::test]
fn the_text_area_holds_the_placeholder_at_the_narrowest_width(cx: &mut TestAppContext) {
    let mut bad = Vec::new();
    for zoom in ZOOMS {
        let h = zoomed(cx, zoom);
        let row = measure(cx, &h, apinata_app::style::sidebar_min_at(zoom));
        let filter = h.view.read_with(cx, |s, _| s.filter().clone());
        let area = filter.read_with(cx, |f, _| f.input_bounds());
        if area.size.width < row.text {
            bad.push(format!(
                "z={zoom}: text area {area:?} under the placeholder's {:?} (field {:?})",
                row.text, row.field
            ));
        }
    }
    assert!(bad.is_empty(), "cramped:\n{}", bad.join("\n"));
}

// At the narrowest sidebar a click on the field focuses it, at every zoom.
#[gpui_kit::test]
fn a_click_focuses_the_field_at_the_narrowest_width(cx: &mut TestAppContext) {
    let mut bad = Vec::new();
    for zoom in ZOOMS {
        let h = zoomed(cx, zoom);
        let row = measure(cx, &h, apinata_app::style::sidebar_min_at(zoom));
        click_with(
            cx,
            h.win,
            "sidebar-filter-input",
            gpui_kit::Modifiers::default(),
        );
        frame(cx, h.win);
        let filter = h.view.read_with(cx, |s, _| s.filter().clone());
        let focused = cx
            .update_window(h.win, |_, w, cx| filter.focus_handle(cx).is_focused(w))
            .unwrap();
        if !focused {
            bad.push(format!(
                "z={zoom}: field {:?} icon {:?}",
                row.field, row.icon
            ));
        }
    }
    assert!(bad.is_empty(), "unfocused:\n{}", bad.join("\n"));
}
