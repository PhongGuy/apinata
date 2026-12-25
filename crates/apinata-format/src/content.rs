//! Whether two YAML texts say the same, however each is written.

use crate::prepass::spaced;
use saphyr_parser::{Event, Parser, ScalarStyle};

/// Whether `a` and `b` have the same YAML events with the same scalar texts, however each is laid
/// out, quoted or commented. A value counts as written, so `1.10` and `1.1` differ, but an empty
/// plain scalar, `~` and `null` are one. A text with a tag, an anchor, an alias or a syntax error
/// is the same as no other, not even itself.
pub fn same_content(a: &str, b: &str) -> bool {
    let [a, b] = [a, b].map(|text| spaced(text.strip_prefix('\u{feff}').unwrap_or(text)));
    let (mut a, mut b) = (Parser::new_from_str(&a), Parser::new_from_str(&b));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(Ok((a, _))), Some(Ok((b, _)))) if same_event(&a, &b) => {}
            _ => return false,
        }
    }
}

/// Whether two events say the same. Only those without an anchor (0) or a tag can.
fn same_event(a: &Event, b: &Event) -> bool {
    use Event::{
        DocumentEnd, DocumentStart, MappingEnd, MappingStart, Scalar, SequenceEnd, SequenceStart,
        StreamEnd, StreamStart,
    };
    match (a, b) {
        (Scalar(a, a_style, 0, None), Scalar(b, b_style, 0, None)) => {
            let null = is_null(a, *a_style);
            null == is_null(b, *b_style) && (null || a == b)
        }
        (SequenceStart(0, None), SequenceStart(0, None))
        | (MappingStart(0, None), MappingStart(0, None))
        | (SequenceEnd, SequenceEnd)
        | (MappingEnd, MappingEnd)
        | (DocumentStart(_), DocumentStart(_))
        | (DocumentEnd, DocumentEnd)
        | (StreamStart, StreamStart)
        | (StreamEnd, StreamEnd) => true,
        _ => false,
    }
}

/// Whether a scalar is one of the forms of null that the writer turns into `null`.
fn is_null(text: &str, style: ScalarStyle) -> bool {
    style == ScalarStyle::Plain && matches!(text, "" | "~" | "null")
}
