//! Plain-text line and word edits shared by the editor key maps, in UTF-8 byte offsets.

use std::ops::Range;

/// One replacement in the text and the selection it leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    /// The bytes replaced.
    pub range: Range<usize>,
    /// What replaces them.
    pub text: String,
    /// The selection after the edit, in the edited text.
    pub select: Range<usize>,
}

/// What Emacs's kill-line takes from `cursor`: the rest of the line, or with only blanks
/// left, the rest and its newline; `None` at the end of the text.
pub fn kill_range(text: &str, cursor: usize) -> Option<Range<usize>> {
    if cursor >= text.len() {
        return None;
    }
    let end = line_end(text, cursor);
    let content = content_end(text, end);
    let rest = text.get(cursor..content).unwrap_or("");
    if rest.trim_matches([' ', '\t']).is_empty() {
        Some(cursor..(end + 1).min(text.len()))
    } else {
        Some(cursor..content)
    }
}

/// Copies the lines under `sel` above themselves and selects the same text in the lower copy.
pub fn duplicate_lines(text: &str, sel: Range<usize>) -> TextEdit {
    let block = Block::of(text, &sel);
    let copy = format!("{}{}", &text[block.start..block.content], newline(text));
    let shift = copy.len();
    TextEdit {
        range: block.start..block.start,
        text: copy,
        select: sel.start + shift..sel.end + shift,
    }
}

/// Removes the lines under `sel` with their newline; on the last line, with the newline
/// before them. `None` on an empty text.
pub fn delete_lines(text: &str, sel: Range<usize>) -> Option<TextEdit> {
    if text.is_empty() {
        return None;
    }
    let block = Block::of(text, &sel);
    let range = if block.end < text.len() {
        block.start..block.end + 1
    } else if block.start > 0 {
        content_end(text, block.start - 1)..text.len()
    } else {
        0..text.len()
    };
    let rest = format!("{}{}", &text[..range.start], &text[range.end..]);
    let caret = line_start(&rest, range.start.min(rest.len()));
    Some(TextEdit {
        range,
        text: String::new(),
        select: caret..caret,
    })
}

/// Swaps the lines under `sel` with the line above (`up`) or below, keeping the selection on
/// the moved text; `None` at the text's first or last line.
pub fn move_lines(text: &str, sel: Range<usize>, up: bool) -> Option<TextEdit> {
    let block = Block::of(text, &sel);
    let lines = &text[block.start..block.content];
    if up {
        if block.start == 0 {
            return None;
        }
        let other = line_start(text, block.start - 1);
        let other_content = content_end(text, block.start - 1);
        let sep = &text[other_content..block.start];
        let shift = block.start - other;
        Some(TextEdit {
            range: other..block.content,
            text: format!("{lines}{sep}{}", &text[other..other_content]),
            select: sel.start - shift..sel.end - shift,
        })
    } else {
        if block.end >= text.len() {
            return None;
        }
        let other = block.end + 1;
        let other_content = content_end(text, line_end(text, other));
        let sep = &text[block.content..other];
        let below = &text[other..other_content];
        let shift = below.len() + sep.len();
        Some(TextEdit {
            range: block.start..other_content,
            text: format!("{below}{sep}{lines}"),
            select: sel.start + shift..sel.end + shift,
        })
    }
}

/// Joins the lines under `sel`, or the caret's line with the next, dropping the indent of
/// each joined line and putting one space between non-empty parts. `None` with nothing to join.
pub fn join_lines(text: &str, sel: Range<usize>) -> Option<TextEdit> {
    let block = Block::of(text, &sel);
    let single = !text[block.start..block.end].contains('\n');
    let end = if single {
        if block.end >= text.len() {
            return None;
        }
        content_end(text, line_end(text, block.end + 1))
    } else {
        block.content
    };
    let mut parts = text[block.start..end].split('\n');
    let first = parts.next().unwrap_or("").trim_end_matches('\r');
    let mut joined = first.trim_end().to_string();
    let join_at = joined.len();
    for part in parts {
        let part = part.trim_end_matches('\r').trim();
        if !part.is_empty() {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(part);
        }
    }
    let select = if single {
        block.start + join_at..block.start + join_at
    } else {
        block.start..block.start + joined.len()
    };
    Some(TextEdit {
        range: block.start..end,
        text: joined,
        select,
    })
}

/// The whole lines from `sel`'s start through the line holding its end, newline included,
/// so a repeat on a selected line takes the next one too.
pub fn select_lines(text: &str, sel: Range<usize>) -> Range<usize> {
    let end = line_end(text, sel.end.min(text.len()));
    line_start(text, sel.start)..(end + 1).min(text.len())
}

/// The word around `at`, or the one ending at it; an empty range at `at` with no word there.
pub fn word_at(text: &str, at: usize) -> Range<usize> {
    let at = at.min(text.len());
    let from = if class_at(text, at) == Class::Word {
        at
    } else if at > 0 && class_at(text, prev(text, at)) == Class::Word {
        prev(text, at)
    } else {
        return at..at;
    };
    let mut start = from;
    while start > 0 && class_at(text, prev(text, start)) == Class::Word {
        start = prev(text, start);
    }
    let mut end = from;
    while end < text.len() && class_at(text, end) == Class::Word {
        end = next(text, end);
    }
    start..end
}

/// The next `needle` at or after `after`, wrapping to the text's start; `None` for an empty
/// needle or no match.
pub fn next_occurrence(text: &str, needle: &str, after: usize) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let after = after.min(text.len());
    let at = text
        .get(after..)
        .and_then(|rest| rest.find(needle).map(|i| after + i))
        .or_else(|| text.find(needle))?;
    Some(at..at + needle.len())
}

// The lines a selection covers: from the first line's start to the last line's newline (or
// the text's end), and where that last line's text stops before a CRLF's `\r`. A selection
// ending at a line's start leaves that line out, as it holds none of it.
struct Block {
    start: usize,
    content: usize,
    end: usize,
}

impl Block {
    fn of(text: &str, sel: &Range<usize>) -> Block {
        let start_at = sel.start.min(text.len());
        let mut last = sel.end.min(text.len()).max(start_at);
        if last > start_at && line_start(text, last) == last {
            last -= 1;
        }
        let end = line_end(text, last);
        Block {
            start: line_start(text, start_at),
            content: content_end(text, end),
            end,
        }
    }
}

// Where a line's text stops, given its newline offset: before the `\r` of a CRLF.
fn content_end(text: &str, newline_at: usize) -> usize {
    if newline_at > 0 && text[newline_at..].starts_with('\n') && text[..newline_at].ends_with('\r')
    {
        newline_at - 1
    } else {
        newline_at
    }
}

// The text's own line ending, so an inserted line matches the lines around it.
fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

// Characters fall in three classes, and a word is a run of one class other than space.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Space,
    Word,
    Punct,
}

pub(crate) fn class_at(text: &str, at: usize) -> Class {
    match text[at..].chars().next() {
        Some(c) if c.is_whitespace() => Class::Space,
        Some(c) if c.is_alphanumeric() || c == '_' => Class::Word,
        Some(_) => Class::Punct,
        None => Class::Space,
    }
}

pub(crate) fn prev(text: &str, at: usize) -> usize {
    text[..at]
        .chars()
        .next_back()
        .map_or(at, |c| at - c.len_utf8())
}

pub(crate) fn next(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
}

pub(crate) fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

// The offset of the line's newline, or the text's end on the last line.
pub(crate) fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}
