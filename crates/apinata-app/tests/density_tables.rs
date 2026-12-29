//! The Density setting in the tables: row heights, and that what sits in a row fits it.

use crate::support;
use crate::support::Opened as _;

use apinata_app::kv_grid::KvColumn;
use apinata_app::request_editor::Section;
use apinata_app::settings::Density;
use apinata_app::style::{HEADER_NAME_WIDTH, at_zoom, table_row};
use apinata_app::ui::{KvCell, kv_view};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Pixels,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, WindowOptions, div, px, size,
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

const ENV_HEIGHTS: [(Density, f32); 3] = [
    (Density::Compact, 22.),
    (Density::Default, 26.),
    (Density::Comfortable, 30.),
];

fn open_env(cx: &mut TestAppContext, n: usize) -> (tempfile::TempDir, Started) {
    let rows: String = (0..n)
        .map(|i| format!("  - name: v{i}\n    value: x\n"))
        .collect();
    open_env_file(cx, &format!("name: dev\nvariables:\n{rows}"))
}

// Opens the environments page on one environment, the file `env`.
fn open_env_file(cx: &mut TestAppContext, env: &str) -> (tempfile::TempDir, Started) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", env)]);
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, cx| {
        w.within("title-bar").click("environments", cx)
    })
    .unwrap();
    frame(cx, s.win);
    (col, s)
}

#[gpui_kit::test]
fn environment_rows_follow_and_hold_their_controls(cx: &mut TestAppContext) {
    let (_col, s) = open_env(cx, 2);
    let parts = [
        "env-name",
        "env-value",
        "env-name-edge",
        "env-value-edge",
        "env-enabled",
        "env-secret",
        "env-delete",
    ];
    assert_rows_fit(cx, s.win, ENV_HEIGHTS, "env-row", &parts);
    for (density, height) in ENV_HEIGHTS {
        look(cx, density, 1.0);
        let blank = bounds_of(cx, s.win, ("env-row", 2usize));
        assert!(near(blank.size.height, height), "{density:?}: {blank:?}");
    }
}

#[gpui_kit::test]
fn a_change_keeps_the_focused_variable_in_view(cx: &mut TestAppContext) {
    let (_col, s) = open_env(cx, 14);
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1280.), px(300.)));
    look(cx, Density::Compact, 1.0);
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(("env-name", 0usize), cx))
        .unwrap();
    tab_to(cx, s.win, ("env-name", 13usize));
    for _ in 0..4 {
        frame(cx, s.win);
    }
    look(cx, Density::Comfortable, 1.0);
    for _ in 0..4 {
        frame(cx, s.win);
    }
    let editor = bounds_of(cx, s.win, "env-editor");
    let cell = bounds_of(cx, s.win, ("env-name", 13usize));
    assert!(inside(cell, editor), "{cell:?} in {editor:?}");
}

#[gpui_kit::test]
fn environment_headings_stay_over_their_cells(cx: &mut TestAppContext) {
    let (_col, s) = open_env(cx, 2);
    for (density, _) in ENV_HEIGHTS {
        look(cx, density, 1.0);
        for (head, cell) in [
            ("env-head-name", "env-name"),
            ("env-head-value", "env-value"),
        ] {
            let h = bounds_of(cx, s.win, head);
            let c = bounds_of(cx, s.win, (cell, 0usize));
            assert!(
                near(h.left() - c.left(), 0.),
                "{density:?}: {head} {h:?}, {c:?}"
            );
        }
    }
}

// Compact's 22 px buttons are easy enough to hit only while the centres of two neighbours are
// at least 24 px apart.
#[gpui_kit::test]
fn small_buttons_keep_their_distance(cx: &mut TestAppContext) {
    let (_col, s) = open_env(cx, 2);
    look(cx, Density::Compact, 1.0);
    let lock = bounds_of(cx, s.win, ("env-secret", 0usize)).center();
    let first = bounds_of(cx, s.win, ("env-delete", 0usize)).center();
    let second = bounds_of(cx, s.win, ("env-delete", 1usize)).center();
    // The fixed slot makes this 26; a slot as narrow as its button would leave 24.
    let across = f32::from(first.x - lock.x);
    assert!(across >= 25.5, "lock to delete: {across}");
    let down = f32::from(second.y - first.y);
    assert!(down >= 24., "delete to delete: {down}");
}

// A secret variable has an eye between its lock and its delete button.
#[gpui_kit::test]
fn a_small_eye_keeps_its_distance_from_the_lock(cx: &mut TestAppContext) {
    let env = "name: dev\nvariables:\n  - name: v0\n    secret: true\n";
    let (_col, s) = open_env_file(cx, env);
    look(cx, Density::Compact, 1.0);
    let lock = bounds_of(cx, s.win, ("env-secret", 0usize)).center();
    let eye = bounds_of(cx, s.win, ("env-eye", 0usize)).center();
    let across = f32::from(eye.x - lock.x);
    assert!(across >= 25.5, "lock to eye: {across}");
}

// Row 0 holds only text; row 1 also has a "Show value" button.
struct ReadOnly;

impl Render for ReadOnly {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let columns = vec![
            KvColumn::fixed("d-head-name", "d-name", "Name", HEADER_NAME_WIDTH),
            KvColumn::flex("d-head-value", "d-value", "Value"),
        ];
        let rows = vec![
            vec![KvCell::Text("a".into()), KvCell::Text("1".into())],
            vec![KvCell::Text("b".into()), KvCell::Text("2".into())],
        ];
        div().size_full().child(
            kv_view("d", columns, rows)
                .row_ids("d-row")
                .on_reveal(
                    ("d-eye", "d-show", "d-hide"),
                    vec![None, Some(false)],
                    |_, _, _| {},
                )
                .on_copy("d-copy", "Copy value", |_, _, _| {})
                .on_delete("d-delete", "Remove", |_, _, _| {}),
        )
    }
}

#[gpui_kit::test]
fn read_only_rows_follow_and_hold_their_buttons(cx: &mut TestAppContext) {
    support::init(cx);
    let col = two_requests();
    let _s = started(cx, &col);
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| ReadOnly))
        })
        .opened(cx)
        .unwrap();
    let parts = ["d-name", "d-value", "d-copy", "d-delete"];
    assert_rows_fit(cx, win, HEIGHTS, "d-row", &parts);
    for (density, height) in [
        (Density::Compact, 26.),
        (Density::Default, 34.),
        (Density::Comfortable, 38.),
    ] {
        look(cx, density, 1.0);
        let row = bounds_of(cx, win, ("d-row", 1usize));
        let eye = bounds_of(cx, win, ("d-eye", 1usize));
        assert!(near(row.size.height, height), "{density:?}: {row:?}");
        assert!(inside(eye, row), "{density:?}: {eye:?} in {row:?}");
    }
    // Rows without a gap leave Compact's delete buttons exactly 24 px apart.
    look(cx, Density::Compact, 1.0);
    let first = bounds_of(cx, win, ("d-delete", 0usize)).center();
    let second = bounds_of(cx, win, ("d-delete", 1usize)).center();
    let down = f32::from(second.y - first.y);
    assert!(down >= 23.99, "delete to delete: {down}");
}
