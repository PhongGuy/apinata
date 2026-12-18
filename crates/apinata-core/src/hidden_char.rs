//! Which characters could disguise untrusted text shown to a person, shared by every shell.

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation as _;

/// Whether `c` is a control, bidi, invisible or filler character that a shell must make
/// visible before showing untrusted text: `char::is_control`, U+00AD, U+034F, U+061C,
/// U+115F, U+1160, U+200B-U+200F, U+2028-U+202E, U+2060-U+206F, U+3164, U+FEFF, U+FFA0
/// and U+E0000-U+E007F. Variation selectors are not included; see [`is_variation_selector`].
pub fn is_hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{034f}'
                | '\u{061c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// Whether `c` is a variation selector (U+FE00-U+FE0F, U+E0100-U+E01EF). These only choose
/// a glyph's style, so a shell drops them rather than marking them.
pub fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

/// `text` as a shell may draw it outside an editable field: each [`is_hidden_char`] becomes
/// U+FFFD, one for one. `\n`, `\t` and `\r\n` are kept, and so is a zero-width joiner,
/// non-joiner or variation selector after a kept non-ASCII character, where scripts and
/// emoji need it. Text with nothing to mark comes back borrowed.
pub fn display_safe(text: &str) -> Cow<'_, str> {
    // Walk once, remembering whether the last character was kept and non-ASCII: only then
    // may a joiner or selector stay. The owned copy starts at the first character marked.
    let mut shown: Option<String> = None;
    let mut carrier = false;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let joins = matches!(c, '\u{200c}' | '\u{200d}') || is_variation_selector(c);
        let mark = match c {
            '\n' | '\t' => false,
            '\r' => !matches!(chars.peek(), Some((_, '\n'))),
            _ if joins => !carrier,
            _ => is_hidden_char(c),
        };
        carrier = !mark && !c.is_ascii();
        if mark {
            shown
                .get_or_insert_with(|| text[..at].to_owned())
                .push('\u{fffd}');
        } else if let Some(shown) = shown.as_mut() {
            shown.push(c);
        }
    }
    shown.map_or(Cow::Borrowed(text), Cow::Owned)
}

/// The hidden characters of `text` that stand alone, each with its byte offset: every
/// [`is_hidden_char`] that is a whole grapheme by itself, except `\t`, `\n` and `\r`. A
/// joiner or non-joiner bound into a cluster (an emoji sequence, Persian) is never yielded,
/// and neither is a variation selector.
pub fn standalone_hidden(text: &str) -> impl Iterator<Item = (usize, char)> {
    // A cluster of exactly one character is that character standing alone; `\r\n` is one
    // cluster of two, so it drops out with every joined sequence.
    text.grapheme_indices(true).filter_map(|(at, cluster)| {
        let mut chars = cluster.chars();
        let c = chars.next().filter(|_| chars.next().is_none())?;
        (is_hidden_char(c) && !matches!(c, '\t' | '\n' | '\r')).then_some((at, c))
    })
}

#[cfg(test)]
mod tests {
    use super::{display_safe, standalone_hidden};
    use std::borrow::Cow;

    fn borrowed(text: &str) -> bool {
        matches!(display_safe(text), Cow::Borrowed(_))
    }

    #[test]
    fn an_override_becomes_the_replacement_character() {
        assert_eq!(display_safe("no\u{202e}de"), "no\u{fffd}de");
    }

    #[test]
    fn every_hidden_character_is_replaced_one_for_one() {
        let text = "a\u{200b}b\u{2066}c\u{feff}d\u{7}e\u{ad}f\u{e0041}g\u{2028}h";
        let shown = display_safe(text);
        assert_eq!(
            shown,
            "a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}e\u{fffd}f\u{fffd}g\u{fffd}h"
        );
        assert_eq!(shown.chars().count(), text.chars().count());
    }

    #[test]
    fn a_family_emoji_survives() {
        assert!(borrowed("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"));
        assert!(borrowed("\u{2764}\u{fe0f}\u{200d}\u{1f525}"));
    }

    #[test]
    fn persian_with_a_zero_width_non_joiner_survives() {
        assert!(borrowed(
            "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}"
        ));
    }

    #[test]
    fn line_breaks_and_tabs_survive() {
        assert!(borrowed("a\n\tb\r\nc"));
    }

    #[test]
    fn a_carriage_return_without_a_line_feed_is_marked() {
        assert_eq!(display_safe("a\rb\r"), "a\u{fffd}b\u{fffd}");
    }

    #[test]
    fn a_joiner_between_ascii_letters_is_marked() {
        assert_eq!(display_safe("c\u{200d}url"), "c\u{fffd}url");
        assert_eq!(display_safe("c\u{200c}url"), "c\u{fffd}url");
    }

    #[test]
    fn a_variation_selector_after_ascii_is_marked() {
        assert_eq!(display_safe("1\u{fe0f}"), "1\u{fffd}");
    }

    #[test]
    fn a_joiner_with_nothing_to_join_is_marked() {
        assert_eq!(display_safe("\u{200d}x"), "\u{fffd}x");
        assert_eq!(display_safe("\u{202e}\u{200d}"), "\u{fffd}\u{fffd}");
    }

    #[test]
    fn clean_text_comes_back_borrowed() {
        assert!(borrowed("node server.js --port 8080"));
        assert!(borrowed(""));
    }

    fn alone(text: &str) -> Vec<(usize, char)> {
        standalone_hidden(text).collect()
    }

    #[test]
    fn a_standalone_override_is_found_at_its_byte_offset() {
        assert_eq!(alone("a\u{202e}b"), [(1, '\u{202e}')]);
        assert_eq!(
            alone("\u{e9}\u{200b}x\u{feff}"),
            [(2, '\u{200b}'), (6, '\u{feff}')]
        );
    }

    #[test]
    fn a_family_emoji_has_no_standalone_hidden_character() {
        assert_eq!(alone("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"), []);
    }

    #[test]
    fn persian_with_a_zero_width_non_joiner_has_none() {
        assert_eq!(
            alone("\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}"),
            []
        );
    }

    #[test]
    fn a_variation_selector_is_never_standalone() {
        assert_eq!(alone("\u{2764}\u{fe0f}"), []);
        assert_eq!(alone("1\u{fe0f}"), []);
    }

    #[test]
    fn a_control_is_found_but_not_a_tab_or_a_line_break() {
        assert_eq!(alone("a\u{1b}[31m"), [(1, '\u{1b}')]);
        assert_eq!(alone("a\tb\nc\r\nd\re"), []);
    }

    #[test]
    fn a_joiner_bound_to_the_letter_before_it_is_not_standalone() {
        assert_eq!(alone("c\u{200d}url\u{202e}"), [(7, '\u{202e}')]);
    }

    #[test]
    fn clean_text_has_no_standalone_hidden_character() {
        assert_eq!(alone("node server.js"), []);
        assert_eq!(alone(""), []);
    }
}
