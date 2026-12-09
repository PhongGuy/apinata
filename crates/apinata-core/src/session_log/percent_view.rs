//! Text with its percent escapes decoded, mapped back to the source bytes, so a value a URL
//! builder split at `&`, `=` or `#` and encoded part by part can still be found whole.

use crate::encode_url::escape_at;
use std::ops::Range;

/// The decoded bytes, and for each one the source range it was read from.
pub(crate) struct PercentView {
    pub(crate) bytes: Vec<u8>,
    source: Vec<Range<usize>>,
}

impl PercentView {
    /// `bytes` with each well-formed `%XX` decoded and, when `plus`, each `+` read as a space;
    /// `None` when nothing changed, as the source itself is searched anyway.
    pub(crate) fn decode(bytes: &[u8], plus: bool) -> Option<PercentView> {
        let mut view = PercentView {
            bytes: Vec::with_capacity(bytes.len()),
            source: Vec::with_capacity(bytes.len()),
        };
        let mut changed = false;
        let mut i = 0;
        while i < bytes.len() {
            let (byte, len) = match (escape_at(bytes, i), bytes[i]) {
                (Some(byte), _) => (byte, 3),
                (None, b'+') if plus => (b' ', 1),
                (None, byte) => (byte, 1),
            };
            changed |= len == 3 || byte != bytes[i];
            view.bytes.push(byte);
            view.source.push(i..i + len);
            i += len;
        }
        changed.then_some(view)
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
        assert!(PercentView::decode(b"a+b", false).is_none());
    }
}
