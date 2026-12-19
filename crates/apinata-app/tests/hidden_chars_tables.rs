//! Hidden and direction-changing characters in editable table cells: each is drawn as a
//! token named by its code point, while the cell's value stays the real bytes.

use crate::support;
use crate::support::Opened as _;

use apinata_app::hidden_tokens;
use apinata_app::kv_grid;
use apinata_app::kv_table::{KvRow, KvTable};
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::ui;
use gpui_kit::component::input::InputState;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, ElementId, Entity, Focusable as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, Styled as _, Subscription,
    TestAppContext, Window, WindowOptions, div, px,
};
use support::*;

fn row(name: &str, value: &str) -> KvRow {
    KvRow {
        name: name.into(),
        value: value.into(),
        enabled: true,
        ..KvRow::default()
    }
}

struct Host {
    table: Entity<KvTable>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.table.clone())
    }
}

fn kv_host(cx: &mut TestAppContext, rows: Vec<KvRow>) -> (AnyWindowHandle, Entity<KvTable>) {
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| {
                    let table = cx.new(|cx| KvTable::new(w, cx));
                    table.update(cx, |t, cx| t.load(rows, w, cx));
                    Host { table }
                })
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    let table = view.read_with(cx, |h, _| h.table.clone());
    (win, table)
}

const RLO_TEXT: &str = "a\u{202e}b";

fn text(cx: &mut TestAppContext, input: &Entity<InputState>) -> String {
    cx.read(|app| input.read(app).value().to_string())
}

// The name and value inputs of row `ix`.
fn cells(
    cx: &mut TestAppContext,
    table: &Entity<KvTable>,
    ix: usize,
) -> (Entity<InputState>, Entity<InputState>) {
    table.read_with(cx, |t, _| {
        (
            t.name_input(ix).cloned().expect("a row"),
            t.value_input(ix).cloned().expect("a row"),
        )
    })
}

#[gpui_kit::test]
fn a_value_cell_with_an_override_gets_one_token_and_keeps_its_bytes(cx: &mut TestAppContext) {
    let (_win, table) = kv_host(cx, vec![row("Accept", RLO_TEXT)]);
    let (name, value) = cells(cx, &table, 0);
    assert_eq!(hidden_tokens(cx, &value), rlo_token());
    assert_eq!(text(cx, &value), RLO_TEXT);
    assert_eq!(hidden_tokens(cx, &name), []);
    assert_eq!(table.read_with(cx, |t, cx| t.rows(cx))[0].value, RLO_TEXT);
}

#[gpui_kit::test]
fn a_name_cell_with_an_override_gets_one_token_and_keeps_its_bytes(cx: &mut TestAppContext) {
    let (_win, table) = kv_host(cx, vec![row(RLO_TEXT, "1")]);
    let (name, value) = cells(cx, &table, 0);
    assert_eq!(hidden_tokens(cx, &name), rlo_token());
    assert_eq!(text(cx, &name), RLO_TEXT);
    assert_eq!(hidden_tokens(cx, &value), []);
    assert_eq!(table.read_with(cx, |t, cx| t.rows(cx))[0].name, RLO_TEXT);
}

// How many quads of the last frame carry a border in the theme's danger colour.
fn danger_borders(cx: &mut TestAppContext, win: AnyWindowHandle) -> usize {
    use gpui_kit::component::ActiveTheme as _;
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        let danger = cx.theme().danger;
        whole_quads(w)
            .into_iter()
            .filter(|q| q.border_widths.left.0 > 0. && q.border_color == danger)
            .count()
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_cells_token_is_drawn_in_the_danger_colour(cx: &mut TestAppContext) {
    let (clean, _table) = kv_host(cx, vec![row("Accept", "ab")]);
    assert_eq!(danger_borders(cx, clean), 0);
    let (marked, _table) = kv_host(cx, vec![row("Accept", RLO_TEXT)]);
    assert_eq!(danger_borders(cx, marked), 1);
}

#[gpui_kit::test]
fn a_family_emoji_and_persian_text_get_no_token(cx: &mut TestAppContext) {
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let persian = "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}";
    let (_win, table) = kv_host(cx, vec![row("family", family), row(persian, persian)]);
    let (_, emoji) = cells(cx, &table, 0);
    assert_eq!(hidden_tokens(cx, &emoji), []);
    assert_eq!(text(cx, &emoji), family);
    let (name, value) = cells(cx, &table, 1);
    assert_eq!(hidden_tokens(cx, &name), []);
    assert_eq!(hidden_tokens(cx, &value), []);
    assert_eq!(text(cx, &value), persian);
}

#[gpui_kit::test]
fn typing_a_hidden_character_adds_its_token_and_deleting_it_removes_it(cx: &mut TestAppContext) {
    let (win, table) = kv_host(cx, vec![row("a", "x")]);
    let (_, value) = cells(cx, &table, 0);
    cx.update_window(win, |_, w, cx| {
        w.click(("kv-value", 0usize), cx);
        w.press("end", cx);
        w.input("\u{202e}", cx);
    })
    .unwrap();
    assert_eq!(hidden_tokens(cx, &value), rlo_token());
    assert_eq!(text(cx, &value), "x\u{202e}");
    assert_eq!(
        table.read_with(cx, |t, cx| t.rows(cx))[0].value,
        "x\u{202e}"
    );
    cx.update_window(win, |_, w, cx| w.press("backspace", cx))
        .unwrap();
    assert_eq!(hidden_tokens(cx, &value), []);
    assert_eq!(text(cx, &value), "x");
}

#[gpui_kit::test]
fn a_row_typed_into_the_empty_row_is_watched_too(cx: &mut TestAppContext) {
    let (win, table) = kv_host(cx, Vec::new());
    cx.update_window(win, |_, w, cx| {
        w.click(("kv-name", 0usize), cx);
        w.input(RLO_TEXT, cx);
    })
    .unwrap();
    let (name, _) = cells(cx, &table, 0);
    assert_eq!(hidden_tokens(cx, &name), rlo_token());
    // The fresh empty row below it is watched as well.
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click(("kv-value", 1usize), cx);
        w.input(RLO_TEXT, cx);
    })
    .unwrap();
    let (_, value) = cells(cx, &table, 1);
    assert_eq!(hidden_tokens(cx, &value), rlo_token());
}

// A request whose one header holds an override in its name and in its value.
const DISGUISED: &str = "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/\"\n  headers:\n    - name: \"a\\u202Eb\"\n      value: \"a\\u202Eb\"\n";

struct Rig {
    col: tempfile::TempDir,
    _state: tempfile::TempDir,
    ws: Entity<apinata_app::workspace::Workspace>,
    root: std::path::PathBuf,
    win: AnyWindowHandle,
    ed: Entity<RequestEditor>,
}

fn rig(cx: &mut TestAppContext) -> Rig {
    support::init(cx);
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", DISGUISED)]);
    let (state, ws, root) = open_dir(cx, &col);
    let (win, ed) = editor_for(cx, &ws, &root, "a.yml", false);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Headers as usize), cx)
    })
    .unwrap();
    frame(cx, win);
    Rig {
        col,
        _state: state,
        ws,
        root,
        win,
        ed,
    }
}

#[gpui_kit::test]
fn opening_a_request_with_a_hidden_character_marks_the_cell_but_not_the_request(
    cx: &mut TestAppContext,
) {
    let r = rig(cx);
    let before = std::fs::read(r.col.path().join("a.yml")).unwrap();
    let table = r.ed.read_with(cx, |e, _| {
        e.table(Section::Headers).cloned().expect("headers")
    });
    let (name, value) = cells(cx, &table, 0);
    assert_eq!(hidden_tokens(cx, &name), rlo_token());
    assert_eq!(hidden_tokens(cx, &value), rlo_token());
    frame(cx, r.win);
    let view = view_of(cx, &r.ws, &r.root, "a.yml");
    assert!(!view.dirty, "marking a cell is not an edit");
    assert_eq!(view.headers[0].name, RLO_TEXT);
    assert_eq!(view.headers[0].value, RLO_TEXT);
    assert_eq!(std::fs::read(r.col.path().join("a.yml")).unwrap(), before);
}

#[gpui_kit::test]
fn saving_a_request_writes_the_hidden_character_as_it_was(cx: &mut TestAppContext) {
    let r = rig(cx);
    // An edit in another cell of the marked row, so the save has something to write.
    cx.update_window(r.win, |_, w, cx| {
        w.click(("kv-value", 0usize), cx);
        w.press("end", cx);
        w.input("c", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(view_of(cx, &r.ws, &r.root, "a.yml").dirty);
    cx.update_window(r.win, |_, w, cx| r.ed.update(cx, |e, cx| e.save(w, cx)))
        .unwrap();
    cx.run_until_parked();
    let view = view_of(cx, &r.ws, &r.root, "a.yml");
    assert!(!view.dirty);
    assert_eq!(view.headers[0].name, RLO_TEXT);
    assert_eq!(view.headers[0].value, "a\u{202e}bc");
    // The file holds the characters themselves, as the row had them.
    let saved = std::fs::read_to_string(r.col.path().join("a.yml")).unwrap();
    assert!(
        saved.contains("- name: a\u{202e}b\n      value: a\u{202e}bc\n"),
        "{saved:?}"
    );
}

#[gpui_kit::test]
fn a_thousand_clean_rows_set_no_tokens(cx: &mut TestAppContext) {
    let (win, table) = kv_host(cx, Vec::new());
    let rows: Vec<KvRow> = (0..1000)
        .map(|i| row(&format!("name-{i}"), &format!("value-{i}")))
        .collect();
    let calls = hidden_tokens::set_tokens_calls();
    let start = std::time::Instant::now();
    cx.update_window(win, |_, w, cx| {
        table.update(cx, |t, cx| t.load(rows, w, cx));
    })
    .unwrap();
    println!("kv table of 1000 rows built in {:?}", start.elapsed());
    frame(cx, win);
    assert_eq!(table.read_with(cx, |t, cx| t.rows(cx).len()), 1000);
    assert_eq!(hidden_tokens::set_tokens_calls(), calls);
    // The count is live: one marked cell among the thousand is the only one handed tokens.
    let (_, value) = cells(cx, &table, 500);
    cx.update_window(win, |_, w, cx| {
        value.update(cx, |i, cx| i.set_value(RLO_TEXT, w, cx));
    })
    .unwrap();
    assert_eq!(hidden_tokens(cx, &value), rlo_token());
    assert_eq!(hidden_tokens::set_tokens_calls(), calls + 1);
}

// One watched table cell by itself, as every key-value table draws it.
struct CellHost {
    state: Entity<InputState>,
    _watch: Subscription,
    refused: bool,
    locked: bool,
}

impl Render for CellHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = ui::table_input(&self.state, self.locked, window, cx).id("cell");
        let focused = self.state.focus_handle(cx).contains_focused(window, cx);
        let cell = if self.refused {
            let ids = ("cell-edge".into(), "cell-icon".into());
            kv_grid::kv_cell_marked(ids, field, &self.state, focused, cx)
        } else {
            kv_grid::kv_cell("cell-edge", field, &self.state, focused, cx)
        };
        div().w(px(240.)).child(cell)
    }
}

fn cell_host(
    cx: &mut TestAppContext,
    seed: &'static str,
    (refused, locked, masked): (bool, bool, bool),
) -> (AnyWindowHandle, Entity<InputState>) {
    support::init(cx);
    let (win, host) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                let state = cx.new(|cx| InputState::new(w, cx).default_value(seed));
                state.update(cx, |input, cx| input.set_masked(masked, w, cx));
                let watch = hidden_tokens::watch(&state, cx);
                cx.new(|_| CellHost {
                    state,
                    _watch: watch,
                    refused,
                    locked,
                })
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    let state = host.read_with(cx, |h, _| h.state.clone());
    (win, state)
}

const PLAIN: (bool, bool, bool) = (false, false, false);

// The badge of the cell whose edge is `edge`.
fn badge_id(edge: impl Into<ElementId>) -> ElementId {
    ElementId::from((edge.into(), SharedString::from("hidden-unmarked")))
}

fn badge(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    edge: impl Into<ElementId>,
) -> Option<String> {
    frame(cx, win);
    let id = badge_id(edge);
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn bounds(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Bounds<Pixels> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| w.find(id).bounds())
        .unwrap()
}

#[gpui_kit::test]
fn a_cell_counts_the_hidden_characters_it_could_not_mark(cx: &mut TestAppContext) {
    let (win, state) = cell_host(cx, "a\u{1b}b", PLAIN);
    assert_eq!(hidden_tokens(cx, &state), []);
    assert_eq!(
        badge(cx, win, "cell-edge").as_deref(),
        Some("+1 hidden: 1 hidden character not marked")
    );
    assert_eq!(text(cx, &state), "a\u{1b}b");
    let (clean, _state) = cell_host(cx, "ab", PLAIN);
    assert_eq!(badge(cx, clean, "cell-edge"), None);
    let (marked, state) = cell_host(cx, RLO_TEXT, PLAIN);
    assert_eq!(hidden_tokens(cx, &state), rlo_token());
    assert_eq!(badge(cx, marked, "cell-edge"), None);
}

#[gpui_kit::test]
fn a_cell_past_the_cap_counts_the_rest(cx: &mut TestAppContext) {
    let seed: &'static str = "x\u{202e}".repeat(70).leak();
    let (win, state) = cell_host(cx, seed, PLAIN);
    assert_eq!(hidden_tokens(cx, &state).len(), hidden_tokens::MAX_TOKENS);
    assert_eq!(
        badge(cx, win, "cell-edge").as_deref(),
        Some("+6 hidden: 6 hidden characters not marked")
    );
}

#[gpui_kit::test]
fn a_masked_cell_shows_no_badge(cx: &mut TestAppContext) {
    let (win, state) = cell_host(cx, "a\u{1b}b\u{202e}", (false, false, true));
    assert_eq!(hidden_tokens(cx, &state), []);
    assert_eq!(badge(cx, win, "cell-edge"), None);
    // Shown, the same value is counted like any other.
    cx.update_window(win, |_, w, cx| {
        state.update(cx, |input, cx| input.set_masked(false, w, cx))
    })
    .unwrap();
    assert_eq!(
        badge(cx, win, "cell-edge").as_deref(),
        Some("+1 hidden: 1 hidden character not marked")
    );
    cx.update_window(win, |_, w, cx| {
        state.update(cx, |input, cx| input.set_masked(true, w, cx))
    })
    .unwrap();
    assert_eq!(badge(cx, win, "cell-edge"), None);
}

#[gpui_kit::test]
fn a_refused_cell_shows_its_icon_and_its_badge(cx: &mut TestAppContext) {
    let (win, _state) = cell_host(cx, "a\u{1b}b", (true, false, false));
    assert!(badge(cx, win, "cell-edge").is_some());
    assert!(present(cx, win, "cell-icon"));
    let (badge, icon) = (
        bounds(cx, win, badge_id("cell-edge")),
        bounds(cx, win, "cell-icon"),
    );
    assert!(badge.right() <= icon.left(), "{badge:?} {icon:?}");
}

#[gpui_kit::test]
fn a_locked_focused_cell_keeps_its_lock_icon_beside_the_badge(cx: &mut TestAppContext) {
    let (win, state) = cell_host(cx, "a\u{1b}b", (false, true, false));
    cx.update_window(win, |_, w, cx| w.click("cell", cx))
        .unwrap();
    frame(cx, win);
    assert!(badge(cx, win, "cell-edge").is_some());
    assert!(present(cx, win, ("lock-hint", state.entity_id())));
}

#[gpui_kit::test]
fn the_badge_fits_inside_the_cell_without_resizing_it(cx: &mut TestAppContext) {
    let (clean, _state) = cell_host(cx, "ab", PLAIN);
    let (counted, _state) = cell_host(cx, "a\u{1b}b", PLAIN);
    let plain = bounds(cx, clean, "cell-edge");
    let cell = bounds(cx, counted, "cell-edge");
    assert_eq!(
        cell, plain,
        "the badge changes neither the row's height nor the cell's width"
    );
    let badge = bounds(cx, counted, badge_id("cell-edge"));
    assert!(
        cell.contains(&badge.origin) && cell.contains(&badge.bottom_right()),
        "{badge:?} in {cell:?}"
    );
    // A long value gives the badge its room and keeps the rest for the text.
    let long: &'static str = format!("{}\u{1b}", "wide value ".repeat(20)).leak();
    let (long, _state) = cell_host(cx, long, PLAIN);
    assert_eq!(bounds(cx, long, "cell-edge"), plain);
    let badge = bounds(cx, long, badge_id("cell-edge"));
    assert!(
        cell.contains(&badge.origin) && cell.contains(&badge.bottom_right()),
        "{badge:?} in {cell:?}"
    );
    assert!(badge.size.width < cell.size.width / 2., "{badge:?}");
}

#[gpui_kit::test]
fn a_table_row_shows_the_badge_in_the_cell_that_holds_the_character(cx: &mut TestAppContext) {
    let (win, table) = kv_host(cx, vec![row("Accept", "a\u{1b}b")]);
    let (_, value) = cells(cx, &table, 0);
    assert_eq!(hidden_tokens(cx, &value), []);
    assert_eq!(
        badge(cx, win, ("kv-value-edge", 0usize)).as_deref(),
        Some("+1 hidden: 1 hidden character not marked")
    );
    assert_eq!(badge(cx, win, ("kv-name-edge", 0usize)), None);
    assert_eq!(table.read_with(cx, |t, cx| t.rows(cx))[0].value, "a\u{1b}b");
}
