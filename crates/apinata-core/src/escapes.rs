//! Decoding of JSON escapes and HTML character references with a map back to the source, so a
//! secret a body writes partly escaped, or escaped twice, can be found in the decoded text and
//! masked in the raw.

use std::ops::Range;

/// How many times a text is decoded: twice catches a reference whose `&` was escaped again.
const MAX_DEPTH: usize = 2;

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

/// A text decoded up to [`MAX_DEPTH`] times, each level decoding the one before it.
pub(crate) struct Layers {
    levels: Vec<Decoded>,
}

/// What one escape decodes to: a char, or a short text for a reference to two chars.
enum Piece {
    Char(char),
    Text(&'static str),
}

/// The HTML named references whose value is ASCII. Names without a `;` are the legacy forms a
/// browser decodes even when the `;` is missing.
const NAMED: &[(&[u8], &str)] = &[
    (b"Tab;", "\t"),
    (b"NewLine;", "\n"),
    (b"excl;", "!"),
    (b"quot;", "\""),
    (b"quot", "\""),
    (b"QUOT;", "\""),
    (b"QUOT", "\""),
    (b"num;", "#"),
    (b"dollar;", "$"),
    (b"percnt;", "%"),
    (b"amp;", "&"),
    (b"amp", "&"),
    (b"AMP;", "&"),
    (b"AMP", "&"),
    (b"apos;", "'"),
    (b"lpar;", "("),
    (b"rpar;", ")"),
    (b"ast;", "*"),
    (b"midast;", "*"),
    (b"plus;", "+"),
    (b"comma;", ","),
    (b"period;", "."),
    (b"sol;", "/"),
    (b"colon;", ":"),
    (b"semi;", ";"),
    (b"lt;", "<"),
    (b"lt", "<"),
    (b"LT;", "<"),
    (b"LT", "<"),
    (b"equals;", "="),
    (b"gt;", ">"),
    (b"gt", ">"),
    (b"GT;", ">"),
    (b"GT", ">"),
    (b"quest;", "?"),
    (b"commat;", "@"),
    (b"lsqb;", "["),
    (b"lbrack;", "["),
    (b"bsol;", "\\"),
    (b"rsqb;", "]"),
    (b"rbrack;", "]"),
    (b"Hat;", "^"),
    (b"lowbar;", "_"),
    (b"UnderBar;", "_"),
    (b"grave;", "`"),
    (b"DiacriticalGrave;", "`"),
    (b"fjlig;", "fj"),
    (b"lcub;", "{"),
    (b"lbrace;", "{"),
    (b"verbar;", "|"),
    (b"vert;", "|"),
    (b"VerticalLine;", "|"),
    (b"rcub;", "}"),
    (b"rbrace;", "}"),
];

/// What a browser shows for numeric references 0x80 to 0x9F, read as windows-1252; a zero
/// keeps the code point itself.
const WINDOWS_1252: [u32; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0, 0x017D, 0, 0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC,
    0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

/// `bytes` with each JSON escape and character reference decoded, or `None` when none decoded.
/// Anything malformed, out of range or a lone surrogate is copied as written.
pub(crate) fn decode(bytes: &[u8]) -> Option<Decoded> {
    if !bytes.iter().any(|&b| b == b'\\' || b == b'&') {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let found = match bytes[i] {
            b'\\' => json_escape(bytes, i).map(|(c, len)| (Piece::Char(c), len)),
            b'&' => char_ref(bytes, i),
            _ => None,
        };
        match found {
            Some((piece, len)) => {
                let at = out.len();
                let mut buf = [0; 4];
                let text = match piece {
                    Piece::Char(c) => &*c.encode_utf8(&mut buf),
                    Piece::Text(text) => text,
                };
                out.extend_from_slice(text.as_bytes());
                tokens.push(Token {
                    at,
                    len: text.len(),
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

/// `bytes` decoded once, then its decoded text again while that still decodes, up to
/// [`MAX_DEPTH`] levels; `None` exactly when [`decode`] is.
pub(crate) fn decode_layers(bytes: &[u8]) -> Option<Layers> {
    let mut levels = vec![decode(bytes)?];
    while levels.len() < MAX_DEPTH {
        let Some(next) = levels.last().and_then(|d| decode(&d.bytes)) else {
            break;
        };
        levels.push(next);
    }
    Some(Layers { levels })
}

impl Layers {
    /// Each level's decoded text with its level, outermost first.
    pub(crate) fn texts(&self) -> impl Iterator<Item = (usize, &[u8])> {
        self.levels.iter().map(|d| d.bytes.as_slice()).enumerate()
    }

    /// The source range a `span` of `level`'s text came from, widened to whole escapes at every
    /// level below, or `None` when it covers no escape decoded at `level` itself.
    pub(crate) fn to_source(&self, level: usize, span: Range<usize>) -> Option<Range<usize>> {
        let mut range = self.levels.get(level)?.to_source(span)?;
        for below in self.levels[..level].iter().rev() {
            range = below.widen(range);
        }
        Some(range)
    }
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
        Some(self.widen(span))
    }

    // A decoded span as the source range it came from, taking in any escape it cuts.
    fn widen(&self, span: Range<usize>) -> Range<usize> {
        self.source_start(span.start)..self.source_end(span.end)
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

// What a character reference at `at` decodes to and its source length, read as a browser
// reads text: the longest known name wins, and a number needs no `;`.
fn char_ref(bytes: &[u8], at: usize) -> Option<(Piece, usize)> {
    let rest = bytes.get(at + 1..)?;
    let named = (NAMED.iter())
        .filter(|(name, _)| rest.starts_with(name))
        .max_by_key(|(name, _)| name.len());
    if let Some(&(name, text)) = named {
        return Some((Piece::Text(text), 1 + name.len()));
    }
    numeric_ref(rest.strip_prefix(b"#")?).map(|(c, len)| (Piece::Char(c), 2 + len))
}

// The char a numeric reference's text after `&#` decodes to and that text's length. Every
// digit is read, saturating so none overflows; NUL, a surrogate or a value past Unicode stays
// as written, since a browser shows a replacement char there.
fn numeric_ref(digits: &[u8]) -> Option<(char, usize)> {
    let (radix, lead) = match digits.first()? {
        b'x' | b'X' => (16, 1),
        _ => (10, 0),
    };
    let body = digits.get(lead..)?;
    let n = (body.iter())
        .take_while(|b| char::from(**b).is_digit(radix))
        .count();
    if n == 0 {
        return None;
    }
    let code = body[..n].iter().fold(0u32, |acc, b| {
        let digit = char::from(*b).to_digit(radix).unwrap_or(0);
        acc.saturating_mul(radix)
            .saturating_add(digit)
            .min(0x11_0000)
    });
    let code = match code {
        0x80..=0x9F => match WINDOWS_1252[(code - 0x80) as usize] {
            0 => code,
            mapped => mapped,
        },
        _ => code,
    };
    let c = char::from_u32(code).filter(|&c| c != '\0')?;
    let semi = usize::from(body.get(n) == Some(&b';'));
    Some((c, lead + n + semi))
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
            b"&#0",
            b"&#xD800;",
            b"&#x110000;",
            b"&#;",
            b"&#x;",
            b"&#xg",
            b"&bogus;",
            b"&apos",
            b"&",
            b"&#",
            b"\\q",
            b"\\u12",
            b"\\uD83D",
            b"\\uDE00x",
        ] {
            assert!(decode(src).is_none(), "{:?}", String::from_utf8_lossy(src));
        }
    }

    #[test]
    fn an_escaped_backslash_does_not_start_an_escape_in_the_same_pass() {
        let d = decode(b"a\\\\u0062").expect("decodes");
        assert_eq!(d.bytes, b"a\\u0062");
    }

    #[test]
    fn a_high_surrogate_without_its_low_half_stays_as_written() {
        let d = decode(b"\\uD83D\\u0041").expect("decodes");
        assert_eq!(d.bytes, b"\\uD83DA");
    }

    #[test]
    fn numeric_references_need_no_semicolon_and_read_every_digit() {
        for (src, want) in [
            (&b"&#97bcd"[..], "abcd"),
            (b"&#0000097;", "a"),
            (b"&#x61bcd", "\u{61BCD}"),
            (b"&#X61;b", "ab"),
            (b"&#128;", "\u{20AC}"),
            (b"&#x81;", "\u{81}"),
        ] {
            let d = decode(src).expect("decodes");
            assert_eq!(String::from_utf8_lossy(&d.bytes), want);
        }
    }

    #[test]
    fn named_references_take_the_longest_known_name() {
        for (src, want) in [
            (&b"&sol;&colon;&equals;&plus;&period;"[..], "/:=+."),
            (b"&ampx&lt=2&GT", "&x<=2>"),
            (b"&fjlig;", "fj"),
            (b"&ltrif;", "<rif;"),
            (b"&hyphen;&nbsp;", "&hyphen;&nbsp;"),
        ] {
            let got = decode(src).map_or(src.to_vec(), |d| d.bytes);
            assert_eq!(String::from_utf8_lossy(&got), want);
        }
    }

    #[test]
    fn a_second_level_maps_back_through_the_first() {
        let src = b"x&amp;#97;b";
        let layers = decode_layers(src).expect("decodes");
        let texts: Vec<&[u8]> = layers.texts().map(|(_, t)| t).collect();
        assert_eq!(texts, [&b"x&#97;b"[..], b"xab"]);
        assert_eq!(layers.to_source(1, 1..3), Some(1..11));
        assert_eq!(layers.to_source(1, 2..3), None);
        let src = br"\\u0061";
        let layers = decode_layers(src).expect("decodes");
        assert_eq!(layers.to_source(1, 0..1), Some(0..7));
    }

    #[test]
    fn a_third_level_is_not_decoded() {
        let layers = decode_layers(b"&amp;amp;#97;").expect("decodes");
        let last = layers.texts().last().map(|(_, t)| t.to_vec());
        assert_eq!(last.as_deref(), Some(&b"&#97;"[..]));
    }

    #[test]
    fn hostile_bytes_decode_without_panic_and_map_inside_the_source() {
        let alphabet = b"&#x;\\u0aAfD8E9-;ampltgsol";
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..2000 {
            let len = (seed % 40) as usize;
            let src: Vec<u8> = (0..len)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    alphabet[(seed % alphabet.len() as u64) as usize]
                })
                .collect();
            let Some(layers) = decode_layers(&src) else {
                continue;
            };
            for (level, text) in layers.texts() {
                for start in 0..text.len() {
                    for end in start + 1..=text.len() {
                        if let Some(r) = layers.to_source(level, start..end) {
                            assert!(r.start < r.end && r.end <= src.len(), "{src:?}");
                        }
                    }
                }
            }
        }
    }
}
