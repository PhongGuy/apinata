//! Hidden and direction-changing characters in a code editor: each gets a hint named by its
//! code point inside a frame, the note in the row kept under the editor counts them, and
//! "Show next" steps through them.

use crate::support;
use crate::support::Opened as _;

use apinata_app::hidden_inlays::{
    self, HiddenScan, LONG_LINE, MAX_INLAYS, NOTE_HEIGHT, hidden_chip, hidden_reserved,
};
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::v_flex;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
    Subscription, TestAppContext, TestSupportExt as _, Window, WindowOptions, div, px,
};
use std::ops::Range;
use std::time::Duration;
use support::*;

const RLO: &str = "a\u{202e}bc";

struct Host {
    editor: Entity<EditorState>,
    scan: Entity<HiddenScan>,
    _sub: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(600.))
            .h(px(300.))
            .child(
                div()
                    .id("code")
                    .test_support()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&self.editor).h_full()),
            )
            .child(
                div()
                    .id("row")
                    .test_support()
                    .child(hidden_reserved("note", &self.scan, cx)),
            )
    }
}

struct Opened {
    win: AnyWindowHandle,
    editor: Entity<EditorState>,
    scan: Entity<HiddenScan>,
}

// Lets the kit's wait before it asks for hints pass, then draws what came back.
fn hinted(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.executor().advance_clock(Duration::from_millis(200));
    frame(cx, win);
    frame(cx, win);
}

fn opened(cx: &mut TestAppContext, text: &str, wrap: bool) -> Opened {
    support::init(cx);
    let text = text.to_owned();
    let (win, host) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| {
                    let editor = cx.new(|cx| EditorState::new(w, cx).soft_wrap(wrap));
                    let scan = hidden_inlays::install(&editor, cx);
                    editor.update(cx, |s, cx| s.set_value(text, w, cx));
                    let sub = cx.observe(&scan, |_, _, cx| cx.notify());
                    Host {
                        editor,
                        scan,
                        _sub: sub,
                    }
                })
            })
        })
        .opened(cx)
        .unwrap();
    let (editor, scan) = host.read_with(cx, |h, _| (h.editor.clone(), h.scan.clone()));
    cx.update_window(win, |_, w, cx| {
        let handle = editor.read(cx).focus_handle(cx);
        w.focus(&handle, cx);
    })
    .unwrap();
    hinted(cx, win);
    Opened { win, editor, scan }
}

fn note(cx: &mut TestAppContext, o: &Opened) -> Option<String> {
    let text = o.scan.read_with(cx, |s, _| s.text());
    assert_eq!(shown(cx, o.win, "note"), text.is_some());
    text
}

fn hint_ends(cx: &mut TestAppContext, o: &Opened) -> Vec<usize> {
    o.scan
        .read_with(cx, |s, _| s.found().marks.iter().map(|m| m.end).collect())
}

fn framed(cx: &mut TestAppContext, o: &Opened) -> Vec<Range<usize>> {
    cx.read(|cx| o.scan.read(cx).framed(cx))
}

fn selection(cx: &mut TestAppContext, o: &Opened) -> Range<usize> {
    o.editor.read_with(cx, |s, _| s.selected_range())
}

fn value(cx: &mut TestAppContext, o: &Opened) -> String {
    o.editor.read_with(cx, |s, _| s.value().to_string())
}

fn show_next(cx: &mut TestAppContext, o: &Opened) {
    cx.update_window(o.win, |_, w, cx| w.click("note-next", cx))
        .unwrap();
    frame(cx, o.win);
}

fn bounds(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Bounds<Pixels> {
    cx.update_window(win, |_, w, _| w.find(id).bounds())
        .unwrap()
}

#[gpui_kit::test]
fn the_note_counts_one_and_show_next_selects_it(cx: &mut TestAppContext) {
    let o = opened(cx, RLO, false);
    assert_eq!(hint_ends(cx, &o), [4], "one hint, at the character's end");
    assert_eq!(note(cx, &o).as_deref(), Some("1 hidden character"));
    assert_eq!(
        o.scan.read_with(cx, |s, _| s.label()).as_deref(),
        Some("1 hidden character. First: U+202E on line 1")
    );
    show_next(cx, &o);
    assert_eq!(selection(cx, &o), 1..4);
    show_next(cx, &o);
    assert_eq!(selection(cx, &o), 1..4, "a second press wraps to the first");
    assert_eq!(value(cx, &o), RLO);
}

#[gpui_kit::test]
fn show_next_steps_through_every_character_and_wraps(cx: &mut TestAppContext) {
    let o = opened(cx, "\u{202e}a\nb\u{200b}c", false);
    assert_eq!(note(cx, &o).as_deref(), Some("2 hidden characters"));
    assert_eq!(hint_ends(cx, &o), [3, 9]);
    show_next(cx, &o);
    assert_eq!(selection(cx, &o), 0..3);
    show_next(cx, &o);
    assert_eq!(selection(cx, &o), 6..9);
    show_next(cx, &o);
    assert_eq!(selection(cx, &o), 0..3);
}

#[gpui_kit::test]
fn deleting_the_selected_character_removes_the_hint_and_the_note(cx: &mut TestAppContext) {
    let o = opened(cx, RLO, false);
    show_next(cx, &o);
    cx.update_window(o.win, |_, w, cx| w.press("backspace", cx))
        .unwrap();
    hinted(cx, o.win);
    assert_eq!(value(cx, &o), "abc");
    assert_eq!(hint_ends(cx, &o), [] as [usize; 0]);
    assert_eq!(note(cx, &o), None);
}

#[gpui_kit::test]
fn a_marked_cluster_is_filled_and_framed_around_its_hint(cx: &mut TestAppContext) {
    let o = opened(cx, "a\u{202e}bc\nx\u{200d}y", false);
    assert_eq!(
        framed(cx, &o),
        [1..4, 1..4, 7..11, 7..11],
        "a fill and a frame over each whole cluster"
    );
    let around = (o.editor).read_with(cx, |s, _| s.range_to_bounds(&(1..4)).expect("laid out"));
    assert!(
        around.size.width >= px(20.),
        "the label is inside: {around:?}"
    );
    show_next(cx, &o);
    cx.update_window(o.win, |_, w, cx| w.press("backspace", cx))
        .unwrap();
    hinted(cx, o.win);
    assert_eq!(value(cx, &o), "abc\nx\u{200d}y");
    assert_eq!(framed(cx, &o), [4..8, 4..8]);
}

#[gpui_kit::test]
fn a_clean_editor_has_no_frame(cx: &mut TestAppContext) {
    let o = opened(cx, "abc", false);
    assert_eq!(framed(cx, &o), [] as [Range<usize>; 0]);
}

// An override behind more harmless hidden characters than the cap still gets its hint: it
// takes the newest one a harmless character holds.
#[test]
fn a_direction_control_past_the_cap_takes_a_hint_from_a_harmless_character() {
    let text = format!("{}a\u{202e}b\u{200b}", "x\u{200b}\n".repeat(300));
    let found = hidden_inlays::scan(&text);
    assert_eq!(found.count, 302);
    assert_eq!(found.marks.len(), MAX_INLAYS);
    let last = found.marks.last().expect("marks");
    assert_eq!((last.c, last.line, last.column), ('\u{202e}', 300, 2));
    assert_eq!((last.start, last.end), (300 * 5 + 1, 300 * 5 + 4));
    assert_eq!(
        found.marks[MAX_INLAYS - 2].line,
        254,
        "line 255 gave its hint up"
    );
    assert!(
        found.marks.is_sorted_by_key(|m| m.end),
        "text order is kept"
    );
}

#[test]
fn direction_controls_past_the_cap_are_counted_and_not_marked() {
    let text = "\u{202e}x\n".repeat(MAX_INLAYS + 4);
    let found = hidden_inlays::scan(&text);
    assert_eq!((found.marks.len(), found.unmarked()), (MAX_INLAYS, 4));
    assert_eq!(found.marks.last().map(|m| m.line), Some(255));
}

#[test]
fn a_direction_control_evicts_no_other_direction_control() {
    // One harmless character, then a full cap of overrides, then one more harmless one.
    let text = format!("\u{200b}\n{}\u{200b}", "\u{202e}x\n".repeat(MAX_INLAYS));
    let found = hidden_inlays::scan(&text);
    assert_eq!(found.marks.len(), MAX_INLAYS);
    assert!(
        found.marks.iter().all(|m| m.c == '\u{202e}'),
        "only overrides"
    );
    assert_eq!(found.unmarked(), 2);
}

#[gpui_kit::test]
fn the_note_counts_what_the_cap_left_unmarked_behind_an_override(cx: &mut TestAppContext) {
    let text = format!("{}a\u{202e}b", "x\u{200b}\n".repeat(300));
    let o = opened(cx, &text, false);
    assert_eq!(hint_ends(cx, &o).last(), Some(&(300 * 5 + 4)));
    assert_eq!(
        note(cx, &o).as_deref(),
        Some("301 hidden characters, 45 not marked")
    );
    assert_eq!(framed(cx, &o).len(), MAX_INLAYS * 2);
}

#[gpui_kit::test]
fn joined_sequences_get_no_hint_and_no_note(cx: &mut TestAppContext) {
    // A family emoji, Persian with a non-joiner, and a heart with its emoji selector.
    let text = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645} \u{2764}\u{fe0f}";
    let o = opened(cx, text, false);
    assert_eq!(hint_ends(cx, &o), [] as [usize; 0]);
    assert_eq!(note(cx, &o), None);
}

#[gpui_kit::test]
fn an_escape_character_is_marked(cx: &mut TestAppContext) {
    let o = opened(cx, "a\u{1b}[31mred\tb\r\nc", false);
    assert_eq!(hint_ends(cx, &o), [2], "tab and the line ending are left");
    assert_eq!(
        o.scan.read_with(cx, |s, _| s.label()).as_deref(),
        Some("1 hidden character. First: U+001B on line 1")
    );
}

#[gpui_kit::test]
fn past_the_cap_the_note_says_how_many_were_not_marked(cx: &mut TestAppContext) {
    let text = "x\u{200b}\n".repeat(300);
    let o = opened(cx, &text, false);
    assert_eq!(hint_ends(cx, &o).len(), MAX_INLAYS);
    assert_eq!(MAX_INLAYS, 256);
    assert_eq!(
        note(cx, &o).as_deref(),
        Some("300 hidden characters, 44 not marked")
    );
}

const OUT_OF_ORDER: &str = "; a line holding them may show out of order";

#[gpui_kit::test]
fn a_huge_single_line_gets_a_bar_and_no_hint_and_the_note_says_so(cx: &mut TestAppContext) {
    let mut text = "x".repeat(5 * 1024 * 1024);
    text.insert(2_000_000, '\u{202e}');
    let o = opened(cx, &text, false);
    assert_eq!(hint_ends(cx, &o), [] as [usize; 0]);
    let bar = 2_000_000..2_000_003;
    assert_eq!(framed(cx, &o), [bar], "an outline alone");
    assert_eq!(
        note(cx, &o),
        Some(format!("1 hidden character, 1 not marked{OUT_OF_ORDER}"))
    );
    show_next(cx, &o);
    assert_eq!(selection(cx, &o), 2_000_000..2_000_003);
    assert_eq!(o.editor.read_with(cx, |s, _| s.text().len()), text.len());
}

#[gpui_kit::test]
fn a_line_at_the_length_limit_is_marked_and_one_past_it_gets_a_bar(cx: &mut TestAppContext) {
    let at_limit = format!("\u{202e}{}", "x".repeat(LONG_LINE - 3));
    let past = format!("\u{202e}{}", "x".repeat(LONG_LINE - 2));
    let o = opened(cx, &format!("{at_limit}\n{past}"), false);
    assert_eq!(hint_ends(cx, &o), [3]);
    let second = LONG_LINE + 1;
    assert_eq!(framed(cx, &o), [0..3, 0..3, second..second + 3]);
    assert_eq!(
        note(cx, &o),
        Some(format!("2 hidden characters, 1 not marked{OUT_OF_ORDER}"))
    );
}

// A long line's bars share the hints' limit, and a direction control gets one first.
#[test]
fn the_bars_of_a_long_line_are_capped_with_direction_controls_first() {
    let text = format!("ok\n{}a\u{202e}b", "x\u{200b}".repeat(1000));
    let found = hidden_inlays::scan(&text);
    assert_eq!((found.count, found.marks.len()), (1001, 0));
    assert_eq!(found.bars.len(), MAX_INLAYS);
    let at = 3 + 1000 * 4 + 1;
    assert_eq!(found.bars.last(), Some(&(at..at + 3)), "the override's bar");
    assert_eq!(found.bars[MAX_INLAYS - 2], 3 + 254 * 4 + 1..3 + 255 * 4);
}

#[gpui_kit::test]
fn show_next_brings_a_character_far_down_into_view(cx: &mut TestAppContext) {
    let text = format!("{}a\u{202e}b", "line\n".repeat(500));
    let o = opened(cx, &text, false);
    let rows = o.editor.read_with(cx, |s, _| s.visible_row_range());
    assert!(rows.is_some_and(|r| !r.contains(&500)), "starts at the top");
    show_next(cx, &o);
    frame(cx, o.win);
    let rows = o.editor.read_with(cx, |s, _| s.visible_row_range());
    assert!(rows.clone().is_some_and(|r| r.contains(&500)), "{rows:?}");
}

#[gpui_kit::test]
fn the_reserved_row_keeps_the_editor_still_as_the_note_comes_and_goes(cx: &mut TestAppContext) {
    let o = opened(cx, "abc", false);
    let (code, row) = (bounds(cx, o.win, "code"), bounds(cx, o.win, "row"));
    let height = apinata_app::style::at_zoom(NOTE_HEIGHT, 1.0);
    assert_eq!(row.size.height, height, "kept while there is no note");
    assert!(!shown(cx, o.win, "note"));
    cx.update_window(o.win, |_, w, cx| w.input("\u{202e}", cx))
        .unwrap();
    hinted(cx, o.win);
    assert!(shown(cx, o.win, "note"));
    assert_eq!(bounds(cx, o.win, "code"), code, "the editor keeps its room");
    assert_eq!(bounds(cx, o.win, "row"), row);
    let note = bounds(cx, o.win, "note");
    assert_eq!(note.size.height, height);
    assert!(
        note.top() >= code.bottom(),
        "under the editor: {note:?} {code:?}"
    );
    cx.update_window(o.win, |_, w, cx| w.press("backspace", cx))
        .unwrap();
    hinted(cx, o.win);
    assert!(!shown(cx, o.win, "note"));
    assert_eq!(bounds(cx, o.win, "code"), code);
}

// The chip is the same note sized to its words, for a toolbar.
#[gpui_kit::test]
fn the_chip_is_the_note_with_its_ids_and_no_wider_than_its_words(cx: &mut TestAppContext) {
    struct Bar(Entity<HiddenScan>);
    impl Render for Bar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(600.))
                .flex()
                .children(hidden_chip("chip", &self.0, cx))
        }
    }
    let o = opened(cx, RLO, false);
    let scan = o.scan.clone();
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                cx.new(|_| Bar(scan))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    let (chip, label) = cx
        .update_window(win, |_, w, _| {
            let chip = w.find("chip");
            (chip.bounds(), chip.label().map(str::to_owned))
        })
        .unwrap();
    assert!(chip.size.width < px(300.), "sized to its words: {chip:?}");
    let height = apinata_app::style::at_zoom(NOTE_HEIGHT, 1.0);
    assert!(chip.size.height <= height, "{chip:?}");
    assert_eq!(
        label.as_deref(),
        Some("1 hidden character. First: U+202E on line 1")
    );
    assert!(shown(cx, win, "chip-next"));
}

#[gpui_kit::test]
fn show_next_is_the_tab_stop_after_the_editor_and_enter_presses_it(cx: &mut TestAppContext) {
    let o = opened(cx, RLO, false);
    cx.update_window(o.win, |_, w, cx| w.focus_next(cx))
        .unwrap();
    frame(cx, o.win);
    let on = cx
        .update_window(o.win, |_, w, _| w.find("note-next").focused())
        .unwrap();
    assert_eq!(on, Some(true), "one Tab from the editor");
    cx.update_window(o.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, o.win);
    assert_eq!(selection(cx, &o), 1..4);
}

// The kit redraws an editor once after every hint fetch, since a hint's colour may have changed.
// The scan adds no redraw of its own to a fetch that finds what is already drawn, and that one
// redraw asks for no further fetch.
#[gpui_kit::test]
fn a_fetch_that_changes_no_frame_redraws_the_editor_once_and_then_rests(cx: &mut TestAppContext) {
    use std::cell::Cell;
    use std::rc::Rc;
    for text in ["abc", RLO] {
        let o = opened(cx, text, false);
        let end = text.len();
        o.editor
            .update(cx, |s, cx| s.set_selected_range(end..end, cx));
        cx.update_window(o.win, |_, w, cx| w.press("x", cx))
            .unwrap();
        hinted(cx, o.win);
        // Typing and deleting leaves the same text, so the next fetch finds the same marks.
        cx.update_window(o.win, |_, w, cx| w.press("y", cx))
            .unwrap();
        cx.update_window(o.win, |_, w, cx| w.press("backspace", cx))
            .unwrap();
        frame(cx, o.win);
        let before = framed(cx, &o);
        let scans = Rc::new(Cell::new(0));
        let told = Rc::clone(&scans);
        let _scan = cx.update(|cx| cx.observe(&o.scan, move |_, _| told.set(told.get() + 1)));
        let redraws = Rc::new(Cell::new(0));
        let seen = Rc::clone(&redraws);
        let _sub = cx.update(|cx| cx.observe(&o.editor, move |_, _| seen.set(seen.get() + 1)));
        hinted(cx, o.win);
        assert_eq!(framed(cx, &o), before);
        assert_eq!(scans.get(), 0, "the scan reports nothing new for {text:?}");
        assert!(redraws.take() <= 1, "for {text:?}");
        for _ in 0..3 {
            hinted(cx, o.win);
        }
        assert_eq!(redraws.get(), 0, "the editor rests for {text:?}");
    }
}

// Where the kit will put each hint the scan asks for: its line and column, resolved as the
// kit resolves them, must land on the byte just past the character.
#[test]
fn every_mark_resolves_to_the_end_of_its_character() {
    use gpui_kit::component::{Rope, RopeExt as _};
    use lsp_types::Position;
    let long = format!("\u{200b}{}", "x".repeat(LONG_LINE));
    let text = format!(
        "a\u{202e}b\u{200b}c\u{1b}\r\n\u{1f600}\u{00e9}\u{202d}z\n{long}\n\u{feff}\u{4e2d}\u{2060}\n"
    );
    let found = hidden_inlays::scan(&text);
    let rope = Rope::from(text.as_str());
    let named: String = found.marks.iter().map(|m| m.c).collect();
    assert_eq!(
        named, "\u{202e}\u{200b}\u{1b}\u{202d}\u{feff}\u{2060}",
        "the long line's character is counted and not marked"
    );
    assert_eq!(found.count, 7);
    let long_at = text.find(&long).expect("the long line");
    let bar = long_at..long_at + 3;
    assert_eq!(found.bars, [bar]);
    for mark in &found.marks {
        let at = rope.position_to_offset(&Position::new(mark.line, mark.column));
        assert_eq!(at, mark.end, "{mark:?}");
        assert!(text[..mark.end].ends_with(mark.c), "{mark:?}");
    }
}

// A hidden character inside a cluster is hinted once, at the cluster's end, where the kit
// resolves the mark's line and column to.
#[test]
fn a_hidden_character_inside_a_cluster_is_hinted_at_the_clusters_end() {
    use gpui_kit::component::{Rope, RopeExt as _};
    use lsp_types::Position;
    let text = "x\n\u{5d0}\u{34f}\u{5b8} a\u{200d}b a\u{e0062}\u{e0063}";
    let found = hidden_inlays::scan(text);
    let rope = Rope::from(text);
    let marks: Vec<_> = (found.marks.iter())
        .map(|m| (m.c, m.start..m.end, m.line, m.column))
        .collect();
    assert_eq!(
        marks,
        [
            ('\u{34f}', 2..8, 1, 3),
            ('\u{200d}', 9..13, 1, 6),
            ('\u{e0062}', 15..24, 1, 11)
        ]
    );
    assert_eq!(
        found.count, 4,
        "the second tag is counted and shares the hint"
    );
    for mark in &found.marks {
        let at = rope.position_to_offset(&Position::new(mark.line, mark.column));
        assert_eq!(at, mark.end, "{mark:?}");
    }
}
