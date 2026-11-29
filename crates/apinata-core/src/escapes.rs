//! Decoding of JSON escapes and XML character references with a map back to the source, so a
//! secret a body writes partly escaped can be found in the decoded text and masked in the raw.

use std::ops::Range;

/// One escape decoded: where its decoded bytes sit and which source bytes it came from.
struct Token {
    at: usize,
    len: usize,
    src: Range<usize>,
}

/// A text with every escape decoded, and the escapes it decoded in order.
pub(crate) struct Decoded {
    pub(crate) bytes: Vec<u8>,
    tokens: Vec<Token>,
}

/// The named references a decoder knows, which are XML's predefined five.
const NAMED: [(&[u8], u8); 5] = [
    (b"amp;", b'&'),
    (b"lt;", b'<'),
    (b"gt;", b'>'),
    (b"quot;", b'"'),
    (b"apos;", b'\''),
];

/// `bytes` with each JSON escape and XML character reference decoded, or `None` when none
/// decoded. Anything malformed, out of range or a lone surrogate is copied as written.
pub(crate) fn decode(bytes: &[u8]) -> Option<Decoded> {
    if !bytes.iter().any(|&b| b == b'\\' || b == b'&') {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let found = match bytes[i] {
            b'\\' => json_escape(bytes, i),
            b'&' => char_ref(bytes, i),
            _ => None,
        };
        match found {
            Some((decoded, len)) => {
                let at = out.len();
                let mut buf = [0; 4];
                out.extend_from_slice(decoded.encode_utf8(&mut buf).as_bytes());
                tokens.push(Token {
                    at,
                    len: out.len() - at,
                    src: i..i + len,
                });
                i += len;
            }
            // An escaped backslash is two source bytes, so its second cannot start an escape.
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    (!tokens.is_empty()).then_some(Decoded { bytes: out, tokens })
}

impl Decoded {
    /// The source range a decoded `span` came from, widened to whole escapes, or `None` when
    /// it covers no decoded escape and so is already visible in the source as written.
    pub(crate) fn to_source(&self, span: Range<usize>) -> Option<Range<usize>> {
        let first = self.tokens.partition_point(|t| t.at + t.len <= span.start);
        let hit = self.tokens.get(first)?;
        if hit.at >= span.end {
            return None;
        }
        Some(self.source_start(span.start)..self.source_end(span.end))
    }

    // A decoded offset as a source offset: inside an escape it is the escape's first byte, and
    // past one it keeps its distance from that escape's end.
    fn source_start(&self, at: usize) -> usize {
        let n = self.tokens.partition_point(|t| t.at <= at);
        match n.checked_sub(1).map(|k| &self.tokens[k]) {
            Some(t) if at < t.at + t.len => t.src.start,
            Some(t) => t.src.end + (at - t.at - t.len),
            None => at,
        }
    }

    // An exclusive decoded end as a source end: inside an escape it is the escape's last byte.
    fn source_end(&self, end: usize) -> usize {
        let n = self.tokens.partition_point(|t| t.at < end);
        match n.checked_sub(1).map(|k| &self.tokens[k]) {
            Some(t) if end <= t.at + t.len => t.src.end,
            Some(t) => t.src.end + (end - t.at - t.len),
            None => end,
        }
    }
}

// The char a JSON escape at `at` decodes to and its source length; a high surrogate takes
// the low one after it, and a lone one is not decoded.
fn json_escape(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let simple = match *bytes.get(at + 1)? {
        b'"' => '"',
        b'\\' => '\\',
        b'/' => '/',
        b'b' => '\u{8}',
        b'f' => '\u{c}',
        b'n' => '\n',
        b'r' => '\r',
        b't' => '\t',
        b'u' => {
            let unit = hex4(bytes, at + 2)?;
            if let Some(c) = char::from_u32(u32::from(unit)) {
                return Some((c, 6));
            }
            if !(0xD800..0xDC00).contains(&unit) || bytes.get(at + 6..at + 8)? != b"\\u" {
                return None;
            }
            let low = hex4(bytes, at + 8)?;
            let c = char::decode_utf16([unit, low]).next()?.ok()?;
            return Some((c, 12));
        }
        _ => return None,
    };
    Some((simple, 2))
}

// Four hex digits at `at` as a UTF-16 code unit.
fn hex4(bytes: &[u8], at: usize) -> Option<u16> {
    let digits = std::str::from_utf8(bytes.get(at..at + 4)?).ok()?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

// The char an XML reference at `at` decodes to and its source length. Digits are capped so no
// number overflows, and a reference to NUL or a non-character is not decoded.
fn char_ref(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let rest = bytes.get(at + 1..)?;
    if let Some(&(name, c)) = NAMED.iter().find(|(name, _)| rest.starts_with(name)) {
        return Some((char::from(c), 1 + name.len()));
    }
    let digits = rest.strip_prefix(b"#")?;
    let (radix, digits, lead, cap) = match digits.first()? {
        b'x' | b'X' => (16, &digits[1..], 3, 6),
        _ => (10, digits, 2, 7),
    };
    let n = digits
        .iter()
        .take(cap + 1)
        .take_while(|b| char::from(**b).is_digit(radix))
        .count();
    if n == 0 || n > cap || digits.get(n) != Some(&b';') {
        return None;
    }
    let text = std::str::from_utf8(&digits[..n]).ok()?;
    let code = u32::from_str_radix(text, radix).ok()?;
    let c = char::from_u32(code).filter(|&c| c != '\0')?;
    Some((c, lead + n + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_map_back_to_whole_escapes() {
        let src = b"x&#97;b&amp;c";
        let d = decode(src).expect("decodes");
        assert_eq!(d.bytes, b"xab&c");
        assert_eq!(d.to_source(1..5), Some(1..13));
        assert_eq!(d.to_source(2..3), None);
        assert_eq!(d.to_source(0..2), Some(0..6));
    }

    #[test]
    fn oversized_and_malformed_references_stay_as_written() {
        for src in [
            &b"&#99999999999;"[..],
            b"&#0;",
            b"&#x110000;",
            b"&#;",
            b"&#x;",
            b"&#97",
            b"&bogus;",
            b"\\q",
            b"\\u12",
            b"\\uD83D",
            b"\\uDE00x",
        ] {
            assert!(decode(src).is_none(), "{:?}", String::from_utf8_lossy(src));
        }
    }

    #[test]
    fn a_high_surrogate_without_its_low_half_stays_as_written() {
        let d = decode(b"\\uD83D\\u0041").expect("decodes");
        assert_eq!(d.bytes, b"\\uD83DA");
    }
}
