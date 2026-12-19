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

/// The hidden characters of `text` that a shell must mark in place, each with its byte
/// offset: every [`is_hidden_char`] that is a whole grapheme by itself, except `\t`, `\n`
/// and `\r`, and three that ride on a cluster: a joiner or non-joiner after an ASCII
/// character or at a cluster's start, U+034F, and a tag character outside a flag sequence.
/// A joiner after a non-ASCII character (an emoji sequence, Persian, a conjunct) is never
/// yielded, and neither is a variation selector or a subdivision flag's tags.
pub fn standalone_hidden(text: &str) -> impl Iterator<Item = (usize, char)> {
    // Text with no candidate is the common case, so it is swapped for the empty string and
    // never segmented.
    let scanned = if may_hold_hidden(text) { text } else { "" };
    scanned.grapheme_indices(true).flat_map(|(at, cluster)| {
        // Inside a cluster the walk is `display_safe`'s: a joiner or selector stays only
        // after a kept non-ASCII character. `flag_end` is where the current flag's tags stop.
        let single = cluster.chars().nth(1).is_none();
        let mut carrier = false;
        let mut flag_end = 0;
        cluster.char_indices().filter_map(move |(offset, c)| {
            if c == FLAG_BASE {
                let tags = offset + c.len_utf8();
                flag_end = tags + flag_tags_len(&cluster[tags..]);
            }
            let rides = !carrier && (is_joiner(c) || is_variation_selector(c));
            let found = match c {
                _ if is_joiner(c) => rides,
                '\u{034f}' => true,
                '\u{e0020}'..='\u{e007f}' => offset >= flag_end,
                '\t' | '\n' | '\r' => false,
                _ => single && is_hidden_char(c),
            };
            carrier = !found && !rides && !c.is_ascii();
            found.then_some((at + offset, c))
        })
    })
}

/// Whether `text` holds any character [`standalone_hidden`] could yield or must track.
fn may_hold_hidden(text: &str) -> bool {
    text.chars().any(|c| {
        !matches!(c, '\t' | '\n' | '\r') && (is_hidden_char(c) || is_variation_selector(c))
    })
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}')
}

/// The black flag that subdivision flags (England, Scotland, Wales) are built on.
const FLAG_BASE: char = '\u{1f3f4}';

/// The byte length of the subdivision flag tags at the start of `rest`, the text after a
/// [`FLAG_BASE`]: three to seven tag letters or digits, then the cancel tag. Zero when
/// `rest` does not start with such a run.
fn flag_tags_len(rest: &str) -> usize {
    let code = rest
        .chars()
        .take_while(|c| matches!(c, '\u{e0030}'..='\u{e0039}' | '\u{e0061}'..='\u{e007a}'))
        .count();
    // Every tag character is four bytes in UTF-8.
    let closed = rest[code * 4..].starts_with('\u{e007f}');
    if (3..=7).contains(&code) && closed {
        (code + 1) * 4
    } else {
        0
    }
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
    fn a_hidden_character_riding_on_a_cluster_is_found_at_its_byte_offset() {
        let cases: &[(&str, &[(usize, char)])] = &[
            // A joiner or non-joiner after a plain letter joins nothing.
            ("a\u{200d}b", &[(1, '\u{200d}')]),
            ("c\u{200d}url\u{202e}", &[(1, '\u{200d}'), (7, '\u{202e}')]),
            ("c\u{200c}url", &[(1, '\u{200c}')]),
            ("\u{200d}\u{301}x", &[(0, '\u{200d}')]),
            ("1\u{fe0f}\u{200d}", &[(4, '\u{200d}')]),
            // The combining grapheme joiner, after ASCII and after a letter of another script.
            ("a\u{34f}b", &[(1, '\u{34f}')]),
            ("\u{5d0}\u{34f}\u{5b8}", &[(2, '\u{34f}')]),
            ("\u{34f}", &[(0, '\u{34f}')]),
            // Tag characters outside a flag sequence: lone, after a letter, the language tag.
            ("\u{e0041}", &[(0, '\u{e0041}')]),
            ("a\u{e0062}\u{e0063}", &[(1, '\u{e0062}'), (5, '\u{e0063}')]),
            ("\u{e0001}", &[(0, '\u{e0001}')]),
            ("x\u{e007f}", &[(1, '\u{e007f}')]),
            // A black flag whose tag run never reaches the cancel tag.
            (
                "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}",
                &[
                    (4, '\u{e0067}'),
                    (8, '\u{e0062}'),
                    (12, '\u{e0073}'),
                    (16, '\u{e0063}'),
                    (20, '\u{e0074}'),
                ],
            ),
            // A tag run that is no subdivision code: upper case, too short, empty, too long.
            (
                "\u{1f3f4}\u{e0047}\u{e0062}\u{e0073}\u{e007f}",
                &[
                    (4, '\u{e0047}'),
                    (8, '\u{e0062}'),
                    (12, '\u{e0073}'),
                    (16, '\u{e007f}'),
                ],
            ),
            (
                "\u{1f3f4}\u{e0067}\u{e0062}\u{e007f}",
                &[(4, '\u{e0067}'), (8, '\u{e0062}'), (12, '\u{e007f}')],
            ),
            ("\u{1f3f4}\u{e007f}", &[(4, '\u{e007f}')]),
            // Tags left over after a whole flag.
            (
                "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}\u{e0061}",
                &[(28, '\u{e0061}')],
            ),
        ];
        for (text, want) in cases {
            assert_eq!(alone(text), *want, "{text:?}");
        }
        let long = format!("\u{1f3f4}{}\u{e007f}", "\u{e0061}".repeat(8));
        assert_eq!(alone(&long).len(), 9, "an eight letter tag run is no flag");
    }

    #[test]
    fn joiners_and_tags_that_scripts_and_emoji_need_are_not_found() {
        let cases = [
            // Family, profession (woman technologist), rainbow flag, pirate flag.
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
            "\u{1f469}\u{200d}\u{1f4bb}",
            "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}",
            "\u{1f3f4}\u{200d}\u{2620}\u{fe0f}",
            // Scotland, England, Wales, and a subdivision outside the common three (Texas).
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}",
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e0077}\u{e006c}\u{e0073}\u{e007f}",
            "\u{1f3f4}\u{e0075}\u{e0073}\u{e0074}\u{e0078}\u{e007f}",
            "a\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}b",
            // Persian with a non-joiner, an Arabic joined form, Devanagari and Sinhala
            // conjuncts with a joiner, Malayalam with a non-joiner after the virama.
            "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
            "\u{647}\u{200d}",
            "\u{915}\u{94d}\u{200d}\u{937}",
            "\u{dc1}\u{dca}\u{200d}\u{dbb}\u{dd3}",
            "\u{d15}\u{d4d}\u{200c}\u{d15}",
            // Variation selectors: text heart with VS16, a keycap, an ideographic selector.
            "\u{2764}\u{fe0f}",
            "1\u{fe0f}\u{20e3}",
            "\u{845b}\u{e0100}",
            // Hangul fillers bound into a syllable keep their old treatment.
            "\u{115f}\u{1161}",
        ];
        for text in cases {
            assert_eq!(alone(text), [], "{text:?}");
        }
    }

    #[test]
    fn ascii_text_of_any_length_has_no_standalone_hidden_character() {
        assert_eq!(
            alone("GET /users?page=2 HTTP/1.1\r\n\tHost: example.test\n"),
            []
        );
        assert_eq!(alone(&"a".repeat(1 << 20)), []);
    }

    #[test]
    fn text_with_no_candidate_is_never_segmented() {
        assert!(!super::may_hold_hidden(
            "plain \u{e9}\u{4e2d}\u{1f600}\ttext\r\n"
        ));
        assert!(!super::may_hold_hidden(&"a".repeat(1 << 20)));
        for held in [
            "a\u{200d}",
            "\u{34f}",
            "\u{e0041}",
            "\u{202e}",
            "\u{1b}",
            "\u{fe0f}",
        ] {
            assert!(super::may_hold_hidden(held), "{held:?}");
        }
    }

    #[test]
    fn display_safe_marks_the_same_riders() {
        assert_eq!(display_safe("a\u{34f}b"), "a\u{fffd}b");
        assert_eq!(display_safe("\u{5d0}\u{34f}"), "\u{5d0}\u{fffd}");
        assert_eq!(display_safe("a\u{e0062}"), "a\u{fffd}");
        assert_eq!(display_safe("\u{e0001}"), "\u{fffd}");
    }

    #[test]
    fn clean_text_has_no_standalone_hidden_character() {
        assert_eq!(alone("node server.js"), []);
        assert_eq!(alone(""), []);
    }
}
