//! Marks each stand-alone hidden character of a code editor with an inlay hint named by its
//! code point inside a danger-toned frame, and counts them for the editor's note. Hint and
//! frame are drawn only: the buffer, a copy, undo and a save keep the real bytes.

use std::ops::Range;
use std::rc::Rc;

use apinata_core::{HiddenChar, standalone_hidden};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    EditorState, InlayHintProvider, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle,
};
use gpui_kit::component::{Rope, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, Hsla, Rems, Result, SharedString, Subscription, Task,
    TestSupportExt as _, WeakEntity, Window, div,
};
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel, Position};

use crate::ui::SolidRing as _;

/// The most hints one document carries, and the most bars; past it the note still counts
/// every character.
pub const MAX_INLAYS: usize = 256;

/// The height of the note as a row, so a reserved row and a shown note match. It grows
/// with the interface zoom, as the note's button does.
pub const NOTE_HEIGHT: Rems = crate::style::ui(24.);

/// A line longer than this many bytes gets no hint, only a bar at each hidden character,
/// which is still counted: a hint makes the kit measure the whole line's wrapping the slow
/// way on every keystroke.
pub const LONG_LINE: usize = 2047;

/// One hint the scan asks for: where it goes and the character it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// The byte offset where the character's grapheme cluster starts.
    pub start: usize,
    /// The byte offset just past the character's grapheme cluster.
    pub end: usize,
    /// The zero-based line of the character.
    pub line: u32,
    /// The characters from the line's start to the end of this one's cluster.
    pub column: u32,
    /// The hidden character.
    pub c: char,
}

/// What one pass over a document found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// The hints to draw, in text order; at most [`MAX_INLAYS`].
    pub marks: Vec<Mark>,
    /// The characters on lines past [`LONG_LINE`], which get a bar each and no hint, in text
    /// order; at most [`MAX_INLAYS`].
    pub bars: Vec<Range<usize>>,
    /// Every stand-alone hidden character, marked or not.
    pub count: usize,
    /// The first one and its one-based line.
    pub first: Option<(char, usize)>,
}

impl Found {
    /// How many characters were counted but got no hint.
    pub fn unmarked(&self) -> usize {
        self.count - self.marks.len()
    }
}

// Whether a line may hold a hidden character at all: every one is non-ASCII or an ASCII
// control, so plain lines are skipped without cutting them into clusters.
fn suspect(line: &str) -> bool {
    line.bytes()
        .any(|b| b >= 0x7f || (b < 0x20 && b != b'\t' && b != b'\r'))
}

/// Whether `c` can reorder the text drawn around it.
pub(crate) fn is_direction_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// Finds the stand-alone hidden characters of `text`, line by line. Control characters
/// other than tab, newline and carriage return count too. A cluster holding a direction
/// control is marked first: past the cap it takes the hint of the newest cluster without one.
pub fn scan(text: &str) -> Found {
    let mut found = Found::default();
    // The marks, and the bars, a direction control may take over, oldest first.
    let (mut spare, mut spare_bars) = (Vec::new(), Vec::new());
    let mut start = 0;
    for (line_no, line) in text.split('\n').enumerate() {
        if suspect(line) {
            let long = line.len() > LONG_LINE;
            // The column is counted on from the last mark, so a line is walked once.
            let (mut from, mut column) = (0, 0);
            let mut hidden = standalone_hidden(line).peekable();
            // One hint per cluster, at its end: a hint inside would split how it is shaped.
            while let Some(first) = hidden.next() {
                let mut bidi = is_direction_control(first.c);
                found.count += 1;
                found.first.get_or_insert((first.c, line_no + 1));
                if long {
                    bar(&mut found.bars, &mut spare_bars, start, &first);
                }
                while let Some(more) = hidden.next_if(|more| more.cluster == first.cluster) {
                    bidi |= is_direction_control(more.c);
                    found.count += 1;
                    if long {
                        bar(&mut found.bars, &mut spare_bars, start, &more);
                    }
                }
                if long {
                    continue;
                }
                let HiddenChar { c, cluster, .. } = first;
                if !room(&mut found.marks, &mut spare, bidi) {
                    continue;
                }
                column += line[from..cluster.end].chars().count();
                from = cluster.end;
                if !bidi {
                    spare.push(found.marks.len());
                }
                found.marks.push(Mark {
                    start: start + cluster.start,
                    end: start + cluster.end,
                    line: u32::try_from(line_no).unwrap_or(u32::MAX),
                    column: u32::try_from(column).unwrap_or(u32::MAX),
                    c,
                });
            }
        }
        start += line.len() + 1;
    }
    found
}

// Gives one hidden character of a long line, which starts at byte `start`, its bar.
fn bar(bars: &mut Vec<Range<usize>>, spare: &mut Vec<usize>, start: usize, hidden: &HiddenChar) {
    let bidi = is_direction_control(hidden.c);
    if !room(bars, spare, bidi) {
        return;
    }
    if !bidi {
        spare.push(bars.len());
    }
    let at = start + hidden.at;
    bars.push(at..at + hidden.c.len_utf8());
}

// Whether one more mark fits. At the cap a direction control frees the newest spare mark,
// which is the last of them in text order, so the marks before it keep their places.
fn room<T>(marks: &mut Vec<T>, spare: &mut Vec<usize>, bidi: bool) -> bool {
    if marks.len() < MAX_INLAYS {
        return true;
    }
    if !bidi {
        return false;
    }
    spare.pop().map(|ix| marks.remove(ix)).is_some()
}

/// `c` named by its code point, as a hint and the note show it.
pub fn code_point(c: char) -> String {
    format!("U+{:04X}", u32::from(c))
}

/// The hidden characters of one code editor, as the last scan left them.
pub struct HiddenScan {
    editor: Entity<EditorState>,
    found: Found,
    frames: RangeDecorationCollection,
    // The colour the frames were last drawn in.
    tone: Option<Hsla>,
}

struct Hints {
    scan: WeakEntity<HiddenScan>,
}

impl InlayHintProvider for Hints {
    fn inlay_hints(
        &self,
        text: &Rope,
        _: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<InlayHint>>> {
        // The rope is cheap to clone; copying it out and walking it happen off the UI thread.
        let text = text.clone();
        let work = cx.background_spawn(async move { scan(&text.to_string()) });
        let scan = self.scan.clone();
        cx.spawn(async move |cx| {
            let found = work.await;
            let hints = found
                .marks
                .iter()
                .map(|mark| InlayHint {
                    position: Position::new(mark.line, mark.column),
                    label: InlayHintLabel::String(code_point(mark.c)),
                    // A parameter hint keeps the caret, and typing, on its far side.
                    kind: Some(InlayHintKind::PARAMETER),
                    text_edits: None,
                    tooltip: None,
                    // The room keeps the frame around the label off its neighbours.
                    padding_left: Some(true),
                    padding_right: Some(true),
                    data: None,
                })
                .collect();
            scan.update(cx, |scan, cx| {
                scan.frame(&found, cx);
                if scan.found != found {
                    scan.found = found;
                    cx.notify();
                }
            })
            .ok();
            Ok(hints)
        })
    }
}

/// Marks `editor`'s hidden characters from now on: the kit asks again after every change.
/// The returned scan feeds [`hidden_note`]; observe it to redraw when the count changes.
pub fn install(editor: &Entity<EditorState>, cx: &mut App) -> Entity<HiddenScan> {
    let frames = editor.update(cx, |state, cx| {
        state.create_range_decorations_collection(Vec::new(), cx)
    });
    let scan = cx.new(|_| HiddenScan {
        editor: editor.clone(),
        found: Found::default(),
        frames,
        tone: None,
    });
    let provider = Rc::new(Hints {
        scan: scan.downgrade(),
    });
    editor.update(cx, |state, _| {
        state.lsp_mut().inlay_hint_provider = Some(provider);
    });
    scan
}

/// An editor's scan together with the redraw of the view that shows its note.
pub struct Watched {
    scan: Entity<HiddenScan>,
    _redraw: Subscription,
}

/// [`install`]s the scan on `editor` and redraws the view being built whenever it changes.
pub fn watch<V: 'static>(editor: &Entity<EditorState>, cx: &mut Context<V>) -> Watched {
    let scan = install(editor, cx);
    let redraw = cx.observe(&scan, |_, _, cx| cx.notify());
    Watched {
        scan,
        _redraw: redraw,
    }
}

impl Watched {
    /// The editor's scan.
    pub fn scan(&self) -> &Entity<HiddenScan> {
        &self.scan
    }

    /// The [`hidden_note`] of this editor, for the slot right under a read-only view.
    pub fn note(&self, id: impl Into<SharedString>, cx: &App) -> Option<AnyElement> {
        hidden_note(id, &self.scan, cx)
    }

    /// The [`hidden_chip`] of this editor, for its toolbar.
    pub fn chip(&self, id: impl Into<SharedString>, cx: &App) -> Option<AnyElement> {
        hidden_chip(id, &self.scan, cx)
    }

    /// The [`hidden_reserved`] row of this editor, for the slot right under it.
    pub fn reserved(&self, id: impl Into<SharedString>, cx: &App) -> AnyElement {
        hidden_reserved(id, &self.scan, cx)
    }
}

impl HiddenScan {
    /// What the last scan found.
    pub fn found(&self) -> &Found {
        &self.found
    }

    /// The byte ranges drawn over: a fill and then an outline for each marked cluster, then
    /// an outline for each bar.
    pub fn framed(&self, cx: &App) -> Vec<Range<usize>> {
        self.frames.get_ranges(cx)
    }

    // Draws a danger-toned fill and outline over each marked cluster. The outline's right
    // edge is past the hint, so the label reads as part of the mark, like a token in a cell.
    // A character without a hint, on a long line, gets the outline alone: around a character
    // of no width that is a thin bar.
    fn frame(&mut self, found: &Found, cx: &mut App) {
        let danger = cx.theme().danger;
        let over = |range: Range<usize>, style, colour| {
            RangeDecoration::new(range)
                .with_style(style)
                .with_color(colour)
        };
        let marks = found.marks.iter().flat_map(|mark| {
            let at = mark.start..mark.end;
            [
                over(at.clone(), RangeDecorationStyle::Fill, danger.opacity(0.12)),
                over(at, RangeDecorationStyle::Frame, danger),
            ]
        });
        let bars =
            (found.bars.iter()).map(|bar| over(bar.clone(), RangeDecorationStyle::Frame, danger));
        let frames: Vec<_> = marks.chain(bars).collect();
        // Setting redraws the editor, so a fetch that finds what is drawn sets nothing.
        let drawn = self.frames.get_ranges(cx);
        if self.tone == Some(danger) && drawn.iter().eq(frames.iter().map(|f| f.range())) {
            return;
        }
        self.tone = Some(danger);
        self.frames.set(frames, cx);
    }

    /// The note's words, or `None` while the editor holds no hidden character.
    pub fn text(&self) -> Option<String> {
        let count = self.found.count;
        if count == 0 {
            return None;
        }
        let noun = if count == 1 {
            "character"
        } else {
            "characters"
        };
        // A bar marks where a long line's character is, but does not hold the text after
        // it in order as a hint does.
        let order = match self.found.bars.is_empty() {
            true => "",
            false => "; a line holding them may show out of order",
        };
        Some(match self.found.unmarked() {
            0 => format!("{count} hidden {noun}"),
            unmarked => format!("{count} hidden {noun}, {unmarked} not marked{order}"),
        })
    }

    /// The note as a screen reader says it: the words, then the first character and its line.
    pub fn label(&self) -> Option<String> {
        let text = self.text()?;
        let (c, line) = self.found.first?;
        Some(format!("{text}. First: {} on line {line}", code_point(c)))
    }

    /// Selects the next hidden character after the selection, wrapping to the first, and
    /// brings it into view with the editor focused, so Delete removes it.
    pub fn show_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            // The text is read as it is now: the last scan may be an edit behind.
            let text = editor.value();
            let after = editor.selected_range().end;
            let mut all = standalone_hidden(&text).map(|hidden| (hidden.at, hidden.c));
            let first = all.next();
            let next = first
                .filter(|&(at, _)| at >= after)
                .or_else(|| all.find(|&(at, _)| at >= after))
                .or(first);
            if let Some((at, c)) = next {
                editor.set_selected_range(at..at + c.len_utf8(), cx);
                editor.focus(window, cx);
            }
        });
    }
}

/// The line under a code editor that says how many hidden characters it holds, with a
/// button that steps through them; `None` when there is none, so it takes no room. It suits
/// a read-only view, whose count changes only when a document loads.
pub fn hidden_note(
    id: impl Into<SharedString>,
    scan: &Entity<HiddenScan>,
    cx: &App,
) -> Option<AnyElement> {
    let row = h_flex().w_full().h(NOTE_HEIGHT).flex_none();
    note(row, id.into(), scan, cx)
}

/// The same note sized to its words, for the toolbar of an editor that has one.
pub fn hidden_chip(
    id: impl Into<SharedString>,
    scan: &Entity<HiddenScan>,
    cx: &App,
) -> Option<AnyElement> {
    note(h_flex().min_w_0(), id.into(), scan, cx)
}

/// A row of [`NOTE_HEIGHT`] that is always there and holds the note only while there is
/// one, so an editor typed into, with no toolbar, never moves when the note comes or goes.
pub fn hidden_reserved(
    id: impl Into<SharedString>,
    scan: &Entity<HiddenScan>,
    cx: &App,
) -> AnyElement {
    div()
        .w_full()
        .h(NOTE_HEIGHT)
        .flex_none()
        .children(hidden_note(id, scan, cx))
        .into_any_element()
}

/// Where a toolbar row holds its chip: the room the row's own controls leave at its end.
/// A chip wider than that room shortens its words, so it never pushes a control away.
/// The slot stays in the row while empty, so the row's gaps are the same with the chip.
pub fn chip_slot(chip: Option<AnyElement>) -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .justify_end()
        .children(chip)
}

// The note's words and its "Show next" button in `row`, which is the line or the chip.
fn note(row: Div, id: SharedString, scan: &Entity<HiddenScan>, cx: &App) -> Option<AnyElement> {
    let state = scan.read(cx);
    let (text, label) = (state.text()?, state.label()?);
    let tip = crate::ui::text_tooltip(format!("{id}-tip"), label.clone());
    let scan = scan.clone();
    Some(
        row.id(id.clone())
            .test_support()
            .aria_label(label)
            .gap(crate::style::SPACE_2)
            .items_center()
            .child(
                // With too little room the words keep their start, where the count is, and
                // lose their end; the tooltip says all of it.
                div()
                    .id(SharedString::from(format!("{id}-text")))
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::style::TEXT_SMALL)
                    .text_color(cx.theme().warning)
                    .child(text)
                    .tooltip(tip),
            )
            .child(
                div().flex_none().child(
                    Button::new(SharedString::from(format!("{id}-next")))
                        .solid_ring(cx)
                        .ghost()
                        .xsmall()
                        .label("Show next")
                        .tooltip("Select the next hidden character")
                        .on_click(move |_, window, cx| {
                            scan.update(cx, |scan, cx| scan.show_next(window, cx));
                        }),
                ),
            )
            .into_any_element(),
    )
}
