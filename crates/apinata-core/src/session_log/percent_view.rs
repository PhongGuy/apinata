//! Text with its percent escapes decoded, mapped back to the source bytes, so a value a URL
//! builder split at `&`, `=` or `#` and encoded part by part can still be found whole.

use crate::encode_url::escape_at;
use std::ops::Range;

/// The decoded bytes, and for each one the source range it was read from.
pub(crate) struct PercentView {
    pub(crate) bytes: Vec<u8>,
    source: Vec<Range<usize>>,
    /// Indexes of the decoded bytes that differ from their source, ascending.
    changed: Vec<usize>,
}

impl PercentView {
    /// `bytes` with each well-formed `%XX` decoded and, when `plus`, each `+` read as a space;
    /// `None` when nothing changed, as the source itself is searched anyway.
    pub(crate) fn decode(bytes: &[u8], plus: bool) -> Option<PercentView> {
        let mut view = PercentView {
            bytes: Vec::with_capacity(bytes.len()),
            source: Vec::with_capacity(bytes.len()),
            changed: Vec::new(),
        };
        let mut i = 0;
        while i < bytes.len() {
            let (byte, len) = match (escape_at(bytes, i), bytes[i]) {
                (Some(byte), _) => (byte, 3),
                (None, b'+') if plus => (b' ', 1),
                (None, byte) => (byte, 1),
            };
            if len == 3 || byte != bytes[i] {
                view.changed.push(view.bytes.len());
            }
            view.bytes.push(byte);
            view.source.push(i..i + len);
            i += len;
        }
        (!view.changed.is_empty()).then_some(view)
    }

    /// Whether a span of decoded bytes holds one that decoding changed, so a match in it is
    /// not a copy written plainly.
    pub(crate) fn decodes(&self, span: Range<usize>) -> bool {
        let first = self.changed.partition_point(|&i| i < span.start);
        self.changed.get(first).is_some_and(|&i| i < span.end)
    }

    /// The source range a non-empty span of decoded bytes covers.
    pub(crate) fn to_source(&self, span: Range<usize>) -> (usize, usize) {
        (self.source[span.start].start, self.source[span.end - 1].end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_and_pluses_map_back_to_their_source() {
        let view = PercentView::decode(b"a%2Bb+c%zz", true).expect("decoded");
        assert_eq!(view.bytes, b"a+b c%zz");
        assert_eq!(view.to_source(1..4), (1, 6));
        assert!(view.decodes(1..2) && view.decodes(3..4) && !view.decodes(4..6));
        assert!(PercentView::decode(b"a+b", false).is_none());
    }
}
