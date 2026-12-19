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
    AnyElement, App, Context, Entity, Result, SharedString, Subscription, Task,
    TestSupportExt as _, WeakEntity, Window, div,
};
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel, Position};

use crate::ui::SolidRing as _;

/// The most hints one document carries; past it the note still counts every character.
pub const MAX_INLAYS: usize = 256;

/// A line longer than this many bytes gets no hint; its characters are still counted. It is
/// one byte under where the kit starts drawing only the part of a line in view, which a
/// hint on the line would switch off.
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
    // The marks a direction control may take over, oldest first.
    let mut spare: Vec<usize> = Vec::new();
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
                while let Some(more) = hidden.next_if(|more| more.cluster == first.cluster) {
                    bidi |= is_direction_control(more.c);
                    found.count += 1;
                }
                if long || !room(&mut found.marks, &mut spare, bidi) {
                    continue;
                }
                let HiddenChar { c, cluster, .. } = first;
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

// Whether one more mark fits. At the cap a direction control frees the newest spare mark,
// which is the last of them in text order, so the marks before it keep their places.
fn room(marks: &mut Vec<Mark>, spare: &mut Vec<usize>, bidi: bool) -> bool {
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
                scan.frame(&found.marks, cx);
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

    /// The [`hidden_note`] of this editor, for the slot right under it.
    pub fn note(&self, id: impl Into<SharedString>, cx: &App) -> Option<AnyElement> {
        hidden_note(id, &self.scan, cx)
    }
}

impl HiddenScan {
    /// What the last scan found.
    pub fn found(&self) -> &Found {
        &self.found
    }

    /// The byte ranges drawn with a frame, a fill and then an outline for each marked cluster.
    pub fn framed(&self, cx: &App) -> Vec<Range<usize>> {
        self.frames.get_ranges(cx)
    }

    // Draws a danger-toned fill and outline over each marked cluster. The outline's right
    // edge is past the hint, so the label reads as part of the mark, like a token in a cell.
    fn frame(&self, marks: &[Mark], cx: &mut App) {
        let danger = cx.theme().danger;
        let over = |mark: &Mark, style, colour| {
            RangeDecoration::new(mark.start..mark.end)
                .with_style(style)
                .with_color(colour)
        };
        let frames = marks
            .iter()
            .flat_map(|mark| {
                [
                    over(mark, RangeDecorationStyle::Fill, danger.opacity(0.12)),
                    over(mark, RangeDecorationStyle::Frame, danger),
                ]
            })
            .collect();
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
        Some(match self.found.unmarked() {
            0 => format!("{count} hidden {noun}"),
            unmarked => format!("{count} hidden {noun}, {unmarked} not marked"),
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
/// button that steps through them; `None` when there is none, so it takes no room.
pub fn hidden_note(
    id: impl Into<SharedString>,
    scan: &Entity<HiddenScan>,
    cx: &App,
) -> Option<AnyElement> {
    let id: SharedString = id.into();
    let state = scan.read(cx);
    let (text, label) = (state.text()?, state.label()?);
    let scan = scan.clone();
    Some(
        h_flex()
            .id(id.clone())
            .test_support()
            .aria_label(label)
            .w_full()
            .flex_none()
            .gap(crate::style::SPACE_2)
            .items_center()
            .child(
                div()
                    .text_size(crate::style::TEXT_SMALL)
                    .text_color(cx.theme().warning)
                    .child(text),
            )
            .child(
                Button::new(SharedString::from(format!("{id}-next")))
                    .solid_ring(cx)
                    .ghost()
                    .xsmall()
                    .label("Show next")
                    .tooltip("Select the next hidden character")
                    .on_click(move |_, window, cx| {
                        scan.update(cx, |scan, cx| scan.show_next(window, cx));
                    }),
            )
            .into_any_element(),
    )
}
