//! The Density setting in the tables: row heights, and that what sits in a row fits it.

use crate::support;

use apinata_app::request_editor::Section;
use apinata_app::settings::Density;
use apinata_app::style::{at_zoom, table_row};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Pixels, TestAppContext, VisualTestContext, px, size,
};
use support::*;

const HEIGHTS: [(Density, f32); 3] = [
    (Density::Compact, 24.),
    (Density::Default, 28.),
    (Density::Comfortable, 32.),
];
const ZOOMS: [f32; 4] = [0.5, 1.0, 1.5, 2.0];

fn near(a: Pixels, b: f32) -> bool {
    (f32::from(a) - b).abs() <= 0.5
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.top() >= outer.top() - px(0.5) && inner.bottom() <= outer.bottom() + px(0.5)
}

fn look(cx: &mut TestAppContext, density: Density, zoom: f32) {
    set_prefs(cx, |s| {
        s.density = density;
        s.zoom = zoom;
    });
}

// Row 0 of `row` has the height `heights` gives for each density at every zoom, and each of
// `parts` lies inside it.
fn assert_rows_fit(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    heights: [(Density, f32); 3],
    row: &'static str,
    parts: &[&'static str],
) {
    for (density, height) in heights {
        for zoom in ZOOMS {
            look(cx, density, zoom);
            let at = format!("{density:?} at {zoom}");
            let outer = bounds_of(cx, win, (row, 0usize));
            assert!(near(outer.size.height, height * zoom), "{at}: {outer:?}");
            for id in parts {
                let part = bounds_of(cx, win, (*id, 0usize));
                assert!(inside(part, outer), "{at}: {id} {part:?} in {outer:?}");
            }
        }
    }
}

const HEAD: &str =
    "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: POST\n  url: \"http://x/0\"\n";

fn headers(n: usize) -> String {
    let rows: String = (0..n)
        .map(|i| format!("    - name: h{i}\n      value: x\n"))
        .collect();
    format!("{HEAD}  headers:\n{rows}")
}

// Opens a request holding `yaml` on `section`.
fn open(cx: &mut TestAppContext, yaml: &str, section: Section) -> (tempfile::TempDir, Started) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", yaml)]);
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(("section", section as usize), cx))
        .unwrap();
    frame(cx, s.win);
    (col, s)
}

#[gpui_kit::test]
fn header_rows_follow_and_hold_their_controls(cx: &mut TestAppContext) {
    let (_col, s) = open(cx, &headers(2), Section::Headers);
    assert_eq!(
        cx.update(|cx| at_zoom(table_row(cx), 1.0)),
        px(28.),
        "today's height without a choice"
    );
    let parts = [
        "kv-name",
        "kv-value",
        "kv-name-edge",
        "kv-value-edge",
        "kv-enabled",
        "kv-delete",
    ];
    assert_rows_fit(cx, s.win, HEIGHTS, "kv-row", &parts);
}

#[gpui_kit::test]
fn form_rows_hold_their_worded_buttons(cx: &mut TestAppContext) {
    let yaml = format!(
        "{HEAD}  body:\n    type: multipart-form\n    data:\n      - name: f\n        type: text\n        value: v\n"
    );
    let (_col, s) = open(cx, &yaml, Section::Body);
    let parts = ["kv-name", "kv-value", "kv-pick", "kv-delete"];
    assert_rows_fit(cx, s.win, HEIGHTS, "kv-row", &parts);
}

#[gpui_kit::test]
fn assertion_rows_follow_and_hold_their_controls(cx: &mut TestAppContext) {
    let yaml = format!(
        "{HEAD}runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"200\"\n"
    );
    let (_col, s) = open(cx, &yaml, Section::Assertions);
    let parts = [
        "as-expr",
        "as-expr-edge",
        "as-op",
        "as-value",
        "as-enabled",
        "as-delete",
    ];
    assert_rows_fit(cx, s.win, HEIGHTS, "as-row", &parts);
}

#[gpui_kit::test]
fn a_smaller_density_shows_more_rows(cx: &mut TestAppContext) {
    let (_col, s) = open(cx, &headers(60), Section::Headers);
    let counts = HEIGHTS.map(|(density, _)| {
        look(cx, density, 1.0);
        let body = bounds_of(cx, s.win, "section-body");
        (0..60usize)
            .filter(|ix| inside(bounds_of(cx, s.win, ("kv-row", *ix)), body))
            .count()
    });
    assert!(counts[0] > counts[1], "compact over default: {counts:?}");
    assert!(
        counts[1] > counts[2],
        "default over comfortable: {counts:?}"
    );
}

// Fourteen rows grow by 8 px each, which would push the focused one far below the fold.
#[gpui_kit::test]
fn a_change_keeps_the_focused_cell_in_view(cx: &mut TestAppContext) {
    let (_col, s) = open(cx, &headers(14), Section::Headers);
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1280.), px(420.)));
    look(cx, Density::Compact, 1.0);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(("kv-name", 0usize), cx))
        .unwrap();
    tab_to(cx, s.win, ("kv-name", 13usize));
    for _ in 0..4 {
        frame(cx, s.win);
    }
    look(cx, Density::Comfortable, 1.0);
    for _ in 0..4 {
        frame(cx, s.win);
    }
    let body = bounds_of(cx, s.win, "section-body");
    let cell = bounds_of(cx, s.win, ("kv-name", 13usize));
    assert!(inside(cell, body), "{cell:?} in {body:?}");
}

#[gpui_kit::test]
fn a_change_redraws_the_rows_at_once(cx: &mut TestAppContext) {
    let (_col, s) = open(cx, &headers(2), Section::Headers);
    for (density, height) in HEIGHTS {
        set_prefs(cx, |p| p.density = density);
        next_frame(cx, s.win);
        let row = cx
            .update_window(s.win, |_, w, _| w.find(("kv-row", 0usize)).bounds())
            .unwrap();
        assert!(near(row.size.height, height), "{density:?}: {row:?}");
    }
}
