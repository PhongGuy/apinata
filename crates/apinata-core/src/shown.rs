//! Text as a display draws it, and finding a secret by how it is drawn rather than by its bytes.

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// `c` as a display draws it: `None` for a format or default-ignorable character, which draws
/// nothing or reorders the text around it, or for a control other than tab, line feed and
/// carriage return; a plain space for any other space, else `c`.
pub(crate) fn shown_char(c: char) -> Option<char> {
    let ignorable = matches!(
        u32::from(c),
        0xAD | 0x34F
            | 0x61C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFF8
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    );
    // A control has no glyph of its own: a fallback font may draw it as a box or as a blank
    // zero-width glyph, so it counts as nothing. Tab and line breaks still draw as space.
    let control = c.is_control() && !matches!(c, '\t' | '\n' | '\r');
    match c.general_category() {
        _ if ignorable || control => None,
        GeneralCategory::Format => None,
        GeneralCategory::SpaceSeparator => Some(' '),
        _ => Some(c),
    }
}

/// `text` as a display draws it: without format, default-ignorable and control characters
/// other than tab and line breaks, and with every space as a plain space.
pub fn shown_text(text: &str) -> String {
    text.chars().filter_map(shown_char).collect()
}

/// Fewest characters a secret must draw as to be matched as drawn; a shorter drawn form would
/// mask ordinary text, so such a secret is matched as written.
const MIN_DRAWN_CHARS: usize = 4;

/// A secret as a display draws it, upper-cased, with how many characters drawn as nothing sit at
/// its start and end, which a match takes along when the text has them there too.
pub(crate) struct Drawn {
    text: String,
    lead: usize,
    trail: usize,
}

impl Drawn {
    /// `form` as drawn, or `None` when it draws as fewer characters than the floor.
    pub(crate) fn of(form: &str) -> Option<Drawn> {
        let text = shown_text(form).to_ascii_uppercase();
        if text.chars().count() < MIN_DRAWN_CHARS {
            return None;
        }
        let hidden = |c: &char| shown_char(*c).is_none();
        let lead = form.chars().take_while(hidden).count();
        let trail = form.chars().rev().take_while(hidden).count();
        Some(Drawn { text, lead, trail })
    }
}

// Whether byte `b` is ASCII that a display draws as itself: anything but a hidden control.
// A byte test, so plain ASCII text skips the Unicode tables.
fn draws_as_is(b: u8) -> bool {
    b.is_ascii() && (!b.is_ascii_control() || matches!(b, b'\t' | b'\n' | b'\r'))
}

/// A text's drawn form, ASCII upper-cased, with the way back to the text's own byte offsets,
/// so a secret found in what a display draws masks the bytes that draw it.
pub(crate) struct Shown<'a> {
    text: &'a str,
    folded: String,
    // Where the drawn form and the text stop moving together: (drawn offset, text offset), each
    // holding until the next. None for text that draws as it is: ASCII without hidden controls.
    marks: Vec<(usize, usize)>,
}

impl<'a> Shown<'a> {
    pub(crate) fn new(text: &'a str) -> Shown<'a> {
        let mut folded = String::with_capacity(text.len());
        let mut marks = Vec::new();
        if text.bytes().all(draws_as_is) {
            folded.push_str(&text.to_ascii_uppercase());
            return Shown {
                text,
                folded,
                marks,
            };
        }
        let (mut drawn_at, mut text_at) = (0, 0);
        for (i, c) in text.char_indices() {
            let Some(d) = shown_char(c) else { continue };
            let at = folded.len();
            if text_at + (at - drawn_at) != i {
                (drawn_at, text_at) = (at, i);
                marks.push((at, i));
            }
            folded.push(d.to_ascii_uppercase());
        }
        Shown {
            text,
            folded,
            marks,
        }
    }

    // The text offset of drawn offset `at`.
    fn text_at(&self, at: usize) -> usize {
        let ix = self.marks.partition_point(|&(d, _)| d <= at);
        let (d, t) = ix.checked_sub(1).map_or((0, 0), |ix| self.marks[ix]);
        t + (at - d)
    }

    /// For each drawn character where a non-empty proper prefix of `needle` starts, the text
    /// span that draws the longest such prefix there.
    pub(crate) fn prefixes(&self, needle: &Drawn) -> Vec<(usize, usize)> {
        let n = needle.text.as_bytes();
        let mut spans = Vec::new();
        for (j, _) in self.folded.char_indices() {
            let common = (n.iter().zip(&self.folded.as_bytes()[j..]))
                .take_while(|(a, b)| a == b)
                .count();
            let mut d = common.min(n.len() - 1);
            while !needle.text.is_char_boundary(d) {
                d -= 1;
            }
            if d == 0 {
                continue;
            }
            // The prefix's last drawn character starts on a mark-exact offset, so its text
            // character is found whole there.
            let last = needle.text[..d]
                .char_indices()
                .next_back()
                .map_or(0, |(k, _)| k);
            let at = self.text_at(j + last);
            let len = self.text[at..].chars().next().map_or(1, char::len_utf8);
            spans.push((self.text_at(j), at + len));
        }
        spans
    }

    /// The text spans that draw each occurrence of `needle`, widened over as many characters
    /// drawn as nothing as the needle itself has at each edge; with `overlap`, occurrences may
    /// share characters, else they are found left to right.
    pub(crate) fn find(&self, needle: &Drawn, overlap: bool) -> Vec<(usize, usize)> {
        let hidden = |c: Option<char>| c.filter(|&c| shown_char(c).is_none());
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut from = 0;
        while let Some(found) = self.folded[from..].find(&needle.text) {
            let (start, end) = (from + found, from + found + needle.text.len());
            // The span ends after the text character that draws the needle's last one.
            let mut last = self.text_at(end - 1);
            while !self.text.is_char_boundary(last) {
                last -= 1;
            }
            let last_len = self.text[last..].chars().next().map_or(1, char::len_utf8);
            let (mut lead, mut tail) = (self.text_at(start), last + last_len);
            // Found left to right, a span stops at the one before it, so the two never cross.
            let floor = if overlap {
                0
            } else {
                spans.last().map_or(0, |&(_, e)| e)
            };
            for _ in 0..needle.lead {
                let Some(c) = hidden(self.text[..lead].chars().next_back()) else {
                    break;
                };
                if lead - c.len_utf8() < floor {
                    break;
                }
                lead -= c.len_utf8();
            }
            for _ in 0..needle.trail {
                let Some(c) = hidden(self.text[tail..].chars().next()) else {
                    break;
                };
                tail += c.len_utf8();
            }
            spans.push((lead, tail));
            from = if overlap {
                start
                    + self.folded[start..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8)
            } else {
                end
            };
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ascii_fast_path_keeps_exactly_the_bytes_drawn_as_themselves() {
        for b in 0..=u8::MAX {
            let c = char::from(b);
            let as_is = b.is_ascii() && shown_char(c) == Some(c);
            assert_eq!(draws_as_is(b), as_is, "byte {b:#04x}");
        }
    }
}
